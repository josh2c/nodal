//! `nodal merge`: one command from a dirty unit to a merged target and no unit left.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};

use crate::git::{Git, Oid, merge as plumbing, refs};
use crate::lifecycle::hooks::{
    self, Approvals, Context, Ownership, Phase, Ran, Registered, Runner,
};
use crate::lifecycle::journal::Operation;
use crate::lifecycle::step::{Commit, Output, Outputs, Plan, Step, nothing};
use crate::lifecycle::{Rebuild, marker, run};
use crate::model::{
    BranchName, EnvState, Environment, EventKind, Project, Timestamp, Unit, UnitStatus,
};
use crate::output::view::{Merged, StageLine};
use crate::store::{Store, environments, events, units};
use crate::workspace::home;
use crate::{Error, Result};

/// What this operation is called in the journal.
pub const KIND: &str = "merge";

const FORWARD: &str = "target.forward";

const FALLBACK_BRANCHES: [&str; 2] = ["main", "master"];

const ORIGIN_HEAD: &str = "refs/remotes/origin/HEAD";

/// One stage of the pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Commit what the home holds, before anything else reads the branch.
    Commit,
    /// Fold the branch into one commit.
    Squash,
    /// Rebase the branch onto the target.
    Rebase,
    /// Reclaim the unit once the target carries its work.
    Remove,
}

/// Every stage, in the order they run. The `--no-` flags are a table over this
/// (`docs/code-structure.md`, data over code), so a stage is added by adding a line.
pub const STAGES: &[Stage] = &[Stage::Commit, Stage::Squash, Stage::Rebase, Stage::Remove];

impl Stage {
    /// The word this stage is called by, in the flag and in the report.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
            Self::Remove => "remove",
        }
    }
}

/// Which stages of the pipeline run. Each `--no-` flag drops exactly one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Stages(BTreeSet<Stage>);

impl Stages {
    /// Every stage: what a merge with no flags does.
    #[must_use]
    pub fn all() -> Self {
        Self(STAGES.iter().copied().collect())
    }

    /// The same, without one stage.
    #[must_use]
    pub fn without(mut self, stage: Stage) -> Self {
        self.0.remove(&stage);
        self
    }

    /// Whether this stage runs.
    #[must_use]
    pub fn runs(&self, stage: Stage) -> bool {
        self.0.contains(&stage)
    }
}

/// What a person asked `nodal merge` for.
#[derive(Debug, Clone)]
pub struct Request {
    /// The unit's handle, or nothing to mean the unit the working directory is in.
    pub target: Option<String>,
    /// The commit message. `None` takes the unit's objective, and then its handle.
    pub message: Option<String>,
    /// Which stages run.
    pub stages: Stages,
    /// Whether the project's own hooks run. `false` is `--no-hooks`.
    pub hooks: bool,
    /// Where the command was run, which decides the unit when no target was given.
    pub cwd: PathBuf,
}

/// The branch the work is merged into, and where it stood when the plan was made.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    /// Its name in the project's own checkout.
    pub branch: String,
    /// The commit it pointed at when the plan was made.
    pub oid: Oid,
}

/// Everything the plan is built from, and the whole of what the journal keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Params {
    /// The project the unit belongs to.
    pub project: Project,
    /// The unit being merged.
    pub unit: Unit,
    /// Its materialisation, which is the home the branch lives in.
    pub environment: Environment,
    /// The branch the work is merged into.
    pub target: Target,
    /// The commit the unit's branch pointed at before the merge touched it.
    pub head: Oid,
    /// The message the commit and the squash carry.
    pub message: String,
    /// Which stages this run does.
    pub stages: Stages,
    /// Whether this run is continuing a rebase an earlier one stopped in.
    pub resuming: bool,
}

impl Params {
    fn home(&self) -> &Path {
        &self.environment.home
    }

    fn premerge(&self) -> String {
        refs::premerge(&self.unit.id.to_string())
    }

    fn fetched(&self) -> String {
        refs::target(&self.unit.id.to_string())
    }
}

/// The plan, as a person reads it before they agree to it.
///
/// # Errors
/// Whatever [`prepare`] reported.
pub fn preview(store: &mut Store, request: &Request) -> Result<Merged> {
    let prepared = prepare(store, request)?;
    let params = &prepared.params;
    let kept = Git::at(params.home()).read_ref(&params.premerge())?.map(|_| params.premerge());
    Ok(Merged::planned((&params.unit, &params.target.branch), intent(params)?, kept))
}

/// Run the whole pipeline: commit, squash, rebase, fast-forward, reclaim.
///
/// # Errors
/// [`Error::MergeNoTarget`] when no branch of the project answers as the one the unit
/// merges into, [`Error::MergeTargetMoved`] when the target has moved under the rebase,
/// [`Error::MergeNotOnBranch`] when the home is not on the unit's branch,
/// [`Error::HookNotApproved`] when a declared hook is not the approved one, and whatever
/// Git, the filesystem or the registry reported.
pub fn merge(store: &mut Store, request: &Request) -> Result<Merged> {
    let prepared = prepare(store, request)?;
    let params = &prepared.params;
    let mut ran = Vec::new();
    ran.extend(prepared.hook(
        Phase::PreMerge,
        params.home().to_path_buf(),
        &Registered { conn: store.conn() },
    )?);
    let finished = run(store, &plan(params)?)?;
    let done = report(params, ran, Sent::of(&finished.outputs)?.forwarded)?;
    if done.conflict.is_some() {
        return Ok(done);
    }
    let mut done = done;
    done.hooks.extend(prepared.hook(
        Phase::PostMerge,
        params.home().to_path_buf(),
        &Registered { conn: store.conn() },
    )?);
    remove(store, request, params, &mut done);
    Ok(done)
}

/// Stop a rebase a merge left, and put the branch back where the merge found it.
///
/// # Errors
/// [`Error::MergeNotStopped`] when the unit is not in the middle of a merge, and
/// whatever Git or the registry reported.
pub fn abort(store: &mut Store, request: &Request) -> Result<Merged> {
    let unit =
        crate::runtime::entry::unit_named(store.conn(), request.target.as_deref(), &request.cwd)?;
    let environment = live(store.conn(), &unit)?;
    let git = Git::open(&environment.home)?;
    if !git.is_rebasing()? {
        return Err(Error::MergeNotStopped { slug: unit.slug.clone() });
    }
    git.abort_rebase()?;
    let premerge = refs::premerge(&unit.id.to_string());
    let mut stages: Vec<StageLine> =
        vec![StageLine::new("rebase", "stopped, and the branch is off it")];
    if let Some(oid) = git.read_ref(&premerge)? {
        plumbing::restore(&environment.home, unit.branch.as_str(), &oid)?;
        stages
            .push(StageLine::new("restore", format!("{} is back at {}", unit.branch, short(&oid))));
        git.delete_ref(&premerge)?;
    }
    git.delete_ref(&refs::target(&unit.id.to_string()))?;
    Ok(Merged::aborted(&unit, stages))
}

/// The plan: fetch the target, commit, record, squash, rebase, fast-forward.
///
/// # Errors
/// [`Error::Render`] when the parameters cannot be written to the journal.
pub fn plan(params: &Params) -> Result<Plan> {
    let value = serde_json::to_value(params)
        .map_err(|source| Error::Render { kind: "operation parameters", source })?;
    let mut plan = Plan::new(KIND, params.unit.slug.to_string(), value, commit_of(params))
        .recording(params.unit.id, params.home().to_path_buf());
    plan = plan.then(FetchTarget {
        home: params.home().to_path_buf(),
        source: params.project.root.clone(),
        target: params.target.clone(),
        into: params.fetched(),
    });
    if !params.resuming {
        plan = rewriting(plan, params);
    }
    if params.stages.runs(Stage::Rebase) {
        plan = plan
            .then(Rebase { home: params.home().to_path_buf(), onto: params.target.oid.clone() });
    }
    Ok(plan.then(Forward {
        home: params.home().to_path_buf(),
        source: params.project.root.clone(),
        branch: params.unit.branch.clone(),
        target: params.target.clone(),
    }))
}

fn rewriting(plan: Plan, params: &Params) -> Plan {
    let mut plan = plan;
    if params.stages.runs(Stage::Commit) {
        plan = plan.then(CommitWork {
            home: params.home().to_path_buf(),
            message: params.message.clone(),
            head: params.head.clone(),
        });
    }
    if params.stages.runs(Stage::Squash) {
        plan = plan
            .then(RecordPremerge {
                home: params.home().to_path_buf(),
                reference: params.premerge(),
            })
            .then(Squash {
                home: params.home().to_path_buf(),
                onto: params.target.oid.clone(),
                message: params.message.clone(),
                premerge: params.premerge(),
            });
    }
    plan
}

fn commit_of(params: &Params) -> Commit {
    let (unit, target) = (params.unit.clone(), params.target.branch.clone());
    Box::new(move |tx: &Transaction<'_>, outputs: &Outputs| -> Result<Output> {
        let body = if Sent::of(outputs)?.stopped {
            format!("merge into {target} stopped for a conflict")
        } else {
            units::update_status(tx, unit.id, UnitStatus::Merged, Timestamp::now())?;
            format!("merged into {target}")
        };
        record(tx, &unit, &target, body)?;
        Ok(nothing())
    })
}

fn record(tx: &Transaction<'_>, unit: &Unit, target: &str, body: String) -> Result<()> {
    events::note(
        tx,
        (unit.id, None),
        EventKind::Sync,
        body,
        &[("target", target.to_owned()), ("branch", unit.branch.to_string())],
    )
}

/// Finding an interrupted merge again, from what the journal kept.
pub struct Merge;

impl Rebuild for Merge {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn rebuild(&self, record: &Operation) -> Result<Plan> {
        let params: Params = serde_json::from_value(record.params.clone()).map_err(|_| {
            Error::InvalidValue { kind: "merge parameters", value: record.id.to_string() }
        })?;
        plan(&params)
    }
}

struct FetchTarget {
    /// The home the objects go into.
    home: PathBuf,
    /// The checkout they come from.
    source: PathBuf,
    /// The branch, and where it stood when the plan was made.
    target: Target,
    /// The ref inside the home the fetch lands on.
    into: String,
}

impl Step for FetchTarget {
    fn key(&self) -> String {
        String::from("target.fetch")
    }

    fn apply(&self) -> Result<Output> {
        let found =
            plumbing::fetch_branch(&self.home, &self.source, &self.target.branch, &self.into)?;
        if found == self.target.oid {
            return Ok(nothing());
        }
        Err(Error::MergeTargetMoved {
            branch: self.target.branch.clone(),
            found: found.as_str().to_owned(),
        })
    }

    fn undo(&self) -> Result<()> {
        Git::at(&self.home).delete_ref(&self.into)
    }
}

struct CommitWork {
    /// The home.
    home: PathBuf,
    /// The message the commit carries.
    message: String,
    /// The commit the branch was at before, which is what the undo goes back to.
    head: Oid,
}

impl Step for CommitWork {
    fn key(&self) -> String {
        String::from("work.commit")
    }

    fn apply(&self) -> Result<Output> {
        plumbing::commit_all(&self.home, &self.message)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        plumbing::uncommit(&self.home, &self.head)
    }
}

struct RecordPremerge {
    /// The home.
    home: PathBuf,
    /// The ref.
    reference: String,
}

impl Step for RecordPremerge {
    fn key(&self) -> String {
        String::from("premerge.record")
    }

    fn apply(&self) -> Result<Output> {
        let git = Git::at(&self.home);
        if git.read_ref(&self.reference)?.is_some() {
            return Ok(nothing());
        }
        let head = git.rev_parse("HEAD")?;
        git.write_ref(&self.reference, &head, "nodal: before the merge squashed it")?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Git::at(&self.home).delete_ref(&self.reference)
    }
}

struct Squash {
    /// The home.
    home: PathBuf,
    /// The target, whose merge base with the branch the commit is parented on.
    onto: Oid,
    /// The message the commit carries.
    message: String,
    /// The ref the branch tip was recorded on, which the undo reads.
    premerge: String,
}

impl Step for Squash {
    fn key(&self) -> String {
        String::from("branch.squash")
    }

    fn apply(&self) -> Result<Output> {
        plumbing::squash(&self.home, &self.onto, &self.message)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        restore_head(&self.home, &self.premerge)
    }
}

struct Rebase {
    /// The home.
    home: PathBuf,
    /// The commit to rebase onto.
    onto: Oid,
}

impl Step for Rebase {
    fn key(&self) -> String {
        String::from("branch.rebase")
    }

    fn apply(&self) -> Result<Output> {
        plumbing::rebase(&self.home, &Git::at(&self.home).git_dir()?, &self.onto)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        let git = Git::at(&self.home);
        git.abort_rebase()?;
        restore_head(&self.home, &refs::premerge(&marker_of(&self.home)?))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Sent {
    /// Whether the home is in the middle of a rebase, which is what says the merge
    /// stopped for a conflict rather than finishing.
    stopped: bool,
    /// Whether the target branch moved.
    forwarded: bool,
}

impl Sent {
    fn value(self) -> Result<Output> {
        serde_json::to_value(self).map_err(|source| Error::Render { kind: "merge result", source })
    }

    fn of(outputs: &Outputs) -> Result<Self> {
        Ok(outputs.read(FORWARD)?.unwrap_or(Self { stopped: true, forwarded: false }))
    }
}

struct Forward {
    /// The home the tip is read from.
    home: PathBuf,
    /// The checkout whose branch moves.
    source: PathBuf,
    /// The unit's branch, which is what the target moves to.
    branch: BranchName,
    /// The target, and where it stood when the plan was made.
    target: Target,
}

impl Step for Forward {
    fn key(&self) -> String {
        String::from(FORWARD)
    }

    fn apply(&self) -> Result<Output> {
        let git = Git::at(&self.home);
        if git.is_rebasing()? {
            return Sent { stopped: true, forwarded: false }.value();
        }
        let tip = git.rev_parse(self.branch.as_str())?;
        plumbing::fetch_objects(&self.source, &self.home, self.branch.as_str())?;
        let moved = plumbing::fast_forward(&self.source, &self.target.branch, &tip)?;
        Sent { stopped: false, forwarded: moved }.value()
    }

    fn undo(&self) -> Result<()> {
        plumbing::restore(&self.source, &self.target.branch, &self.target.oid)
    }
}

fn restore_head(home: &Path, reference: &str) -> Result<()> {
    let git = Git::at(home);
    let Some(oid) = git.read_ref(reference)? else { return Ok(()) };
    plumbing::restore(home, &current_branch(&git)?, &oid)
}

fn current_branch(git: &Git) -> Result<String> {
    git.current_branch()?.ok_or_else(|| Error::GitUnknownBranch {
        repo: git.root().to_path_buf(),
        branch: String::from("HEAD"),
    })
}

fn marker_of(home: &Path) -> Result<String> {
    Ok(marker::read(home)?
        .ok_or_else(|| Error::HomeUnmarked { home: home.to_path_buf() })?
        .to_string())
}

struct Prepared {
    /// The plan's input.
    params: Params,
    /// The project's hooks and the approvals for them.
    runner: Runner,
}

impl Prepared {
    fn hook(&self, phase: Phase, root: PathBuf, owner: &dyn Ownership) -> Result<Option<Ran>> {
        let source = &self.params.project.root;
        let directory =
            if matches!(phase, Phase::PreMerge) { root.clone() } else { source.clone() };
        let context = Context {
            source: source.clone(),
            root,
            unit: self.params.unit.id,
            slug: self.params.unit.slug.clone(),
            branch: self.params.unit.branch.clone(),
            parent: self.params.environment.base_id.map(|base| base.to_string()),
            environment: self.params.environment.id,
        };
        self.runner.run(phase, &directory, &context, owner)
    }
}

fn prepare(store: &mut Store, request: &Request) -> Result<Prepared> {
    let unit =
        crate::runtime::entry::unit_named(store.conn(), request.target.as_deref(), &request.cwd)?;
    let environment = live(store.conn(), &unit)?;
    let project = project_of(store.conn(), &unit)?;
    let git = home_of(&environment, &unit)?;
    let resuming = git.is_rebasing()?;
    let head = git.rev_parse(unit.branch.as_str())?;
    let target = resolve(&project, &unit)?;
    let recipe = crate::recipe::load(&project.root).map(|loaded| loaded.recipe).unwrap_or_default();
    let state_dir = home::directory()?;
    let runner = Runner {
        project: project.root.clone(),
        hooks: recipe.hooks.clone(),
        approvals: Approvals::open(hooks::path_in(&state_dir))?,
        enabled: request.hooks,
    };
    let message = message_of(request, &unit);
    let params = Params {
        project,
        unit,
        environment,
        target,
        head,
        message,
        stages: request.stages.clone(),
        resuming,
    };
    Ok(Prepared { params, runner })
}

fn home_of(environment: &Environment, unit: &Unit) -> Result<Git> {
    let home = &environment.home;
    if !home.is_dir() {
        return Err(Error::NotAHome { path: home.clone() });
    }
    marker::verify(home, unit.id)?;
    let git = Git::open(home)?;
    let report = git.preflight()?;
    let others: Vec<crate::git::preflight::State> = report
        .states
        .iter()
        .copied()
        .filter(|state| *state != crate::git::preflight::State::Rebase)
        .collect();
    if !others.is_empty() {
        return Err(Error::GitInProgress { repo: home.clone(), states: others });
    }
    let on = if report.states.contains(&crate::git::preflight::State::Rebase) {
        git.rebasing_branch()?
    } else {
        git.current_branch()?
    };
    if on.as_deref() != Some(unit.branch.as_str()) {
        return Err(Error::MergeNotOnBranch { home: home.clone(), branch: unit.branch.clone() });
    }
    Ok(git)
}

fn resolve(project: &Project, unit: &Unit) -> Result<Target> {
    let git = Git::open(&project.root)?;
    let mut tried = Vec::new();
    for candidate in candidates(&git, unit)? {
        if tried.contains(&candidate) {
            continue;
        }
        if let Some(oid) = git.read_ref(&format!("refs/heads/{candidate}"))? {
            return Ok(Target { branch: candidate, oid });
        }
        tried.push(candidate);
    }
    Err(Error::MergeNoTarget { project: project.root.clone(), slug: unit.slug.clone(), tried })
}

fn candidates(git: &Git, unit: &Unit) -> Result<Vec<String>> {
    let mut names: Vec<String> = unit.parent_branch.iter().map(ToString::to_string).collect();
    if let Some(reference) = git.symbolic_ref(ORIGIN_HEAD)? {
        names.extend(short_branch(&reference).map(ToOwned::to_owned));
    }
    names.extend(FALLBACK_BRANCHES.iter().map(|name| (*name).to_owned()));
    Ok(names)
}

fn short_branch(reference: &str) -> Option<&str> {
    reference.strip_prefix("refs/remotes/origin/")
}

fn message_of(request: &Request, unit: &Unit) -> String {
    request.message.clone().unwrap_or_else(|| {
        unit.objective.as_ref().map_or_else(|| unit.slug.to_string(), ToString::to_string)
    })
}

fn live(conn: &Connection, unit: &Unit) -> Result<Environment> {
    let environment = environments::latest_for_unit(conn, unit.id)?
        .ok_or_else(|| Error::UnitNotMaterialized { slug: unit.slug.to_string() })?;
    if environment.state == EnvState::Absent {
        return Err(Error::AlreadyReclaimed { slug: unit.slug.clone() });
    }
    Ok(environment)
}

fn project_of(conn: &Connection, unit: &Unit) -> Result<Project> {
    crate::store::projects::get(conn, unit.project_id)?
        .ok_or_else(|| Error::StoreMissingRow { table: "project", id: unit.project_id.to_string() })
}

fn intent(params: &Params) -> Result<Vec<StageLine>> {
    let git = Git::at(params.home());
    let mut stages = Vec::new();
    if params.resuming {
        stages.push(StageLine::new("rebase", "continue the rebase this unit is stopped in"));
    } else if params.stages.runs(Stage::Commit) {
        stages.push(StageLine::new("commit", dirty(&git)?));
    }
    if params.stages.runs(Stage::Squash) && !params.resuming {
        stages.push(StageLine::new(
            "squash",
            format!("into one commit on {}: {}", params.target.branch, params.message),
        ));
    }
    if params.stages.runs(Stage::Rebase) && !params.resuming {
        stages.push(StageLine::new("rebase", format!("onto {}", params.target.branch)));
    }
    stages.push(StageLine::new(
        "forward",
        format!("{} in {}", params.target.branch, params.project.root.display()),
    ));
    stages.push(StageLine::new(
        "remove",
        if params.stages.runs(Stage::Remove) {
            "reclaim the unit to the trash"
        } else {
            "not asked for"
        },
    ));
    Ok(stages)
}

fn dirty(git: &Git) -> Result<String> {
    let status = git.status()?;
    let count = status.entries.len();
    Ok(if count == 0 {
        String::from("nothing to commit")
    } else {
        format!("{count} changed path(s)")
    })
}

fn report(params: &Params, hooks: Vec<Ran>, forwarded: bool) -> Result<Merged> {
    let git = Git::at(params.home());
    let stopped = git.is_rebasing()?;
    let tip = if stopped { None } else { git.rev_parse_opt(params.unit.branch.as_str())? };
    let mut stages = Vec::new();
    if let Some(tip) = &tip {
        let folded = git.count(&format!("{}..{}", params.target.oid.as_str(), tip.as_str()))?;
        stages.push(StageLine::new("branch", format!("{} commit(s) at {}", folded, short(tip))));
    }
    stages.push(StageLine::new(
        "forward",
        if forwarded {
            format!("{} moved", params.target.branch)
        } else {
            format!("{} was already there", params.target.branch)
        },
    ));
    Ok(Merged {
        now: Timestamp::now(),
        slug: params.unit.slug.to_string(),
        branch: params.unit.branch.to_string(),
        target: Some(params.target.branch.clone()),
        premerge: Git::at(params.home()).read_ref(&params.premerge())?.map(|_| params.premerge()),
        stages,
        conflict: if stopped { Some(conflict(params)?) } else { None },
        hooks,
        reclaimed: None,
        refused: None,
        planned: false,
    })
}

fn conflict(params: &Params) -> Result<crate::output::view::Conflict> {
    Ok(crate::output::view::Conflict {
        paths: plumbing::conflicts(params.home())?,
        home: params.home().to_path_buf(),
        resume: format!("nodal merge {}", params.unit.slug),
        abort: format!("nodal merge {} --abort", params.unit.slug),
    })
}

fn remove(store: &mut Store, request: &Request, params: &Params, done: &mut Merged) {
    if !params.stages.runs(Stage::Remove) {
        done.stages.push(StageLine::new("remove", "not asked for"));
        return;
    }
    let asked = super::reclaim::Request {
        target: Some(params.unit.slug.to_string()),
        force: false,
        hooks: request.hooks,
        prune: false,
        take: false,
        cwd: request.cwd.clone(),
    };
    match super::reclaim::reclaim(store, &asked) {
        Ok(report) => {
            done.stages.push(StageLine::new("remove", "the home is in the trash"));
            done.reclaimed = Some(Box::new(report));
        }
        Err(why) => {
            done.stages.push(StageLine::new("remove", "refused"));
            done.refused = Some(why.to_string());
        }
    }
}

fn short(oid: &Oid) -> String {
    oid.as_str().chars().take(8).collect()
}
