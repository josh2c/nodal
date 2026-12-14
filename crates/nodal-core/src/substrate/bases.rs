//! Getting a base: finding the warm one, or building the one that is missing.

use std::path::Path;
use std::sync::Arc;

use crate::context::atomic::FileLock;
use crate::fingerprint::{self, GitTreeAtCommit, TreeSource, current_platform};
use crate::git::Git;
use crate::lifecycle;
use crate::lifecycle::journal;
use crate::model::recipe::Recipe;
use crate::model::{
    Base, BaseId, CommitId, OperationId, Platform, Project, ProjectId, Timestamp, Version,
    WorkspaceFp,
};
use crate::output::view::BaseRow;
use crate::store::{Store, bases, environments};
use crate::substrate::build::{self, Origin, Params, ThisHost};
use crate::substrate::lru;
use crate::substrate::pin;
use crate::substrate::progress::Reporter;
use crate::substrate::provenance;
use crate::substrate::warmth;
use crate::workspace::home;
use crate::workspace::remove::tree as remove_tree;
use crate::{Error, Result};

/// What a base is wanted for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The project the base belongs to. Its name is what its directory is called.
    pub project: Project,
    /// The checkout that asked. Read for its remote, its commit and its tree; never
    /// copied.
    pub source: std::path::PathBuf,
    /// The project's effective recipe.
    pub recipe: Recipe,
    /// The state directory the base goes under, which a test may move.
    pub state_dir: std::path::PathBuf,
    /// Whether a build runs the project's build command once it has installed.
    pub warm: bool,
}

/// A base that is ready to be cloned from, and how it came to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The base.
    pub base: Base,
    /// The workspace key it answers.
    pub fingerprint: WorkspaceFp,
    /// Where its content came from, when this call built it. `None` when it was
    /// already there.
    pub origin: Option<Origin>,
}

impl Outcome {
    /// Whether this call built the base rather than finding it.
    #[must_use]
    pub const fn built(&self) -> bool {
        self.origin.is_some()
    }
}

/// The base a unit of this workspace is cloned from, built if there is not one yet.
///
/// # Errors
/// [`Error::NotARepository`] when the source is not a checkout, [`Error::ToolPin`] when
/// the project pins a package-manager version this host cannot run,
/// [`Error::OperationStep`] when a build step failed, and whatever the registry
/// reports.
pub fn ensure(
    store: &mut Store,
    request: &Request,
    progress: &Arc<dyn Reporter>,
) -> Result<Outcome> {
    let git = Git::open(&request.source)?;
    let platform = current_platform()?;
    let commit = CommitId::parse(git.rev_parse("HEAD")?.to_string())?;
    let fingerprint = workspace_key(&git, &platform)?;
    if let Some(base) = warm(store, request.project.id, &fingerprint, &platform)? {
        report(&base, &request.recipe, progress);
        return Ok(Outcome { base, fingerprint, origin: None });
    }
    let lock_path = base_lock_path(&request.state_dir, request.project.id, &fingerprint);
    let _guard = FileLock::acquire(&lock_path)?;
    if let Some(base) = warm(store, request.project.id, &fingerprint, &platform)? {
        report(&base, &request.recipe, progress);
        return Ok(Outcome { base, fingerprint, origin: None });
    }
    let installs = pin::installs(&request.recipe, &ThisHost, &request.source)?;
    let key = Key { fingerprint, platform, commit };
    if let Some(outcome) = carried_on(store, &key, progress)? {
        return Ok(outcome);
    }
    build_one(store, request, &key, &installs, progress)
}

fn base_lock_path(state_dir: &Path, project: ProjectId, fp: &WorkspaceFp) -> std::path::PathBuf {
    let short = fp.0.as_str().get(..16).unwrap_or(fp.0.as_str());
    state_dir.join(".locks").join(format!("base-{project}-{short}.lock"))
}

fn carried_on(
    store: &mut Store,
    key: &Key,
    progress: &Arc<dyn Reporter>,
) -> Result<Option<Outcome>> {
    let stopped = match stopped_at(store, key)? {
        None => return Ok(None),
        Some(Attempt::Unreadable { destination, why }) => {
            progress.line(&format!(
                "an earlier build of this base was recorded by another version of nodal \
                 and cannot be carried on: {why}"
            ));
            progress.line(&format!(
                "starting again; what that build made is still at {kept}",
                kept = build::kept_at(&destination).display()
            ));
            return Ok(None);
        }
        Some(Attempt::Resumable(stopped)) => *stopped,
    };
    progress.line(&format!(
        "an earlier build of this base stopped at the {step} step: {why}",
        step = stopped.step,
        why = stopped.why
    ));
    if !progress.agrees(&format!("retry from the {step} step?", step = stopped.step)) {
        progress.line(&format!(
            "starting again; what the earlier build made is still at {kept}",
            kept = build::kept_at(&stopped.params.destination).display()
        ));
        return Ok(None);
    }
    let id = stopped.params.base;
    lifecycle::retry(store, stopped.operation, &build::plan(&stopped.params, progress)?)?;
    let base = bases::get(store.conn(), id)?
        .ok_or(Error::StoreMissingRow { table: "base", id: id.to_string() })?;
    Ok(Some(Outcome {
        base,
        fingerprint: key.fingerprint.clone(),
        origin: Some(stopped.params.origin),
    }))
}

enum Attempt {
    /// Its parameters read back, so it can be carried on. Boxed, because a whole set
    /// of build parameters beside a path and a sentence is a lopsided value to move.
    Resumable(Box<Stopped>),
    /// Its parameters were written in a shape this release does not read. Nothing can
    /// be rebuilt from them, and the directory the attempt left is named so that it is
    /// not silently orphaned.
    Unreadable {
        /// Where that attempt was assembling its base.
        destination: std::path::PathBuf,
        /// Why the parameters could not be read.
        why: String,
    },
}

struct Stopped {
    /// The run, as the journal names it.
    operation: OperationId,
    /// What that run was building.
    params: Params,
    /// The step that failed, by its journal key.
    step: String,
    /// What the step reported, which for a tool holds the tail of both its streams.
    why: String,
}

#[derive(serde::Deserialize)]
struct Recognisable {
    /// The workspace key the attempt was building for.
    fingerprint: WorkspaceFp,
    /// The platform it was building on.
    platform: Platform,
    /// Where it was assembling the base.
    destination: std::path::PathBuf,
}

fn stopped_at(store: &Store, key: &Key) -> Result<Option<Attempt>> {
    for record in journal::failed(store.conn(), build::KIND)? {
        let Ok(known) = serde_json::from_value::<Recognisable>(record.params.clone()) else {
            continue;
        };
        if known.fingerprint != key.fingerprint || known.platform != key.platform {
            continue;
        }
        if !build::unfinished(&known.destination) {
            continue;
        }
        let params = match serde_json::from_value::<Params>(record.params.clone()) {
            Ok(params) => params,
            Err(error) => {
                return Ok(Some(Attempt::Unreadable {
                    destination: known.destination,
                    why: error.to_string(),
                }));
            }
        };
        let Some((step, why)) = failing_step(store, record.id)? else { continue };
        let stopped = Stopped { operation: record.id, params, step, why };
        return Ok(Some(Attempt::Resumable(Box::new(stopped))));
    }
    Ok(None)
}

fn failing_step(store: &Store, id: OperationId) -> Result<Option<(String, String)>> {
    for step in journal::steps(store.conn(), id)? {
        if step.state != journal::StepState::Applying {
            continue;
        }
        let why = step
            .output
            .as_ref()
            .and_then(|output| output.get("failed"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("no reason was recorded")
            .to_owned();
        return Ok(Some((step.key, why)));
    }
    Ok(None)
}

fn workspace_key(git: &Git, platform: &Platform) -> Result<WorkspaceFp> {
    let entries = GitTreeAtCommit::new(git, "HEAD").entries()?;
    Ok(fingerprint::compute_workspace(&fingerprint::select(&entries), platform)?.key)
}

struct Key {
    /// The workspace key.
    fingerprint: WorkspaceFp,
    /// The platform.
    platform: Platform,
    /// The commit the tree is put at.
    commit: CommitId,
}

fn warm(
    store: &Store,
    project: ProjectId,
    fingerprint: &WorkspaceFp,
    platform: &Platform,
) -> Result<Option<Base>> {
    let Some(base) = bases::find(store.conn(), project, fingerprint, platform)? else {
        return Ok(None);
    };
    if !base.path.is_dir() {
        tracing::warn!(base = %base.id, path = %base.path.display(), "base directory has gone");
        bases::delete(store.conn(), base.id)?;
        return Ok(None);
    }
    if !build::is_built(&base.path) {
        tracing::warn!(base = %base.id, path = %base.path.display(), "base is still being built");
        return Ok(None);
    }
    bases::touch(store.conn(), base.id, Timestamp::now())?;
    Ok(Some(base))
}

fn report(base: &Base, recipe: &Recipe, progress: &Arc<dyn Reporter>) {
    let readiness = warmth::of(recipe, &base.path, warmth::Tree::Base);
    let cold = readiness.cold();
    if cold.is_empty() {
        progress.line(&format!("base {id} is warm for this workspace", id = base.id));
    } else {
        progress.line(&format!("base {id} answers this workspace but is not ready", id = base.id));
    }
    for (part, state) in readiness.parts() {
        if let Some(why) = state.why() {
            progress.line(&format!("  {part}: {why}"));
        }
    }
}

fn build_one(
    store: &mut Store,
    request: &Request,
    key: &Key,
    installs: &[pin::Install],
    progress: &Arc<dyn Reporter>,
) -> Result<Outcome> {
    let id = BaseId::from_ulid(ulid::Ulid::new());
    let origin = origin_for(store, request, key)?;
    let params = Params {
        base: id,
        project: request.project.id,
        fingerprint: key.fingerprint.clone(),
        platform: key.platform.clone(),
        commit: key.commit.clone(),
        destination: home::for_base(&request.state_dir, &request.project.name, id),
        state_dir: request.state_dir.clone(),
        origin: origin.clone(),
        objects: request.source.clone(),
        excludes: request.recipe.base.exclude.clone(),
        installs: installs.to_vec(),
        nodal_version: Version::of_this_binary(),
        tools: provenance::of(&request.recipe, &ThisHost),
        recipe_digest: fingerprint::compute_recipe(&request.recipe)?,
        warm: build::warm_argv(&request.recipe, request.warm),
        planned_at: Timestamp::now(),
    };
    lifecycle::run(store, &build::plan(&params, progress)?)?;
    let base = bases::get(store.conn(), id)?
        .ok_or(Error::StoreMissingRow { table: "base", id: id.to_string() })?;
    progress.line(&format!("base {id} is built"));
    Ok(Outcome { base, fingerprint: key.fingerprint.clone(), origin: Some(origin) })
}

fn origin_for(store: &Store, request: &Request, key: &Key) -> Result<Origin> {
    let candidates: Vec<Base> = bases::list_for_project(store.conn(), request.project.id)?
        .into_iter()
        .filter(|base| base.platform == key.platform && build::is_built(&base.path))
        .collect();
    if let Some((base, distance)) = nearest(&candidates, &key.commit) {
        return Ok(Origin::Neighbour { base: base.id, path: base.path.clone(), distance });
    }
    let git = Git::open(&request.source)?;
    match git.remote_url(build::ORIGIN)? {
        Some(url) => Ok(Origin::Remote { url }),
        None => Ok(Origin::Checkout { path: url_of(&request.source)? }),
    }
}

fn url_of(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| Error::InvalidValue {
        kind: "checkout path",
        value: path.to_string_lossy().into_owned(),
    })
}

fn nearest<'a>(candidates: &'a [Base], commit: &CommitId) -> Option<(&'a Base, Option<u32>)> {
    let mut measured: Vec<(&Base, Option<u32>)> =
        candidates.iter().map(|base| (base, distance(base, commit))).collect();
    measured.sort_by_key(|(base, distance)| {
        (distance.unwrap_or(u32::MAX), std::cmp::Reverse(base.last_used), base.id)
    });
    measured.first().copied()
}

fn distance(base: &Base, commit: &CommitId) -> Option<u32> {
    let git = Git::open(&base.path).ok()?;
    if !git.has_commit(commit.as_str()).ok()? {
        return None;
    }
    git.distance(base.commit.as_str(), commit.as_str()).ok()
}

/// Every base of a project, with the number of units holding it, newest use first.
///
/// # Errors
/// Whatever the registry reports.
pub fn list(store: &Store, project: ProjectId, recipe: &Recipe) -> Result<Vec<BaseRow>> {
    let mut rows = Vec::new();
    for base in bases::list_for_project(store.conn(), project)? {
        let pins = environments::count_for_base(store.conn(), base.id)?;
        let readiness = warmth::of(recipe, &base.path, warmth::Tree::Base);
        rows.push(BaseRow { base, pins, disk_bytes: None, readiness });
    }
    rows.reverse();
    Ok(rows)
}

/// How many units hold a base against eviction.
///
/// # Errors
/// Whatever the registry reports.
pub fn pins(store: &Store, id: BaseId) -> Result<u32> {
    environments::count_for_base(store.conn(), id)
}

/// The base a name refers to. A full identifier, or enough of the front of one to be
/// unambiguous, which is what `nodal base ls` prints.
///
/// # Errors
/// [`Error::BaseUnknown`] when no base of the project starts with the name, or more
/// than one does.
pub fn resolve(store: &Store, project: ProjectId, name: &str) -> Result<Base> {
    let mut found = bases::list_for_project(store.conn(), project)?
        .into_iter()
        .filter(|base| base.id.to_string().starts_with(name));
    let first = found.next().ok_or_else(|| Error::BaseUnknown { name: name.to_owned() })?;
    if found.next().is_some() {
        return Err(Error::BaseUnknown { name: name.to_owned() });
    }
    Ok(first)
}

/// Remove one base: its directory first, then its row.
///
/// # Errors
/// [`Error::BasePinned`] when a unit still holds the base, [`Error::Io`] when the
/// directory could not be removed, and whatever the registry reports.
pub fn evict(store: &Store, id: BaseId, progress: &dyn Reporter) -> Result<Base> {
    let base =
        bases::get(store.conn(), id)?.ok_or_else(|| Error::BaseUnknown { name: id.to_string() })?;
    let pins = environments::count_for_base(store.conn(), id)?;
    if pins > 0 {
        return Err(Error::BasePinned { base: id, pins });
    }
    progress.line(&format!("removing base {id}"));
    remove(&base.path)?;
    bases::delete(store.conn(), id)?;
    Ok(base)
}

/// Evict the idle bases a project has beyond the number it keeps.
///
/// # Errors
/// As [`evict`], except that a pinned base is skipped here rather than refused: this
/// is the sweep, and refusing it would be refusing to collect anything.
pub fn gc(
    store: &Store,
    project: ProjectId,
    keep: usize,
    progress: &dyn Reporter,
) -> Result<Vec<Base>> {
    let mut candidates: Vec<lru::Candidate> = Vec::new();
    for base in bases::list_for_project(store.conn(), project)? {
        let pins = environments::count_for_base(store.conn(), base.id)?;
        candidates.push(lru::Candidate { id: base.id, last_used: base.last_used, pins });
    }
    lru::evictable(&candidates, keep).into_iter().map(|id| evict(store, id, progress)).collect()
}

fn remove(path: &Path) -> Result<()> {
    remove_tree(path)
}
