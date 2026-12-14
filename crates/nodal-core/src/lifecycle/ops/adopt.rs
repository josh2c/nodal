//! `nodal adopt`: a checkout that is already there, or a branch that is not.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Transaction;
use serde::{Deserialize, Serialize};

use crate::env::files;
use crate::git::Git;
use crate::lifecycle::hooks::{Context, Phase, Registered, Runner};
use crate::lifecycle::journal::Operation;
use crate::lifecycle::ops::new;
use crate::lifecycle::step::{Commit, Output, Outputs, Plan, Step, nothing};
use crate::lifecycle::{Rebuild, guard, marker, run};
use crate::model::{
    BranchName, EnvId, Environment, Epistemic, EventKind, HostName, Objective, PortBlock, PortName,
    Project, Recipe, Slug, Timestamp, Unit, UnitId, UnitStatus,
};
use crate::output::view::{AdoptedAll, AdoptedRow, Arrival, Created};
use crate::paths;
use crate::services::ports;
use crate::store::{Store, environments, events, units};
use crate::substrate::{self, Reporter, warmth};
use crate::workspace::relocate::{self, InvalidateCache};
use crate::workspace::sharing::Sharing;
use crate::workspace::{Excludes, home, select_backend};
use crate::{Error, Result};

/// What this operation is called in the journal.
pub const KIND: &str = "adopt";

const WARM_BUILD: bool = false;

const OBJECTIVE_WIDTH: usize = 160;

const ELLIPSIS: char = '…';

/// What a person asked `nodal adopt` for.
#[derive(Debug, Clone)]
pub struct Request {
    /// The branch or the directory that was named.
    pub target: String,
    /// A directory in the project. The repository holding it says which project this
    /// is, exactly as it does for a create.
    pub cwd: PathBuf,
    /// Whether the checkout becomes a unit where it stands. A directory can be adopted
    /// no other way, so this is stated rather than inferred: a person who typed a path
    /// is told what the flag means instead of having a checkout adopted under them.
    pub in_place: bool,
    /// What the unit is for, when a person states it. A stated objective is never
    /// replaced by a recovered one.
    pub objective: Option<Objective>,
    /// The handle to use, when a person chose one.
    pub name: Option<Slug>,
    /// Where the session records that may hold the intent are, as
    /// [`crate::doctor::intent::config_directory`] answers. `None` recovers nothing,
    /// which is what a machine with no agent tool on it gives.
    pub sessions: Option<PathBuf>,
    /// Whether the project's own hooks run. `false` is `--no-hooks`. It reaches only
    /// the materialised form; adoption in place runs no hook whatever this says.
    pub hooks: bool,
}

/// Where the home of an adopted unit comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "form")]
pub enum Source {
    /// The checkout was already there and stays exactly where it is.
    InPlace,
    /// The home is a fresh clone of a base, and the branch comes from the project's own
    /// checkout.
    Materialized {
        /// The base that is cloned.
        base_path: PathBuf,
        /// The checkout the branch is fetched from.
        from: PathBuf,
    },
}

/// Everything the plan is built from, and the whole of what the journal keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Params {
    /// The project the unit belongs to.
    pub project: Project,
    /// The project's effective recipe.
    pub recipe: Recipe,
    /// Where Nodal keeps its state on this machine.
    pub state_dir: PathBuf,
    /// The unit row the operation ends by writing.
    pub unit: Unit,
    /// The environment row beside it. `managed` is `false` for a checkout adopted in
    /// place, and that one field is what makes the directory a root.
    pub environment: Environment,
    /// The block this project's ports come from.
    pub block: PortBlock,
    /// The names ports are granted under.
    pub ports: Vec<PortName>,
    /// Where the home comes from.
    pub source: Source,
    /// Whether the objective was recovered rather than stated, which the unit's log
    /// says in words.
    pub recovered: bool,
}

/// Adopt a checkout or a branch, and report the unit it became.
///
/// # Errors
/// [`Error::AdoptProjectRoot`], [`Error::AdoptAlreadyAUnit`], [`Error::AdoptDetached`],
/// [`Error::AdoptNeedsInPlace`] and [`Error::AdoptBranchCheckedOut`] for a target that
/// cannot become a unit, [`Error::UnitBranchHeld`] when another open unit already holds
/// the branch, [`Error::OperationStep`] when a step failed, in which case the steps
/// before it were undone, and whatever Git, the filesystem or the registry reported.
pub fn adopt(
    store: &mut Store,
    request: &Request,
    progress: &Arc<dyn Reporter>,
) -> Result<Created> {
    let Prepared { params, runner } = prepare(store, request, progress)?;
    let environment = params.environment.id;
    let done = run(store, &plan(&params)?)?;
    post_new(store, &params, &runner)?;
    let arrival = match params.source {
        Source::InPlace => Arrival::AdoptedInPlace,
        Source::Materialized { .. } => Arrival::Adopted,
    };
    let created =
        Created::of(&params.unit, &new::read_back(store, environment)?, arrival, Timestamp::now())?;
    let readiness =
        crate::substrate::warmth::of(&params.recipe, &params.environment.home, warmth::Tree::Home);
    let pinned =
        crate::substrate::tools::readings(&params.recipe, &crate::substrate::build::ThisHost);
    Ok(created
        .keeping(done.outputs.read(new::MATERIALIZE)?.unwrap_or_default())
        .ready(readiness)
        .pinning(pinned))
}

/// Adopt every worktree of the project, one at a time, through the ordinary adopt path.
///
/// # Errors
/// [`Error::AdoptAllNeedsInPlace`] when `--in-place` was not given, and whatever Git,
/// the filesystem or the registry reported before any row could be considered.
pub fn adopt_all(
    store: &mut Store,
    request: &Request,
    progress: &Arc<dyn Reporter>,
) -> Result<AdoptedAll> {
    if !request.in_place {
        return Err(Error::AdoptAllNeedsInPlace);
    }
    let git = Git::open(&request.cwd)?;
    git.ensure_no_operation_in_progress()?;
    let root = main_checkout(&git)?;
    let listed = git.worktrees()?;
    let mut rows = Vec::with_capacity(listed.len());
    for (index, registered) in listed.into_iter().enumerate() {
        let main = index == 0 || same_tree(&registered.path, &root);
        rows.push(adopt_one(store, request, progress, registered.path, main));
    }
    Ok(AdoptedAll { now: Timestamp::now(), rows })
}

fn adopt_one(
    store: &mut Store,
    request: &Request,
    progress: &Arc<dyn Reporter>,
    path: PathBuf,
    main: bool,
) -> AdoptedRow {
    if main {
        return AdoptedRow::skipped(path, "the main checkout");
    }
    let per = Request {
        target: path.display().to_string(),
        name: None,
        objective: None,
        ..request.clone()
    };
    match adopt(store, &per, progress) {
        Ok(created) => AdoptedRow::adopted(path, created.unit.slug.to_string()),
        Err(Error::AdoptAlreadyAUnit { .. }) => AdoptedRow::skipped(path, "already a unit"),
        Err(Error::AdoptProjectRoot { .. }) => AdoptedRow::skipped(path, "the main checkout"),
        Err(error) => AdoptedRow::failed(path, error.to_string()),
    }
}

fn same_tree(left: &Path, right: &Path) -> bool {
    paths::resolve(left) == paths::resolve(right)
}

fn post_new(store: &Store, params: &Params, runner: &Runner) -> Result<()> {
    if params.source == Source::InPlace {
        return Ok(());
    }
    let owner = Registered { conn: store.conn() };
    runner.run(Phase::PostNew, &params.environment.home, &context_of(params), &owner)?;
    Ok(())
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

const RUNS: &[Phase] = &[Phase::PostNew];

struct Prepared {
    /// What the plan is built from.
    params: Params,
    /// The hooks of the project, already refused if the one this form runs could not run.
    runner: Runner,
}

fn prepare(store: &mut Store, request: &Request, progress: &Arc<dyn Reporter>) -> Result<Prepared> {
    let (target, root) = resolve(request)?;
    let effective = crate::recipe::load(&root)?;
    let project = new::ensure_project(store, &root, &effective.recipe)?;
    if let Target::Standing { checkout, .. } = &target {
        guard::adoption(store.conn(), checkout, &project.root)?;
    }

    let branch = target.branch().clone();
    new::refuse_held_branch(store.conn(), project.id, &branch)?;
    let objective = objective_of(request, &target);
    let name = new::choose_name(
        store.conn(),
        project.id,
        request.name.as_ref(),
        handle_source(&branch, objective.as_ref().map(|(text, _)| text)).as_ref(),
    )?;

    let state_dir = home::directory()?;
    let block = ports::ensure_block(store, project.id)?;
    let unit = adopted_unit(project.id, &name.slug, &branch, objective.as_ref());
    let mut environment = match &target {
        Target::Standing { checkout, .. } => {
            standing_environment(unit.id, checkout, unit.created_at)
        }
        Target::Branch { .. } => {
            let fresh = new::new_environment(unit.id, &project.name, &state_dir, unit.created_at);
            guard::placement(store.conn(), &fresh.home, &root)?;
            fresh
        }
    };

    let runner = new::hooks_of(&project, &effective.recipe, &state_dir, request.hooks)?;
    let source = match &target {
        Target::Standing { .. } => Source::InPlace,
        Target::Branch { .. } => {
            runner.refuse_unrunnable(RUNS, &branch, &project.root, &environment.home)?;
            let wanted = substrate::Request {
                project: project.clone(),
                source: root.clone(),
                recipe: effective.recipe.clone(),
                state_dir: state_dir.clone(),
                warm: WARM_BUILD,
            };
            let base = substrate::ensure(store, &wanted, progress)?;
            environment.base_id = Some(base.base.id);
            environment.ws_fp_materialized = Some(base.fingerprint);
            Source::Materialized { base_path: base.base.path, from: root }
        }
    };

    Ok(Prepared {
        params: Params {
            ports: new::port_names(&effective.recipe),
            recipe: effective.recipe,
            project,
            state_dir,
            unit,
            environment,
            block,
            source,
            recovered: objective.is_some_and(|(_, epistemic)| epistemic == Epistemic::Observed),
        },
        runner,
    })
}

/// The plan: what the home needs, and then one registry write.
///
/// # Errors
/// [`Error::Render`] when the parameters cannot be written to the journal.
pub fn plan(params: &Params) -> Result<Plan> {
    let home = params.environment.home.clone();
    let value = serde_json::to_value(params)
        .map_err(|source| Error::Render { kind: "operation parameters", source })?;
    let plan = Plan::new(KIND, params.unit.slug.to_string(), value, commit_of(params));
    let plan = match &params.source {
        Source::InPlace => plan.recording(params.unit.id, home.clone()),
        Source::Materialized { base_path, from } => plan
            .then(new::Materialize {
                base: base_path.clone(),
                home: home.clone(),
                excludes: Excludes::with_recipe(&params.recipe.base.exclude),
                backend: select_backend(&Sharing::ensure(&params.state_dir)),
            })
            .then(new::Relocate {
                home: home.clone(),
                base: base_path.clone(),
                relocator: InvalidateCache::with_recipe(&params.recipe.base.invalidate),
            })
            .then(new::Scrub { home: home.clone() })
            .then(FetchBranch {
                home: home.clone(),
                from: from.clone(),
                branch: params.unit.branch.clone(),
            })
            .then(new::TakeBranch {
                home: home.clone(),
                branch: params.unit.branch.clone(),
                start: None,
            }),
    };
    Ok(plan
        .then(files::Hide { home: home.clone() })
        .then(marker::WriteMarker { home, unit: params.unit.id })
        .then(new::Activate {
            project: params.project.clone(),
            unit: params.unit.clone(),
            environment: params.environment.clone(),
            recipe: params.recipe.clone(),
            block: params.block,
            state_dir: params.state_dir.clone(),
        }))
}

fn commit_of(params: &Params) -> Commit {
    let (unit, environment) = (params.unit.clone(), params.environment.clone());
    let (block, names) = (params.block, params.ports.clone());
    let (source, recovered) = (params.source.clone(), params.recovered);
    let idle_hours = params.recipe.lock_idle_hours();
    Box::new(move |tx: &Transaction<'_>, outputs: &Outputs| -> Result<Output> {
        units::insert(tx, &unit)?;
        environments::insert(tx, &environment)?;
        let granted = ports::allocate(tx, block, environment.id, &names)?;
        environments::set_ports(tx, environment.id, &granted)?;
        note(tx, (&unit, environment.id), &origin_of(&source, &environment))?;
        if recovered {
            note(tx, (&unit, environment.id), RECOVERED)?;
        }
        let relocation: Option<relocate::Report> = outputs.read(new::RELOCATE)?;
        new::record_relocation(tx, unit.id, environment.id, relocation.as_ref())?;
        crate::runtime::lock::open(tx, unit.id, idle_hours, Timestamp::now())?;
        Ok(nothing())
    })
}

const RECOVERED: &str = "objective recovered from the opening prompt of the session that ran in this \
     directory; it was read, not stated";

fn origin_of(source: &Source, environment: &Environment) -> String {
    match source {
        Source::InPlace => format!(
            "adopted the checkout at {home} where it stands; nothing was copied, and a \
             reclaim unregisters it rather than moving it",
            home = environment.home.display()
        ),
        Source::Materialized { base_path, from } => format!(
            "materialised a home at {home} from the base at {base}, and fetched the \
             branch from {from}",
            home = environment.home.display(),
            base = base_path.display(),
            from = from.display()
        ),
    }
}

fn note(tx: &Transaction<'_>, subject: (&Unit, EnvId), body: &str) -> Result<()> {
    let (unit, environment) = subject;
    events::note(
        tx,
        (unit.id, Some(environment)),
        EventKind::Note,
        body.to_owned(),
        &[("operation", String::from(KIND))],
    )
}

/// Finding an interrupted adoption again, from what the journal kept.
pub struct Adopt;

impl Rebuild for Adopt {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn rebuild(&self, record: &Operation) -> Result<Plan> {
        let params: Params = serde_json::from_value(record.params.clone()).map_err(|_| {
            Error::InvalidValue { kind: "adoption parameters", value: record.id.to_string() }
        })?;
        plan(&params)
    }
}

struct FetchBranch {
    /// The home the objects go into.
    home: PathBuf,
    /// The checkout they come from.
    from: PathBuf,
    /// The branch being adopted.
    branch: BranchName,
}

impl Step for FetchBranch {
    fn key(&self) -> String {
        String::from("git.fetch-branch")
    }

    fn apply(&self) -> Result<Output> {
        let name = self.branch.as_str();
        Git::open(&self.home)?.fetch_branch(&self.from, name, &format!("refs/heads/{name}"))?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

enum Target {
    /// A checkout that is already on disk, with the branch it has checked out.
    Standing {
        /// Where it is.
        checkout: PathBuf,
        /// What it has checked out.
        branch: BranchName,
    },
    /// A branch nothing on this machine has checked out.
    Branch {
        /// The branch.
        branch: BranchName,
    },
}

impl Target {
    const fn branch(&self) -> &BranchName {
        match self {
            Self::Standing { branch, .. } | Self::Branch { branch } => branch,
        }
    }

    fn checkout(&self) -> &Path {
        match self {
            Self::Standing { checkout, .. } => checkout,
            Self::Branch { .. } => Path::new("."),
        }
    }
}

fn resolve(request: &Request) -> Result<(Target, PathBuf)> {
    let path = Path::new(&request.target);
    if path.is_dir() {
        if !request.in_place {
            return Err(Error::AdoptNeedsInPlace { checkout: path.to_path_buf() });
        }
        let target = standing(path)?;
        let git = Git::open(target.checkout())?;
        git.ensure_no_operation_in_progress()?;
        return Ok((target, project_of(&git, &request.cwd)?));
    }
    let git = Git::open(&request.cwd)?;
    git.ensure_no_operation_in_progress()?;
    let root = main_checkout(&git)?;
    let branch = BranchName::parse(&request.target)?;
    if let Some(held) = holder_of(&git, &branch)? {
        if !request.in_place {
            return Err(Error::AdoptBranchCheckedOut { branch, checkout: held });
        }
        return Ok((standing(&held)?, root));
    }
    if !Git::open(&root)?.branch_exists(branch.as_str())? {
        return Err(Error::GitUnknownBranch { repo: root, branch: branch.to_string() });
    }
    Ok((Target::Branch { branch }, root))
}

fn standing(checkout: &Path) -> Result<Target> {
    let git = Git::open(checkout)?;
    let checkout = git.top_level()?;
    let Some(branch) = git.current_branch()? else {
        return Err(Error::AdoptDetached { checkout });
    };
    Ok(Target::Standing { checkout, branch: BranchName::parse(branch)? })
}

fn holder_of(git: &Git, branch: &BranchName) -> Result<Option<PathBuf>> {
    Ok(git
        .worktrees()?
        .into_iter()
        .find(|registered| registered.branch.as_deref() == Some(branch.as_str()))
        .map(|registered| registered.path))
}

fn project_of(git: &Git, cwd: &Path) -> Result<PathBuf> {
    if git.layout()?.is_linked() {
        return main_checkout(git);
    }
    match Git::open(cwd) {
        Ok(here) => main_checkout(&here),
        Err(_) => git.top_level(),
    }
}

fn main_checkout(git: &Git) -> Result<PathBuf> {
    if !git.layout()?.is_linked() {
        return git.top_level();
    }
    match git.worktrees()?.first() {
        Some(main) => Ok(main.path.clone()),
        None => git.top_level(),
    }
}

fn objective_of(request: &Request, target: &Target) -> Option<(Objective, Epistemic)> {
    if let Some(stated) = &request.objective {
        return Some((stated.clone(), Epistemic::Stated));
    }
    let (Target::Standing { checkout, .. }, Some(sessions)) = (target, &request.sessions) else {
        return None;
    };
    let prompt = crate::doctor::intent::recover(sessions, checkout)?;
    Some((one_line(&prompt).ok()?, Epistemic::Observed))
}

fn one_line(prompt: &str) -> Result<Objective> {
    let first = prompt.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    let mut text: String = first.chars().take(OBJECTIVE_WIDTH).collect();
    if first.chars().count() > OBJECTIVE_WIDTH {
        text.push(ELLIPSIS);
    }
    Objective::parse(text)
}

fn handle_source(branch: &BranchName, objective: Option<&Objective>) -> Option<Objective> {
    let last = branch.as_str().rsplit('/').next().unwrap_or_default();
    if last.chars().any(|character| character.is_ascii_alphanumeric())
        && let Ok(from_branch) = Objective::parse(last.replace(['_', '.'], " "))
    {
        return Some(from_branch);
    }
    objective.cloned()
}

fn adopted_unit(
    project: crate::model::ProjectId,
    slug: &Slug,
    branch: &BranchName,
    objective: Option<&(Objective, Epistemic)>,
) -> Unit {
    let now = Timestamp::now();
    Unit {
        id: UnitId::from_ulid(ulid::Ulid::new()),
        project_id: project,
        slug: slug.clone(),
        objective: objective.map(|(text, _)| text.clone()),
        objective_epistemic: objective.map(|(_, epistemic)| *epistemic),
        branch: branch.clone(),
        parent_branch: None,
        base_commit: None,
        status: UnitStatus::Open,
        created_at: now,
        updated_at: now,
    }
}

fn standing_environment(unit: UnitId, checkout: &Path, at: Timestamp) -> Environment {
    Environment {
        id: EnvId::from_ulid(ulid::Ulid::new()),
        unit_id: unit,
        attempt: 1,
        home: paths::resolve(checkout),
        managed: false,
        base_id: None,
        ws_fp_materialized: None,
        schema_fp_materialized: None,
        host: HostName::current(),
        db_name: None,
        ports: crate::model::Ports::default(),
        fixed_port: None,
        state: crate::model::EnvState::Stopped,
        created_at: at,
        last_active: at,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{OBJECTIVE_WIDTH, handle_source, one_line};
    use crate::model::{BranchName, Objective};

    fn branch(name: &str) -> BranchName {
        BranchName::parse(name).unwrap()
    }

    #[test]
    fn a_prompt_becomes_the_first_line_of_it() {
        let prompt = "\n  Fix the token refresh  \n\nand then look at the session store\n";
        assert_eq!(one_line(prompt).unwrap().as_str(), "Fix the token refresh");
    }

    #[test]
    fn a_prompt_longer_than_a_line_is_cut_and_says_so() {
        let prompt = "a".repeat(OBJECTIVE_WIDTH + 20);
        let objective = one_line(&prompt).unwrap();
        assert_eq!(objective.as_str().chars().count(), OBJECTIVE_WIDTH + 1);
        assert!(objective.as_str().ends_with('…'), "{objective}");
    }

    #[test]
    fn a_prompt_with_nothing_in_it_is_not_an_objective() {
        assert!(one_line("   \n\n").is_err());
    }

    #[test]
    fn a_handle_comes_from_the_last_segment_of_the_branch() {
        let from = |name: &str| handle_source(&branch(name), None).unwrap().to_string();
        assert_eq!(from("feature/token-refresh"), "token-refresh");
        assert_eq!(from("audit_F12"), "audit F12");
        assert_eq!(from("nodal/worker-import"), "worker-import");
    }

    #[test]
    fn a_branch_with_no_name_in_it_falls_back_to_the_objective() {
        let objective = Objective::parse("worker import").unwrap();
        let source = handle_source(&branch("wip/-"), Some(&objective)).unwrap();
        assert_eq!(source.as_str(), "worker import");
    }
}
