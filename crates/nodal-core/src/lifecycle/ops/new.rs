//! `nodal new`: a unit, the branch it owns, and a home to work in.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};

use crate::context::atomic::{self, FileLock};
use crate::env::files;
use crate::env::secrets::MachineSecrets;
use crate::env::{Produced, StandIns, resolve as resolve_env};
use crate::fingerprint;
use crate::git::{Git, carry, refs, scrub};
use crate::lifecycle::hooks::{self, Approvals, Context, Phase, Registered, Runner};
use crate::lifecycle::journal::Operation;
use crate::lifecycle::step::{Commit, Output, Outputs, Plan, Step, nothing};
use crate::lifecycle::{Rebuild, guard, identity, marker, run};
use crate::model::{
    BranchName, CommitId, EnvId, EnvState, Environment, Epistemic, EventKind, HostName, Objective,
    PortBlock, PortName, Ports, Project, ProjectId, ProjectName, Recipe, RemoteUrl, Slug,
    Timestamp, Unit, UnitId, UnitStatus,
};
use crate::output::view::{Arrival, Created};
use crate::paths;
use crate::services::ports;
use crate::store::{Store, environments, events, projects, units};
use crate::substrate::build::ThisHost;
use crate::substrate::pin::{self, Install};
use crate::substrate::{self, Reporter, build, tools, warmth};
use crate::workspace::relocate::InvalidateCache;
use crate::workspace::sharing::Sharing;
use crate::workspace::{Excludes, Materializer, home, relocate, remove, select_backend, tracked};
use crate::{Error, Result};

/// What this operation is called in the journal.
pub const KIND: &str = "new";

/// The prefix every unit's branch carries, so a unit's branch is recognisable in
/// `git branch` and in a pull request list.
pub const BRANCH_PREFIX: &str = "nodal/";

const APP_PORT: &str = "app";

pub(super) const RELOCATE: &str = "home.relocate";

pub(super) const MATERIALIZE: &str = "home.materialize";

pub(super) const CARRY: &str = "home.carry";

const WARM_BUILD: bool = false;

const SLUG_WORDS: usize = 2;

const DEFAULT_SLUG: &str = "unit";

const SLUG_ATTEMPTS: u32 = 1_000;

const CONFLICT_RETRIES: usize = 32;

const CLAIM_TTL_SECS: i64 = 60;

/// What a person asked `nodal new` for.
#[derive(Debug, Clone)]
pub struct Request {
    /// A directory in the project. The repository holding it is read to decide which
    /// base the unit wants; it is never what the home is cloned from.
    pub source: PathBuf,
    /// What the unit is for, as it was stated.
    pub objective: Option<Objective>,
    /// How that objective is known. [`Epistemic::Stated`] is what a person typing one
    /// means; [`Epistemic::Observed`] is what an adapter recovering one from an agent's
    /// own records means, and a person reading the unit later is told which they have
    /// ([`crate::model::Unit::objective_epistemic`]).
    pub objective_epistemic: Epistemic,
    /// The handle to use, when a person chose one instead of letting it be derived.
    pub name: Option<Slug>,
    /// The branch the work starts from, when it is known.
    pub parent_branch: Option<BranchName>,
    /// Whether the project's own hooks run. `false` is `--no-hooks`.
    pub hooks: bool,
    /// Whether the unit starts with the checkout's uncommitted work in it. `true` is
    /// `--carry`.
    pub carry: bool,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            source: PathBuf::new(),
            objective: None,
            objective_epistemic: Epistemic::Stated,
            name: None,
            parent_branch: None,
            hooks: true,
            carry: false,
        }
    }
}

/// Everything the plan is built from, and the whole of what the journal keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Params {
    /// The project the unit belongs to. Its row is written before the operation starts.
    pub project: Project,
    /// The project's effective recipe, which decides the exclusions and the ports.
    pub recipe: Recipe,
    /// Where the base is: the tree the home is a clone of. *Which* base it is, is the
    /// environment row's `base_id`, so the two cannot disagree.
    pub base_path: PathBuf,
    /// Where Nodal keeps its state on this machine.
    pub state_dir: PathBuf,
    /// The person's own checkout, which the home copies refs out of.
    #[serde(default)]
    pub checkout: PathBuf,
    /// Whether the plan carries the checkout's uncommitted work into the home.
    #[serde(default)]
    pub carry: bool,
    /// The unit row the operation ends by writing.
    pub unit: Unit,
    /// The environment row it writes beside it, before its ports are granted.
    pub environment: Environment,
    /// The block this project's ports come from.
    pub block: PortBlock,
    /// The names ports are granted under.
    pub ports: Vec<PortName>,
    /// Every install the base did not run, because no home receives what it writes
    /// ([`crate::substrate::pin::Site`]).
    #[serde(default)]
    pub installs: Vec<Install>,
}

/// Create a unit: choose its name, place its home, run the plan, and report the result.
///
/// # Errors
/// [`Error::UnitBranchHeld`] when another open unit already holds the branch,
/// [`Error::InsideSource`] when the home would overlap a tree Nodal knows,
/// [`Error::OperationStep`] when a step failed, in which case the steps before it were
/// undone, and whatever Git, the filesystem or the registry reported.
pub fn create(
    store: &mut Store,
    request: &Request,
    progress: &Arc<dyn Reporter>,
) -> Result<Created> {
    if let Some((home, unit)) = containing_home(store.conn(), &request.source)? {
        return Err(Error::InsideHome { home, unit });
    }
    let attempts = if request.name.is_none() { CONFLICT_RETRIES } else { 1 };
    for attempt in 0..attempts {
        match create_once(store, request, progress) {
            Ok(created) => return Ok(created),
            Err(Error::StoreConflict { .. }) if attempt + 1 < attempts => {}
            Err(error) => return Err(error),
        }
    }
    create_once(store, request, progress)
}

fn create_once(
    store: &mut Store,
    request: &Request,
    progress: &Arc<dyn Reporter>,
) -> Result<Created> {
    let Prepared { params, runner, _claim } = prepare(store, request, progress)?;
    let environment = params.environment.id;
    let context = context_of(&params);
    runner.run(Phase::PreNew, &params.project.root, &context, &hooks::before_the_rows())?;
    let done = run(store, &plan(&params)?)?;
    let owner = Registered { conn: store.conn() };
    runner.run(Phase::PostNew, &params.environment.home, &context, &owner)?;
    let created = Created::of(
        &params.unit,
        &read_back(store, environment)?,
        Arrival::Created,
        Timestamp::now(),
    )?;
    let readiness = warmth::of(&params.recipe, &params.environment.home, warmth::Tree::Home);
    let pinned = tools::readings(&params.recipe, &ThisHost);
    Ok(created
        .keeping(done.outputs.read(MATERIALIZE)?.unwrap_or_default())
        .ready(readiness)
        .pinning(pinned))
}

/// The unit home `start` is in, and whose it is, when the registry agrees that it is
/// one.
///
/// # Errors
/// [`Error::Store`] when the registry could not be read.
pub fn containing_home(conn: &Connection, start: &Path) -> Result<Option<(PathBuf, UnitId)>> {
    let resolved = paths::resolve(start);
    for directory in resolved.ancestors() {
        let Ok(Some(unit)) = marker::read(directory) else { continue };
        if let Some(home) = home_of(conn, unit, directory)? {
            return Ok(Some((home, unit)));
        }
    }
    Ok(None)
}

fn home_of(conn: &Connection, unit: UnitId, directory: &Path) -> Result<Option<PathBuf>> {
    if units::get(conn, unit)?.is_none() {
        return Ok(None);
    }
    Ok(environments::list_for_unit(conn, unit)?
        .into_iter()
        .find(|environment| paths::resolve(&environment.home) == directory)
        .map(|environment| environment.home))
}

pub(super) fn hooks_of(
    project: &Project,
    recipe: &Recipe,
    state_dir: &Path,
    enabled: bool,
) -> Result<Runner> {
    Ok(Runner {
        project: project.root.clone(),
        hooks: recipe.hooks.clone(),
        approvals: Approvals::open(hooks::path_in(state_dir))?,
        enabled,
    })
}

fn context_of(params: &Params) -> Context {
    Context {
        source: params.project.root.clone(),
        root: params.environment.home.clone(),
        unit: params.unit.id,
        slug: params.unit.slug.clone(),
        branch: params.unit.branch.clone(),
        parent: params.environment.base_id.map(|base| base.to_string()),
        environment: params.environment.id,
    }
}

const RUNS: &[Phase] = &[Phase::PreNew, Phase::PostNew];

struct Prepared {
    params: Params,
    runner: Runner,
    _claim: Option<SlugClaim>,
}

fn prepare(store: &mut Store, request: &Request, progress: &Arc<dyn Reporter>) -> Result<Prepared> {
    let git = Git::open(&request.source)?;
    git.ensure_no_operation_in_progress()?;
    let source = git.top_level()?;
    refuse_uncarryable(&source, request)?;
    let effective = crate::recipe::load(&source)?;
    let project = ensure_project(store, &source, &effective.recipe)?;
    let block = ports::ensure_block(store, project.id)?;
    let state_dir = home::directory()?;

    let (name, claim) = if request.name.is_some() {
        (
            choose_name(
                store.conn(),
                project.id,
                request.name.as_ref(),
                request.objective.as_ref(),
            )?,
            None,
        )
    } else {
        reserve_derived_name(store.conn(), &state_dir, project.id, request.objective.as_ref())?
    };
    let branch = branch_of(&name.branch)?;
    refuse_held_branch(store.conn(), project.id, &branch)?;

    let forked_at = fork_point(&git, &source, request.parent_branch.as_ref())?;
    let unit = new_unit(project.id, &name.slug, &branch, request, forked_at);
    let mut environment = new_environment(unit.id, &project.name, &state_dir, unit.created_at);
    guard::placement(store.conn(), &environment.home, &source)?;

    let runner = hooks_of(&project, &effective.recipe, &state_dir, request.hooks)?;
    runner.refuse_unrunnable(RUNS, &branch, &project.root, &environment.home)?;

    let wanted = substrate::Request {
        project: project.clone(),
        source: source.clone(),
        recipe: effective.recipe.clone(),
        state_dir: state_dir.clone(),
        warm: WARM_BUILD,
    };
    let base = substrate::ensure(store, &wanted, progress)?;
    environment.base_id = Some(base.base.id);
    environment.ws_fp_materialized = Some(base.fingerprint);

    let installs = pin::in_the_home(&effective.recipe, &ThisHost, &source)?;
    for install in &installs {
        progress.line(&format!(
            "{} is excluded from every home, so `{}` installs here rather than in the base",
            install.at.excluded().map(|path| path.display().to_string()).unwrap_or_default(),
            install.manager.program()
        ));
    }

    Ok(Prepared {
        params: Params {
            ports: port_names(&effective.recipe),
            recipe: effective.recipe,
            project,
            base_path: base.base.path,
            checkout: source,
            state_dir,
            carry: request.carry,
            unit,
            environment,
            block,
            installs,
        },
        runner,
        _claim: claim,
    })
}

fn refuse_uncarryable(source: &Path, request: &Request) -> Result<()> {
    if !request.carry {
        return Ok(());
    }
    if let Some(branch) = &request.parent_branch {
        return Err(Error::CarryFrom { branch: branch.as_str().to_owned() });
    }
    carry::read(source).map(drop)
}

fn fork_point(git: &Git, checkout: &Path, from: Option<&BranchName>) -> Result<Option<CommitId>> {
    let Some(branch) = from else {
        return git.head_position()?.map(|(_, oid)| CommitId::parse(oid.to_string())).transpose();
    };
    let candidates = [format!("refs/heads/{branch}"), format!("refs/remotes/origin/{branch}")];
    for candidate in &candidates {
        if let Some(oid) = git.rev_parse_opt(candidate)? {
            return CommitId::parse(oid.to_string()).map(Some);
        }
    }
    Err(Error::GitUnknownBranch {
        repo: checkout.to_path_buf(),
        branch: branch.as_str().to_owned(),
    })
}

/// The plan: eight steps in the home, a ninth when the create carries, then one
/// registry write.
///
/// # Errors
/// [`Error::Render`] when the parameters cannot be written to the journal.
pub fn plan(params: &Params) -> Result<Plan> {
    let home = params.environment.home.clone();
    let value = serde_json::to_value(params)
        .map_err(|source| Error::Render { kind: "operation parameters", source })?;
    let plan = Plan::new(KIND, params.unit.slug.to_string(), value, commit_of(params))
        .then(Materialize {
            base: params.base_path.clone(),
            home: home.clone(),
            excludes: Excludes::with_recipe(&params.recipe.base.exclude),
            backend: select_backend(&Sharing::ensure(&params.state_dir)),
        })
        .then(Relocate {
            home: home.clone(),
            base: params.base_path.clone(),
            relocator: InvalidateCache::with_recipe(&params.recipe.base.invalidate),
        })
        .then(Scrub { home: home.clone() })
        .then(RefreshRefs { home: home.clone(), checkout: params.checkout.clone() })
        .then(TakeBranch {
            home: home.clone(),
            branch: params.unit.branch.clone(),
            start: params.unit.base_commit.clone(),
        })
        .then(InstallDependencies { home: home.clone(), installs: params.installs.clone() })
        .then(files::Hide { home: home.clone() })
        .then(marker::WriteMarker { home, unit: params.unit.id })
        .then(Activate {
            project: params.project.clone(),
            unit: params.unit.clone(),
            environment: params.environment.clone(),
            recipe: params.recipe.clone(),
            block: params.block,
            state_dir: params.state_dir.clone(),
        });
    if !params.carry {
        return Ok(plan);
    }
    Ok(plan.then(Carry {
        home: params.environment.home.clone(),
        checkout: params.checkout.clone(),
        start: params.unit.base_commit.clone(),
    }))
}

fn commit_of(params: &Params) -> Commit {
    let (unit, environment) = (params.unit.clone(), params.environment.clone());
    let (block, names) = (params.block, params.ports.clone());
    let idle_hours = params.recipe.lock_idle_hours();
    Box::new(move |tx: &Transaction<'_>, outputs: &Outputs| -> Result<Output> {
        units::insert(tx, &unit)?;
        environments::insert(tx, &environment)?;
        let granted = ports::allocate(tx, block, environment.id, &names)?;
        environments::set_ports(tx, environment.id, &granted)?;
        record_relocation(tx, unit.id, environment.id, outputs.read(RELOCATE)?.as_ref())?;
        record_carry(tx, unit.id, environment.id, outputs.read(CARRY)?.as_ref())?;
        crate::runtime::lock::open(tx, unit.id, idle_hours, Timestamp::now())?;
        Ok(nothing())
    })
}

pub(super) fn record_relocation(
    tx: &Transaction<'_>,
    unit: UnitId,
    environment: EnvId,
    report: Option<&relocate::Report>,
) -> Result<()> {
    let Some(report) = report.filter(|report| !report.changed_nothing()) else {
        return Ok(());
    };
    events::note(
        tx,
        (unit, Some(environment)),
        EventKind::Note,
        report.describe(),
        &[
            ("relocator", report.relocator.clone()),
            ("from", report.from.display().to_string()),
            ("to", report.to.display().to_string()),
            ("removed", report.removed.len().to_string()),
        ],
    )
}

fn record_carry(
    tx: &Transaction<'_>,
    unit: UnitId,
    environment: EnvId,
    report: Option<&carry::Report>,
) -> Result<()> {
    let Some(report) = report.filter(|report| !report.carried_nothing()) else {
        return Ok(());
    };
    events::note(
        tx,
        (unit, Some(environment)),
        EventKind::Note,
        report.describe(),
        &[
            ("staged", report.staged.to_string()),
            ("unstaged", report.unstaged.to_string()),
            ("untracked", report.untracked.to_string()),
            ("files", report.files.to_string()),
            ("bytes", report.bytes.to_string()),
        ],
    )
}

/// Finding an interrupted create again, from what the journal kept.
pub struct New;

impl Rebuild for New {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn rebuild(&self, record: &Operation) -> Result<Plan> {
        let params: Params = serde_json::from_value(record.params.clone()).map_err(|_| {
            Error::InvalidValue { kind: "create parameters", value: record.id.to_string() }
        })?;
        plan(&params)
    }
}

pub(super) struct Materialize {
    /// The base being cloned. A warm tree at the workspace's commit, with the
    /// dependencies installed and nothing uncommitted in it.
    pub(super) base: PathBuf,
    /// Where it is cloned to.
    pub(super) home: PathBuf,
    /// What the clone leaves out.
    pub(super) excludes: Excludes,
    /// The one backend chosen for this operation, before it started.
    pub(super) backend: Box<dyn Materializer>,
}

impl Step for Materialize {
    fn key(&self) -> String {
        String::from(MATERIALIZE)
    }

    fn apply(&self) -> Result<Output> {
        let mut excludes = self.excludes.clone();
        let kept = tracked::enforce(&self.base, &mut excludes)?;
        remove_tree(&self.home)?;
        if let Some(parent) = self.home.parent() {
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
        }
        self.backend.clone_tree(&self.base, &self.home, &excludes)?;
        serde_json::to_value(kept)
            .map_err(|source| Error::Render { kind: "kept exclusion rows", source })
    }

    fn undo(&self) -> Result<()> {
        remove_tree(&self.home)
    }
}

pub(super) struct Relocate {
    /// The home that was cloned.
    pub(super) home: PathBuf,
    /// The base it was cloned from, which is the path its content was made at.
    pub(super) base: PathBuf,
    /// What is removed, and why.
    pub(super) relocator: InvalidateCache,
}

impl Step for Relocate {
    fn key(&self) -> String {
        String::from(RELOCATE)
    }

    fn apply(&self) -> Result<Output> {
        let report = self.relocator.relocate(&self.home, &self.base, &self.home)?;
        if report.changed_nothing() {
            return Ok(nothing());
        }
        tracing::info!(
            home = %self.home.display(),
            removed = report.removed.len(),
            examined = report.examined,
            "removed caches that record the path they were made at"
        );
        serde_json::to_value(report)
            .map_err(|source| Error::Render { kind: "relocation report", source })
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct Scrub {
    /// The home that was cloned.
    pub(super) home: PathBuf,
}

impl Step for Scrub {
    fn key(&self) -> String {
        String::from("git.scrub")
    }

    fn apply(&self) -> Result<Output> {
        Git::open(&self.home)?.scrub(&scrub::Options::default())?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct RefreshRefs {
    /// The home the refs are copied into.
    pub(super) home: PathBuf,
    /// The checkout they are copied out of. An empty path means a plan rebuilt from an
    /// older journal, which had no refresh step and is left without one.
    pub(super) checkout: PathBuf,
}

impl Step for RefreshRefs {
    fn key(&self) -> String {
        String::from("git.refresh")
    }

    fn apply(&self) -> Result<Output> {
        if self.checkout.as_os_str().is_empty() {
            return Ok(nothing());
        }
        let specs = [refs::MIRROR_ORIGIN, refs::MIRROR_HEADS];
        Git::at(&self.home).refresh_from(&self.checkout, &specs)?;
        crate::context::refresh::stamp(&self.checkout).write(&self.home)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct InstallDependencies {
    /// The home the install runs in.
    pub(super) home: PathBuf,
    /// The installs, in the recipe's order. Empty for nearly every project.
    pub(super) installs: Vec<Install>,
}

impl Step for InstallDependencies {
    fn key(&self) -> String {
        String::from("home.install")
    }

    fn apply(&self) -> Result<Output> {
        for install in &self.installs {
            if !install.prepare.is_empty() {
                let prepare = build::runnable(&install.prepare, &self.home);
                build::install(&self.home, install.manager, &prepare, &install.env)?;
            }
            let argv = build::runnable(&install.argv, &self.home);
            build::install(&self.home, install.manager, &argv, &install.env)?;
        }
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct TakeBranch {
    /// The home whose repository the branch is created in.
    pub(super) home: PathBuf,
    /// The commit the work starts at, as [`fork_point`] read it off the checkout.
    pub(super) start: Option<CommitId>,
    /// The branch the unit owns.
    pub(super) branch: BranchName,
}

impl Step for TakeBranch {
    fn key(&self) -> String {
        String::from("git.branch")
    }

    fn apply(&self) -> Result<Output> {
        let git = Git::open(&self.home)?;
        let name = self.branch.as_str();
        if git.current_branch()?.as_deref() == Some(name) {
            return Ok(nothing());
        }
        if git.branch_exists(name)? {
            git.switch(name)?;
            return Ok(nothing());
        }
        git.switch_new(name, self.start.as_ref().map(CommitId::as_str))?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct Carry {
    /// The home the work is put into.
    pub(super) home: PathBuf,
    /// The checkout it is read out of, and left as it was.
    pub(super) checkout: PathBuf,
    /// The commit the unit's branch was started at, as [`fork_point`] read it. The
    /// patches are against the checkout's `HEAD`, so a home standing anywhere else is a
    /// home this must not write to.
    pub(super) start: Option<CommitId>,
}

impl Step for Carry {
    fn key(&self) -> String {
        String::from(CARRY)
    }

    fn apply(&self) -> Result<Output> {
        let work = carry::read(&self.checkout)?;
        if self.start.as_ref().is_some_and(|start| start.as_str() != work.head.as_str()) {
            return Err(Error::CarryUnanchored { repo: self.checkout.clone() });
        }
        let git = Git::open(&self.home)?;
        let report = carry::reproduce(&work, &self.checkout, &self.home, &git.git_dir()?)?;
        tracing::info!(
            home = %self.home.display(),
            files = report.files,
            bytes = report.bytes,
            "carried the checkout's uncommitted work into the home"
        );
        serde_json::to_value(report)
            .map_err(|source| Error::Render { kind: "carry report", source })
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct Activate {
    /// The project, for the identity variables.
    pub(super) project: Project,
    /// The unit, for the same.
    pub(super) unit: Unit,
    /// The materialisation, for the same.
    pub(super) environment: Environment,
    /// What the project declares it needs.
    pub(super) recipe: Recipe,
    /// The block this project's ports come from. A stand-in takes a port of it.
    pub(super) block: PortBlock,
    /// Where the per-machine secrets file lives.
    pub(super) state_dir: PathBuf,
}

impl Step for Activate {
    fn key(&self) -> String {
        String::from("env.activate")
    }

    fn apply(&self) -> Result<Output> {
        let machine = MachineSecrets::open(MachineSecrets::path_in(&self.state_dir))?;
        let subject = (&self.unit, &self.environment, &self.project);
        let stand_ins = StandIns::new(self.unit.slug.clone(), self.block, &self.recipe);
        let activation =
            resolve_env(subject, &self.recipe, &Produced::default(), Some(&stand_ins), &machine)?;
        let manifest = activation.manifest(&self.unit, &self.environment, &self.project);
        for note in files::write(&self.environment.home, &activation, &manifest)? {
            eprintln!("nodal: activation: {note}");
        }
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        files::remove(&self.environment.home)
    }
}

pub(super) fn remove_tree(path: &Path) -> Result<()> {
    remove::tree(path)
}

/// The project at `root`, recorded if this is the first time Nodal has seen it.
///
/// # Errors
/// [`Error::Render`] when the recipe could not be digested, and whatever the registry
/// reports.
pub fn ensure_project(store: &mut Store, root: &Path, recipe: &Recipe) -> Result<Project> {
    let root = paths::resolve(root);
    let root = root.as_path();
    let remote = identity::remote_of(root);
    if let Some(found) = find(store.conn(), root, remote.as_ref())? {
        return Ok(identity::here(found, root));
    }
    let fresh = Project {
        id: ProjectId::from_ulid(ulid::Ulid::new()),
        root: root.to_path_buf(),
        name: name_of(root),
        recipe_hash: fingerprint::compute_recipe(recipe)?,
        created_at: Timestamp::now(),
        remote_url: remote.clone(),
    };
    let tx = store.transaction()?;
    let project = if let Some(found) = find(&tx, root, remote.as_ref())? {
        found
    } else {
        projects::insert(&tx, &fresh)?;
        fresh
    };
    tx.commit().map_err(crate::store::row::store_error(store.conn()))?;
    Ok(identity::here(project, root))
}

/// The schema version that gave a project row its remote.
pub const REMOTE_VERSION: u32 = 9;

/// Give every recorded project its remote, reading each checkout's `origin`.
///
/// # Errors
/// Whatever the registry reports while the rows are read or written.
pub fn backfill_remotes(store: &mut Store) -> Result<usize> {
    let rows = projects::list(store.conn())?;
    let mut filled = 0;
    for project in rows.into_iter().filter(|project| project.remote_url.is_none()) {
        let Some(remote) = identity::remote_of(&project.root) else { continue };
        if projects::find_by_remote(store.conn(), &remote)?.is_some() {
            continue;
        }
        if projects::set_remote_url(store.conn(), project.id, &remote)? {
            filled += 1;
        }
    }
    Ok(filled)
}

fn find(
    conn: &rusqlite::Connection,
    root: &Path,
    remote: Option<&RemoteUrl>,
) -> Result<Option<Project>> {
    let Some(mut found) = identity::project_at(conn, root)? else { return Ok(None) };
    if let (Some(remote), None) = (remote, found.remote_url.as_ref()) {
        projects::set_remote_url(conn, found.id, remote)?;
        found.remote_url = Some(remote.clone());
    }
    Ok(Some(found))
}

/// What a project is called: the name of the directory it is rooted at.
#[must_use]
pub fn name_of(root: &Path) -> ProjectName {
    root.file_name()
        .and_then(|name| ProjectName::parse(name.to_string_lossy()).ok())
        .unwrap_or_else(|| ProjectName::parse("project").unwrap_or_else(|_| unreachable!()))
}

pub(super) struct Name {
    /// The handle, unique among every unit of the project.
    pub(super) slug: Slug,
    /// The name the person asked for, which the branch carries even when the handle had
    /// to be given a suffix to stay unique.
    pub(super) branch: String,
}

struct SlugClaim {
    lock_path: PathBuf,
    claims_path: PathBuf,
    slug: String,
    token: String,
}

impl Drop for SlugClaim {
    fn drop(&mut self) {
        let Ok(_guard) = FileLock::acquire(&self.lock_path) else { return };
        let entries = read_live_claims(&self.claims_path, Timestamp::now().unix_seconds());
        let kept: Vec<_> = entries
            .into_iter()
            .filter(|(s, tok, _, _)| !(s == &self.slug && tok == &self.token))
            .collect();
        drop(write_claims(&self.claims_path, &kept));
    }
}

fn reserve_derived_name(
    conn: &rusqlite::Connection,
    state_dir: &Path,
    project: ProjectId,
    derive_from: Option<&Objective>,
) -> Result<(Name, Option<SlugClaim>)> {
    let asked = derive_slug(derive_from)?;
    let locks_dir = state_dir.join(".locks");
    let lock_path = locks_dir.join(format!("slug-{project}.lock"));
    let claims_path = locks_dir.join(format!("slug-{project}.claims"));
    let _guard = FileLock::acquire(&lock_path)?;
    let now = Timestamp::now().unix_seconds();
    let mut entries = read_live_claims(&claims_path, now);
    let active: HashSet<String> = entries.iter().map(|(slug, _, _, _)| slug.clone()).collect();

    for attempt in 1..=SLUG_ATTEMPTS {
        let slug = suffixed(&asked, attempt)?;
        let candidate_branch = branch_of(slug.as_str())?;
        if active.contains(slug.as_str())
            || held(conn, project, &slug)?
            || units::find_open_by_branch(conn, project, &candidate_branch)?.is_some()
        {
            continue;
        }
        let token = ulid::Ulid::new().to_string();
        entries.push((slug.to_string(), token.clone(), std::process::id(), now));
        write_claims(&claims_path, &entries)?;
        let branch = slug.to_string();
        let claim = SlugClaim { lock_path, claims_path, slug: branch.clone(), token };
        return Ok((Name { slug, branch }, Some(claim)));
    }
    Err(Error::InvalidValue { kind: "unit handle", value: asked.to_string() })
}

fn read_live_claims(path: &Path, now: i64) -> Vec<(String, String, u32, i64)> {
    use crate::runtime::stop::{Live, Signals as _, Target};

    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let slug = parts.next()?.to_owned();
            let token = parts.next()?.to_owned();
            let pid: u32 = parts.next()?.parse().ok()?;
            let ts: i64 = parts.next()?.parse().ok()?;
            if now.saturating_sub(ts) > CLAIM_TTL_SECS {
                return None;
            }
            if pid != std::process::id() && !Live.alive(Target::Process(pid)) {
                return None;
            }
            Some((slug, token, pid, ts))
        })
        .collect()
}

fn write_claims(path: &Path, entries: &[(String, String, u32, i64)]) -> Result<()> {
    use std::fmt::Write as _;

    let mut body = String::new();
    for (slug, token, pid, ts) in entries {
        let _ = writeln!(body, "{slug}\t{token}\t{pid}\t{ts}");
    }
    atomic::write(path, &body)
}

pub(super) fn choose_name(
    conn: &rusqlite::Connection,
    project: ProjectId,
    chosen: Option<&Slug>,
    derive_from: Option<&Objective>,
) -> Result<Name> {
    let asked = match chosen {
        Some(name) => name.clone(),
        None => derive_slug(derive_from)?,
    };
    let branch = asked.to_string();
    for attempt in 1..=SLUG_ATTEMPTS {
        let slug = suffixed(&asked, attempt)?;
        if !held(conn, project, &slug)? {
            let chosen_branch = if chosen.is_some() { branch } else { slug.to_string() };
            return Ok(Name { slug, branch: chosen_branch });
        }
    }
    Err(Error::InvalidValue { kind: "unit handle", value: branch })
}

fn held(conn: &rusqlite::Connection, project: ProjectId, slug: &Slug) -> Result<bool> {
    let found = units::find_by_slug(conn, project, slug)?;
    Ok(found.is_some_and(|unit| unit.status != UnitStatus::Archived))
}

fn suffixed(slug: &Slug, attempt: u32) -> Result<Slug> {
    if attempt == 1 {
        return Ok(slug.clone());
    }
    Slug::parse(format!("{slug}-{attempt}"))
}

fn derive_slug(objective: Option<&Objective>) -> Result<Slug> {
    let text = objective.map(Objective::as_str).unwrap_or_default();
    let words: Vec<String> = text
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(SLUG_WORDS)
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        return Slug::parse(DEFAULT_SLUG);
    }
    Slug::parse(words.join("-"))
}

pub(super) fn branch_of(name: &str) -> Result<BranchName> {
    BranchName::parse(format!("{BRANCH_PREFIX}{name}"))
}

pub(super) fn refuse_held_branch(
    conn: &rusqlite::Connection,
    project: ProjectId,
    branch: &BranchName,
) -> Result<()> {
    match units::find_open_by_branch(conn, project, branch)? {
        Some(holder) => Err(Error::UnitBranchHeld {
            branch: branch.clone(),
            slug: holder.slug,
            unit: holder.id,
        }),
        None => Ok(()),
    }
}

fn new_unit(
    project: ProjectId,
    slug: &Slug,
    branch: &BranchName,
    request: &Request,
    forked_at: Option<CommitId>,
) -> Unit {
    let now = Timestamp::now();
    Unit {
        id: UnitId::from_ulid(ulid::Ulid::new()),
        project_id: project,
        slug: slug.clone(),
        objective: request.objective.clone(),
        objective_epistemic: request.objective.as_ref().map(|_| request.objective_epistemic),
        branch: branch.clone(),
        parent_branch: request.parent_branch.clone(),
        base_commit: forked_at,
        status: UnitStatus::Open,
        created_at: now,
        updated_at: now,
    }
}

pub(super) fn new_environment(
    unit: UnitId,
    project: &ProjectName,
    state_dir: &Path,
    at: Timestamp,
) -> Environment {
    let id = EnvId::from_ulid(ulid::Ulid::new());
    Environment {
        id,
        unit_id: unit,
        attempt: 1,
        home: home::in_directory(state_dir, project, id),
        managed: true,
        base_id: None,
        ws_fp_materialized: None,
        schema_fp_materialized: None,
        host: HostName::current(),
        db_name: None,
        ports: Ports::default(),
        fixed_port: None,
        state: EnvState::Stopped,
        created_at: at,
        last_active: at,
    }
}

pub(super) fn port_names(recipe: &Recipe) -> Vec<PortName> {
    let mut names = Vec::with_capacity(recipe.services.per_unit.len() + 1);
    names.extend(PortName::parse(APP_PORT));
    for service in &recipe.services.per_unit {
        names.extend(PortName::parse(service.as_str()));
    }
    names
}

pub(super) fn read_back(store: &Store, id: EnvId) -> Result<Environment> {
    environments::get(store.conn(), id)?
        .ok_or_else(|| Error::StoreMissingRow { table: "environment", id: id.to_string() })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::path::PathBuf;

    use super::{
        DEFAULT_SLUG, Install, InstallDependencies, Step, branch_of, derive_slug, port_names,
        suffixed,
    };
    use crate::model::recipe::PackageManager;
    use crate::model::{Objective, Recipe, ServiceName, Slug};
    use crate::substrate::pin::Site;

    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("package.json"), "{\"name\":\"demo\"}\n").unwrap();
        for args in [
            &["init", "--quiet", "."][..],
            &["add", "--all"],
            &["-c", "user.email=t@example.invalid", "-c", "user.name=test", "commit", "-qm", "x"],
        ] {
            crate::git::cmd::run_ok(home.path(), args).unwrap();
        }
        home
    }

    fn moved(prepare: &[&str], argv: &[&str]) -> Install {
        Install {
            manager: PackageManager::Pnpm,
            prepare: prepare.iter().map(|word| (*word).to_owned()).collect(),
            argv: argv.iter().map(|word| (*word).to_owned()).collect(),
            env: Vec::new(),
            at: Site::Home { output: PathBuf::from("node_modules") },
            lockfile: None,
        }
    }

    #[test]
    fn the_install_a_base_skipped_runs_in_the_home() {
        let home = home();
        let step = InstallDependencies {
            home: home.path().to_path_buf(),
            installs: vec![moved(
                &["/bin/sh", "-c", "mkdir -p .made-first"],
                &["/bin/sh", "-c", "mkdir -p node_modules"],
            )],
        };

        step.apply().unwrap();
        assert!(home.path().join(".made-first").is_dir(), "the environment is made first");
        assert!(home.path().join("node_modules").is_dir());
        step.apply().unwrap();
    }

    #[test]
    fn a_failed_install_in_the_home_stops_the_create() {
        let home = home();
        let step = InstallDependencies {
            home: home.path().to_path_buf(),
            installs: vec![moved(&[], &["/bin/sh", "-c", "echo no lockfile >&2; exit 1"])],
        };
        let failed = step.apply().unwrap_err();
        let told = failed.to_string();
        assert!(matches!(failed, crate::Error::Tool { .. }), "the wrong error: {told}");
        assert!(told.contains("no lockfile"), "{told}");
    }

    #[test]
    fn an_install_that_writes_a_tracked_file_is_refused_and_the_file_put_back() {
        let home = home();
        let step = InstallDependencies {
            home: home.path().to_path_buf(),
            installs: vec![moved(&[], &["/bin/sh", "-c", "echo rewritten > package.json"])],
        };
        let refused = step.apply().unwrap_err();
        let told = refused.to_string();
        assert!(matches!(refused, crate::Error::InstallWroteTracked { .. }), "{told}");
        assert!(told.contains("package.json") && told.contains("pnpm"), "{told}");
        let content = std::fs::read_to_string(home.path().join("package.json")).unwrap();
        assert_eq!(content, "{\"name\":\"demo\"}\n", "the tracked file was not put back");
    }

    #[test]
    fn a_staged_addition_and_a_rename_are_both_put_back() {
        for script in [
            "echo x > added.txt && git add added.txt",
            "git mv package.json renamed.json",
            "git mv package.json renamed.json && echo x > added.txt && git add added.txt",
        ] {
            let home = home();
            let step = InstallDependencies {
                home: home.path().to_path_buf(),
                installs: vec![moved(&[], &["/bin/sh", "-c", script])],
            };
            let refused = step.apply().unwrap_err();
            assert!(matches!(refused, crate::Error::InstallWroteTracked { .. }), "{refused}");
            assert!(home.path().join("package.json").is_file(), "{script}: not put back");
            assert!(!home.path().join("added.txt").exists(), "{script}: the addition stayed");
            assert!(!home.path().join("renamed.json").exists(), "{script}: the new name stayed");
            let status = crate::git::cmd::run_ok(home.path(), &["status", "--porcelain"]).unwrap();
            assert_eq!(status.text().unwrap(), "", "{script}: the copy is still dirty");
        }
    }

    #[test]
    fn a_failed_install_that_wrote_a_tracked_file_names_what_was_put_back() {
        let home = home();
        let step = InstallDependencies {
            home: home.path().to_path_buf(),
            installs: vec![moved(&[], &["/bin/sh", "-c", "echo rewritten > package.json; exit 1"])],
        };
        let told = step.apply().unwrap_err().to_string();
        assert!(told.contains("put back: package.json"), "{told}");
        let content = std::fs::read_to_string(home.path().join("package.json")).unwrap();
        assert_eq!(content, "{\"name\":\"demo\"}\n");
    }

    #[test]
    fn a_lockfile_that_disagrees_is_refused_with_both_files_named() {
        let home = home();
        std::fs::write(home.path().join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
        let step = InstallDependencies {
            home: home.path().to_path_buf(),
            installs: vec![moved(
                &[],
                &["/bin/sh", "-c", "echo ERR_PNPM_OUTDATED_LOCKFILE; seq 60; exit 1"],
            )],
        };
        let refused = step.apply().unwrap_err();
        let told = refused.to_string();
        assert!(matches!(refused, crate::Error::LockfileMismatch { .. }), "{told}");
        for word in
            ["ERR_PNPM_OUTDATED_LOCKFILE", "pnpm-lock.yaml", "package.json", "in the project"]
        {
            assert!(told.contains(word), "{word} is not in the refusal: {told}");
        }
    }

    #[test]
    fn a_project_that_excludes_no_install_output_runs_nothing_in_the_home() {
        let home = tempfile::tempdir().unwrap();
        let step = InstallDependencies { home: home.path().to_path_buf(), installs: Vec::new() };
        step.apply().unwrap();
        assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
    }

    fn objective(text: &str) -> Objective {
        Objective::parse(text).unwrap()
    }

    #[test]
    fn a_handle_is_the_first_two_words_of_what_was_stated() {
        let stated = objective("worker import: handle missing supervisor_id");
        assert_eq!(derive_slug(Some(&stated)).unwrap().as_str(), "worker-import");
        assert_eq!(
            derive_slug(Some(&objective("payroll export CSV"))).unwrap(),
            Slug::parse("payroll-export").unwrap()
        );
    }

    #[test]
    fn nothing_stated_still_gives_a_handle() {
        assert_eq!(derive_slug(None).unwrap().as_str(), DEFAULT_SLUG);
        assert_eq!(derive_slug(Some(&objective("!!! ???"))).unwrap().as_str(), DEFAULT_SLUG);
    }

    #[test]
    fn the_second_unit_of_a_name_is_suffixed_and_the_first_is_not() {
        let slug = Slug::parse("worker-import").unwrap();
        assert_eq!(suffixed(&slug, 1).unwrap(), slug);
        assert_eq!(suffixed(&slug, 2).unwrap().as_str(), "worker-import-2");
    }

    #[test]
    fn a_branch_carries_the_prefix_that_makes_it_recognisable() {
        assert_eq!(branch_of("worker-import").unwrap().as_str(), "nodal/worker-import");
    }

    #[test]
    fn a_unit_gets_a_port_for_the_server_and_one_for_each_service_of_its_own() {
        let mut recipe = Recipe::default();
        assert_eq!(port_names(&recipe).len(), 1);
        recipe.services.per_unit = vec![ServiceName::parse("postgrest").unwrap()];
        let names: Vec<String> = port_names(&recipe).iter().map(ToString::to_string).collect();
        assert_eq!(names, ["app", "postgrest"]);
    }
}
