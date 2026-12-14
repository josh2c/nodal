//! `nodal reclaim`: end a unit, and be able to say what is left.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};

use crate::context::survey::Bases;
use crate::git::{Git, refs};
use crate::lifecycle::assess::{self, Assessment, Own, Runtime, Unmovable, attributed};
use crate::lifecycle::hooks::{
    self, Approvals, Context, Ownership, Phase, Ran, Registered, Runner,
};
use crate::lifecycle::journal::Operation;
use crate::lifecycle::step::{Commit, Output, Outputs, Plan, Step, nothing};
use crate::lifecycle::uniqueness::Finding;
use crate::lifecycle::witness::Checkout;
use crate::lifecycle::{Done, Rebuild, marker, run};
use crate::model::reading::{Reading, Unchecked};
use crate::model::{
    EnvId, EnvState, Environment, EventKind, Holding, Project, Recipe, Rested, Timestamp, Trashed,
    Unit, UnitId, UnitStatus, expiry,
};
use crate::output::view::{Leftover, Preflight, Preflights, Pruned, Reclaimed};
use crate::runtime::attribute::{Note, Source};
use crate::runtime::stop::{self, Signals as _, Stopped, Target};
use crate::services::docker;
use crate::services::ports::{self, Released};
use crate::store::{Store, environments, events, sessions, trash, units};
use crate::workspace::{home, prune};
use crate::{Error, Result};

/// What this operation is called in the journal.
pub const KIND: &str = "reclaim";

const TEARDOWN: &str = "runtime.stop";

const PRUNE: &str = "home.prune";

const MOVE: &str = "home.trash";

const SNAPSHOT_MESSAGE: &str = "nodal: work in progress at reclaim";

/// What a person asked `nodal reclaim` for.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a flag is a bool, and this is the list of the command's flags"
)]
pub struct Request {
    /// The unit's handle, or nothing to mean the unit the working directory is in.
    pub target: Option<String>,
    /// Whether to go on past a uniqueness check that found something, after taking a
    /// snapshot of the home.
    pub force: bool,
    /// Whether the project's own hooks run. `false` is `--no-hooks`.
    pub hooks: bool,
    /// Whether the build output and the installed dependencies go from a checkout
    /// adopted in place. `--prune`, and never a default: the directory is the person's
    /// own and a reclaim of it otherwise removes nothing from it.
    pub prune: bool,
    /// Whether to take the unit's write from the actor who holds it, and record the
    /// hand-off. `--take`, and the only way past a live holder
    /// ([`crate::runtime::lock`]).
    pub take: bool,
    /// Where the command was run, which decides the unit when no target was given.
    pub cwd: PathBuf,
}

/// Everything the plan is built from, and the whole of what the journal keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Params {
    /// The project the unit belongs to.
    pub project: Project,
    /// The unit being reclaimed.
    pub unit: Unit,
    /// Its materialisation.
    pub environment: Environment,
    /// Where the home is going and when it may be removed, for a home Nodal made.
    /// `None` for a checkout adopted in place, which is unregistered and left alone.
    pub entry: Option<Trashed>,
    /// Whether the person asked for the regenerable ignored state of a checkout adopted
    /// in place to go. Journalled, because the step that acts on it is replayed from
    /// here and a replay must not remove what the first run was not asked to.
    #[serde(default)]
    pub prune: bool,
    /// What the verdict this reclaim is acting on rested on ([`Evidence`]).
    #[serde(default)]
    pub reading: Reading,
    /// The process table this operation read, which is the field the kernel is handed
    /// ([`crate::lifecycle::kernel::Evidence::runtime`]) and the one place its counts
    /// live. `None` for a reading that asked no occupancy question.
    #[serde(default)]
    pub runtime: Option<Runtime>,
    /// The process groups the unit's open recorded sessions hold — a tether, or a group
    /// a recipe hook left behind — read after `pre_reclaim` and before anything moves.
    /// These are the teardown's first and most certain targets.
    #[serde(default)]
    pub tethers: Vec<u32>,
    /// The `nodal run` each of those groups hangs off, resolved while the groups were
    /// still alive.
    #[serde(default)]
    pub wrappers: Vec<Holding>,
    /// Whether the home is moved although something Nodal did not start is standing in
    /// it. Journalled, because the step that refuses the move is the one a rebuilt plan
    /// runs again, and it has to refuse the same way.
    #[serde(default)]
    pub force: bool,
}

/// Reclaim a unit: check, tear down, trash the home, and verify by identifier.
///
/// # Errors
/// [`Error::NotUnique`] when the home holds work that exists nowhere else and `--force`
/// was not given, [`Error::AlreadyReclaimed`] when the unit has been reclaimed already,
/// [`Error::HomeMarkedFor`] when the directory the registry names belongs to another
/// unit, [`Error::HookNotApproved`] when a declared hook is not the approved one, and
/// whatever Git, the filesystem or the registry reported.
pub fn reclaim(store: &mut Store, request: &Request) -> Result<Reclaimed> {
    let mut prepared = prepare(store, request)?;
    let mut hooks_ran = Vec::new();
    hooks_ran.extend(prepared.hook(
        Phase::PreReclaim,
        prepared.params.environment.home.clone(),
        &Registered { conn: store.conn() },
    )?);
    prepared.params.tethers = tethers(store.conn(), prepared.params.environment.id)?;
    prepared.params.wrappers = assess::wrappers_of(&prepared.params.tethers);
    let params = &prepared.params;
    let pruned = prune_refs(store.conn(), params)?;
    let done = run(store, &plan(params)?)?;
    hooks_ran.extend(prepared.hook(
        Phase::PostReclaim,
        prepared.after(),
        &Registered { conn: store.conn() },
    )?);
    report(&prepared, &done, hooks_ran, pruned, verify(store, params)?)
}

/// Answer what a reclaim of this unit would do, and do none of it.
///
/// # Errors
/// [`Error::AlreadyReclaimed`] when the unit has been reclaimed already,
/// [`Error::HomeMarkedFor`] when the directory the registry names belongs to another
/// unit, and whatever Git or the registry reported.
pub fn check(store: &Store, request: &Request) -> Result<Preflight> {
    let unit =
        crate::runtime::entry::unit_named(store.conn(), request.target.as_deref(), &request.cwd)?;
    let environment = latest(store.conn(), &unit)?;
    let project = project_of(store.conn(), &unit)?;
    let placed = placement(&environment)?;
    let groups = tethers(store.conn(), environment.id)?;
    let wrappers = assess::wrappers_of(&groups);
    let assessment =
        read(&placed, &project, &environment, Own::of(unit.id, &groups).and_wrappers(&wrappers))?;
    let trash = would_trash(&placed, &project, &environment)?;
    Ok(Preflight::new(Timestamp::now(), unit.slug.to_string(), trash, assessment))
}

/// What a reclaim of every one of these units would do, and the joint verdict over them.
///
/// # Errors
/// As [`check`], for each unit in turn.
pub fn check_all(store: &Store, request: &Request, targets: &[String]) -> Result<Preflights> {
    let mut units = Vec::new();
    for target in targets {
        let one = Request { target: Some(target.clone()), ..request.clone() };
        units.push(check(store, &one)?);
    }
    let homes: Vec<PathBuf> = units.iter().map(|one| one.assessment.home.clone()).collect();
    let now = Timestamp::now();
    for one in &mut units {
        let joint = one.assessment.verdict(homes.clone(), now);
        one.together(&joint);
    }
    Ok(Preflights::new(now, units))
}

fn read(
    placed: &Placement,
    project: &Project,
    environment: &Environment,
    own: Own<'_>,
) -> Result<Assessment> {
    let Some(home) = placed.path() else {
        return Ok(Assessment {
            home: environment.home.clone(),
            notes: vec![format!(
                "{} is not there, so there is nothing in it to lose",
                environment.home.display()
            )],
            ..Assessment::default()
        });
    };
    assess::assess(&assess::Input {
        home,
        checkout: Some(&Checkout::read(&project.root)),
        work: assess::Work(None),
        siblings: &crate::doctor::scan::siblings(&project.root),
        declared: &recipe_of(&project.root).base.invalidate,
        fate: assess::Fate::of(environment.managed),
        state: true,
        dispositions: true,
        runtime: Some(assess::Attribution { own, moves: environment.managed }),
    })
}

fn would_trash(
    placed: &Placement,
    project: &Project,
    environment: &Environment,
) -> Result<Option<PathBuf>> {
    if !matches!(placed, Placement::Managed(_)) {
        return Ok(None);
    }
    Ok(Some(home::trashed(&home::directory()?, &project.name, environment.id)))
}

fn prune_refs(conn: &Connection, params: &Params) -> Result<Option<Pruned>> {
    if !was_pushed(conn, params.unit.id)? {
        return Ok(None);
    }
    let home = params.environment.home.clone();
    if !home.is_dir() {
        return Ok(Some(Pruned::nothing(format!(
            "{} is not there, so nodal's own refs on the remote were left",
            home.display()
        ))));
    }
    let git = match Git::open(&home) {
        Ok(git) => git,
        Err(why) => return Ok(Some(Pruned::nothing(why.to_string()))),
    };
    let remote = match super::done::chosen(&git, None) {
        Ok(remote) => remote,
        Err(why) => return Ok(Some(Pruned::nothing(why.to_string()))),
    };
    let prefix = format!("{}{}/", refs::NAMESPACE, params.unit.id);
    Ok(Some(pruned_on(&git, &remote, &prefix)))
}

fn pruned_on(git: &Git, remote: &str, prefix: &str) -> Pruned {
    let there = match git.remote_refs(remote, prefix) {
        Ok(names) => names,
        Err(why) => return Pruned::on(remote, Vec::new(), vec![why.to_string()]),
    };
    if there.is_empty() {
        return Pruned::on(remote, Vec::new(), Vec::new());
    }
    match git.delete_remote_refs(remote, &there) {
        Ok(deleted) => Pruned::on(remote, deleted, Vec::new()),
        Err(why) => Pruned::on(remote, Vec::new(), vec![why.to_string()]),
    }
}

fn was_pushed(conn: &Connection, unit: UnitId) -> Result<bool> {
    Ok(!events::list_recent_of_kinds(conn, unit, &[EventKind::Sync], 1)?.is_empty())
}

/// The plan: tear the runtime down, then move the home. One registry write at the end.
///
/// # Errors
/// [`Error::Render`] when the parameters cannot be written to the journal.
pub fn plan(params: &Params) -> Result<Plan> {
    let value = serde_json::to_value(params)
        .map_err(|source| Error::Render { kind: "operation parameters", source })?;
    let commit = commit_of(params);
    let plan = Plan::new(KIND, params.unit.slug.to_string(), value, commit)
        .recording(params.unit.id, params.environment.home.clone())
        .then(StopRuntime {
            unit: params.unit.id,
            environment: params.environment.clone(),
            tethers: params.tethers.clone(),
            wrappers: params.wrappers.clone(),
        });
    let Some(entry) = &params.entry else {
        if params.environment.managed {
            return Ok(plan);
        }
        let home = params.environment.home.clone();
        let plan = if params.prune {
            plan.then(HomePrune { occupancy: occupancy(params, &home), force: params.force })
        } else {
            plan
        };
        return Ok(plan.then(Unadopt { home }));
    };
    Ok(plan
        .then(TrashHome {
            occupancy: occupancy(params, &entry.home),
            path: entry.path.clone(),
            force: params.force,
        })
        .then(TrashPrune { path: entry.path.clone() }))
}

fn occupancy(params: &Params, home: &Path) -> Occupancy {
    Occupancy {
        slug: params.unit.slug.clone(),
        unit: params.unit.id,
        home: home.to_path_buf(),
        groups: params.tethers.clone(),
        wrappers: params.wrappers.clone(),
    }
}

fn commit_of(params: &Params) -> Commit {
    let (unit, environment) = (params.unit.clone(), params.environment.clone());
    let entry = params.entry.clone();
    let reading = params.reading.clone();
    let runtime = params.runtime.clone();
    Box::new(move |tx: &Transaction<'_>, outputs: &Outputs| -> Result<Output> {
        let now = Timestamp::now();
        let given = ports::release(tx, environment.id)?;
        let pruned: prune::Report = outputs.read(PRUNE)?.unwrap_or_default();
        let standing = still_standing(outputs.read::<Teardown>(TEARDOWN)?.as_ref());
        for session in sessions::list_open(tx, environment.id)? {
            if session.pgid.is_some_and(|pgid| standing.contains(&pgid)) {
                continue;
            }
            sessions::end(tx, session.id, now)?;
        }
        environments::update_state(tx, environment.id, EnvState::Absent, now)?;
        units::update_status(tx, unit.id, UnitStatus::Archived, now)?;
        crate::runtime::lock::release(tx, unit.id)?;
        let runtime = decided_on(runtime.as_ref(), outputs)?;
        let entry = entry.clone().map(|entry| Trashed { pruned_bytes: pruned.bytes, ..entry });
        if let Some(entry) = &entry {
            trash::insert(tx, entry)?;
        }
        record(tx, &unit, &environment, entry.as_ref(), &given)?;
        verdict(tx, (&unit, &environment), (&reading, runtime.as_ref()), now)?;
        serde_json::to_value(given)
            .map_err(|source| Error::Render { kind: "released ports", source })
    })
}

fn decided_on(planned: Option<&Runtime>, outputs: &Outputs) -> Result<Option<Runtime>> {
    Ok(outputs.read::<Option<Runtime>>(MOVE)?.flatten().or_else(|| planned.cloned()))
}

fn still_standing(teardown: Option<&Teardown>) -> Vec<u32> {
    let Some(torn) = teardown else { return Vec::new() };
    torn.stopped
        .left
        .iter()
        .filter_map(|target| match target {
            Target::Group(pgid) => Some(*pgid),
            Target::Process(_) => None,
        })
        .collect()
}

fn record(
    tx: &Transaction<'_>,
    unit: &Unit,
    environment: &Environment,
    entry: Option<&Trashed>,
    released: &Released,
) -> Result<()> {
    let mut refs = vec![("ports", released.allocated.len().to_string())];
    let body = match entry {
        Some(entry) => format!("reclaimed; home moved to {}", entry.path.display()),
        None => format!("unregistered; {} left in place", environment.home.display()),
    };
    if let Some(entry) = entry {
        refs.push(("trash", entry.path.display().to_string()));
        refs.extend(entry.snapshot.clone().map(|snapshot| ("snapshot", snapshot)));
    }
    events::note(tx, (unit.id, Some(environment.id)), EventKind::Note, body, &refs)
}

fn verdict(
    tx: &Transaction<'_>,
    subject: (&Unit, &Environment),
    rested: (&Reading, Option<&Runtime>),
    read_at: Timestamp,
) -> Result<()> {
    let (unit, environment) = subject;
    let (reading, runtime) = rested;
    let mut refs = vec![
        ("stores_asked", reading.stores.len().to_string()),
        (
            "stores_answered",
            reading
                .stores
                .iter()
                .filter(|store| store.answered == crate::model::Answered::Yes)
                .count()
                .to_string(),
        ),
        ("refs_walked", reading.refs.walked.join(" ")),
        ("commits_assessed", reading.refs.commits.to_string()),
        ("read_at", read_at.to_string()),
    ];
    if let Some(runtime) = runtime {
        refs.extend([
            ("process_table", String::from(runtime.how_far())),
            ("processes_read", runtime.read.to_string()),
            ("processes_withheld", runtime.withheld.to_string()),
            ("occupancy", runtime.occupancy.join(" ")),
        ]);
    }
    if !reading.not_checked.is_empty() {
        let gaps: Vec<&str> = reading.not_checked.iter().map(|gap| gap.what.as_str()).collect();
        refs.push(("not_checked", gaps.join("; ")));
    }
    let body = format!("reclaim went ahead; {}", reading.summary());
    events::note(tx, (unit.id, Some(environment.id)), EventKind::Verdict, body, &refs)
}

/// Finding an interrupted reclaim again, from what the journal kept.
pub struct Reclaim;

impl Rebuild for Reclaim {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn rebuild(&self, record: &Operation) -> Result<Plan> {
        let params: Params = serde_json::from_value(record.params.clone()).map_err(|_| {
            Error::InvalidValue { kind: "reclaim parameters", value: record.id.to_string() }
        })?;
        plan(&params)
    }
}

/// What the teardown of a unit's runtime did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Teardown {
    /// What became of the processes attributed to the unit.
    pub stopped: Stopped,
    /// The containers that were removed.
    pub containers: Vec<String>,
    /// The signals that could not be read, and why.
    pub notes: Vec<Note>,
}

struct StopRuntime {
    /// The unit whose runtime this is.
    unit: UnitId,
    /// Its materialisation, which is the scope the signals are read against.
    environment: Environment,
    /// The process groups its tethers hold, from the journal rather than the machine.
    tethers: Vec<u32>,
    /// The `nodal run` each of them hangs off, from the journal for the same reason.
    wrappers: Vec<Holding>,
}

impl Step for StopRuntime {
    fn key(&self) -> String {
        String::from(TEARDOWN)
    }

    fn apply(&self) -> Result<Output> {
        let mut seen = attributed(
            Own::of(self.unit, &self.tethers).and_wrappers(&self.wrappers),
            std::slice::from_ref(&self.environment.home),
        );
        let stopped = stop::processes(&stop::Live, &self.targets(&seen), stop::GRACE);
        let containers = match docker::remove(&docker::Cli, &seen.containers) {
            Ok(removed) => {
                seen.notes.extend(removed.why.map(|why| Note::new(Source::Docker, why)));
                removed.containers
            }
            Err(error) => {
                seen.notes.push(Note::new(Source::Docker, error.to_string()));
                Vec::new()
            }
        };
        let torn = Teardown { stopped, containers, notes: seen.notes };
        serde_json::to_value(torn).map_err(|source| Error::Render { kind: "teardown", source })
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

impl StopRuntime {
    fn targets(&self, seen: &Runtime) -> Vec<Target> {
        let groups = self.tethers.iter().map(|pgid| Target::Group(*pgid));
        groups.chain(seen.processes.iter().map(|pid| Target::Process(*pid))).collect()
    }
}

#[derive(Debug, Clone)]
struct Occupancy {
    /// The unit's handle, which is what the refusal names.
    slug: crate::model::Slug,
    /// The unit whose home this is, which is what the scan attributes a process by.
    unit: UnitId,
    /// The directory to ask about.
    home: PathBuf,
    /// The process groups the registry recorded for the unit, so a process inside one is
    /// not the stranger a step refuses to act over.
    groups: Vec<u32>,
    /// The `nodal run` each group hangs off. Both steps run after the groups were
    /// stopped, which is exactly when that relation can no longer be read, so it is
    /// carried here from before.
    wrappers: Vec<Holding>,
}

impl Occupancy {
    fn refuse(&self) -> Result<Runtime> {
        let seen = assess::processes_of(
            Own::of(self.unit, &self.groups).and_wrappers(&self.wrappers),
            std::slice::from_ref(&self.home),
        );
        match assess::unmovable(&seen) {
            None => Ok(seen.clone()),
            Some(Unmovable::Standing(standing)) => {
                Err(Error::HomeInUse { slug: self.slug.clone(), standing: standing.to_vec() })
            }
            Some(Unmovable::Unread(note)) => {
                Err(Error::ProcessTableUnread { slug: self.slug.clone(), why: note.why.clone() })
            }
        }
    }

    fn recorded(&self, force: bool) -> Result<Option<Runtime>> {
        if force {
            return Ok(None);
        }
        let mut seen = self.refuse()?;
        seen.taken(assess::taken::BEFORE_THE_MOVE);
        Ok(Some(seen))
    }
}

struct TrashHome {
    /// Whether anything stands in the home this is about to move.
    occupancy: Occupancy,
    /// Where it goes.
    path: PathBuf,
    /// Whether the move goes ahead over a process standing in the home.
    force: bool,
}

impl Step for TrashHome {
    fn key(&self) -> String {
        String::from(MOVE)
    }

    fn apply(&self) -> Result<Output> {
        let read = self.occupancy.recorded(self.force)?;
        move_tree(&self.occupancy.home, &self.path)?;
        serde_json::to_value(read).map_err(|source| Error::Render { kind: "occupancy", source })
    }

    fn undo(&self) -> Result<()> {
        move_tree(&self.path, &self.occupancy.home)
    }
}

struct TrashPrune {
    /// The trashed home, which is where the copy is now.
    path: PathBuf,
}

impl Step for TrashPrune {
    fn key(&self) -> String {
        String::from(PRUNE)
    }

    fn apply(&self) -> Result<Output> {
        let report = prune::sweep(&self.path);
        serde_json::to_value(report).map_err(|source| Error::Render { kind: "trash prune", source })
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

struct HomePrune {
    /// Whether anything stands in the checkout this is about to remove from.
    occupancy: Occupancy,
    /// Whether the prune goes ahead over a process standing in the checkout.
    force: bool,
}

impl Step for HomePrune {
    fn key(&self) -> String {
        String::from(PRUNE)
    }

    fn apply(&self) -> Result<Output> {
        if !self.force {
            drop(self.occupancy.refuse()?);
        }
        let report = prune::sweep(&self.occupancy.home);
        serde_json::to_value(report).map_err(|source| Error::Render { kind: "home prune", source })
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

struct Unadopt {
    /// The checkout that was adopted.
    home: PathBuf,
}

impl Step for Unadopt {
    fn key(&self) -> String {
        String::from("home.unadopt")
    }

    fn apply(&self) -> Result<Output> {
        if !self.home.is_dir() {
            return Ok(nothing());
        }
        marker::remove(&self.home)?;
        crate::env::files::remove(&self.home)?;
        crate::env::files::unhide(&crate::env::files::exclude_dir(&self.home)?)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

fn move_tree(from: &Path, to: &Path) -> Result<()> {
    if !from.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
    }
    std::fs::rename(from, to).map_err(Error::io(from))
}

struct Prepared {
    /// The plan's input.
    params: Params,
    /// What the uniqueness check found, which is empty unless `--force` was given.
    findings: Vec<Finding>,
    /// The project's hooks and the approvals for them.
    runner: Runner,
}

impl Prepared {
    fn hook(&self, phase: Phase, root: PathBuf, owner: &dyn Ownership) -> Result<Option<Ran>> {
        let source = &self.params.project.root;
        let directory =
            if matches!(phase, Phase::PreReclaim) { root.clone() } else { source.clone() };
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

    fn after(&self) -> PathBuf {
        self.params
            .entry
            .as_ref()
            .map_or_else(|| self.params.environment.home.clone(), |entry| entry.path.clone())
    }
}

fn prepare(store: &mut Store, request: &Request) -> Result<Prepared> {
    let path = store.path().to_path_buf();
    let tx = store.transaction()?;
    let prepared = claimed(&tx, request)?;
    tx.commit().map_err(move |source| Error::Store { path, source: Box::new(source) })?;
    Ok(prepared)
}

fn claimed(conn: &Connection, request: &Request) -> Result<Prepared> {
    let unit = crate::runtime::entry::unit_named(conn, request.target.as_deref(), &request.cwd)?;
    let environment = latest(conn, &unit)?;
    crate::runtime::lock::claim(conn, &environment.home, request.take, Timestamp::now())?;
    let project = project_of(conn, &unit)?;
    let placed = placement(&environment)?;
    let recipe = recipe_of(&project.root);
    let examined = examine(&placed, &project.root, &unit, request.force, &recipe.base.invalidate)?;
    let mut reading = examined.reading;
    let table = refuse_unread(&placed, &unit, request.force)?;
    let mut table = table;
    assess::record_table(&mut reading, table.as_mut(), assess::taken::BEFORE_THE_TEARDOWN);
    let snapshot = snapshot(&placed, &unit, &examined.findings)?;
    let state_dir = home::directory()?;
    let kept = Kept { recipe: &recipe, snapshot, rested: examined.rested };
    let entry = trashed((&project, &unit, &environment), &placed, kept)?;
    let runner = Runner {
        project: project.root.clone(),
        hooks: recipe.hooks.clone(),
        approvals: Approvals::open(hooks::path_in(&state_dir))?,
        enabled: request.hooks,
    };
    let params = Params {
        project,
        unit,
        environment,
        entry,
        prune: request.prune,
        reading,
        runtime: table,
        tethers: Vec::new(),
        wrappers: Vec::new(),
        force: request.force,
    };
    Ok(Prepared { params, findings: examined.findings, runner })
}

fn tethers(conn: &Connection, environment: EnvId) -> Result<Vec<u32>> {
    Ok(sessions::list_open_tethers(conn, environment)?
        .into_iter()
        .filter_map(|session| session.pgid)
        .collect())
}

enum Placement {
    /// A home Nodal made, which goes to the trash.
    Managed(PathBuf),
    /// A checkout adopted in place, which is unregistered and left alone.
    Root(PathBuf),
    /// The directory the registry names is not there. Its rows are still closed, and
    /// there is nothing to move or to check.
    Gone,
}

impl Placement {
    const fn path(&self) -> Option<&PathBuf> {
        match self {
            Self::Managed(path) | Self::Root(path) => Some(path),
            Self::Gone => None,
        }
    }
}

fn placement(environment: &Environment) -> Result<Placement> {
    let home = &environment.home;
    if !home.is_dir() {
        return Ok(Placement::Gone);
    }
    if marker::read(home)?.is_some() {
        marker::verify(home, environment.unit_id)?;
    } else if environment.managed {
        return Err(Error::HomeUnmarked { home: home.clone() });
    }
    if environment.managed {
        Ok(Placement::Managed(home.clone()))
    } else {
        Ok(Placement::Root(home.clone()))
    }
}

#[derive(Debug, Clone, Default)]
struct Examined {
    /// What the check found, which is empty unless `--force` was given.
    findings: Vec<Finding>,
    /// What the verdict rested on, for the row the trash keeps.
    rested: Rested,
    /// What the reading itself rested on ([`Reading`]), carried out with the findings
    /// so that the operation which acts on this check can record what it acted on.
    reading: Reading,
}

fn examine(
    placed: &Placement,
    source: &Path,
    unit: &Unit,
    force: bool,
    declared: &[PathBuf],
) -> Result<Examined> {
    let Some(home) = placed.path() else {
        let mut reading = Reading::default();
        reading.not_checked.push(Unchecked::new(
            "the home",
            "not there: the registry holds a row for it and the directory has gone, so \
             nothing could be read out of it",
        ));
        return Ok(Examined { reading, ..Examined::default() });
    };
    let checkout = Checkout::read(source);
    let siblings = crate::doctor::scan::siblings(source);
    let refusal =
        assess::Input { declared, ..assess::Input::refusal(home, Some(&checkout), &siblings) };
    let assessment = assess::assess(&assess::Input { dispositions: true, ..refusal })?;
    let reading = assessment.reading.clone();
    if let Some(proof) = assessment.verdict(Vec::new(), Timestamp::now()).proof() {
        return Ok(Examined {
            findings: Vec::new(),
            rested: Rested::Safe { copies: proof.record() },
            reading,
        });
    }
    let findings = assessment.findings();
    if force {
        return Ok(Examined { findings, rested: Rested::Forced, reading });
    }
    Err(Error::NotUnique { slug: unit.slug.clone(), findings })
}

fn refuse_unread(placed: &Placement, unit: &Unit, force: bool) -> Result<Option<Runtime>> {
    let Placement::Managed(home) = placed else { return Ok(None) };
    let seen = assess::processes_of(Own::of(unit.id, &[]), std::slice::from_ref(home));
    if !force && let Some(Unmovable::Unread(note)) = assess::unmovable(&seen) {
        return Err(Error::ProcessTableUnread { slug: unit.slug.clone(), why: note.why.clone() });
    }
    Ok(Some(seen))
}

fn snapshot(placed: &Placement, unit: &Unit, findings: &[Finding]) -> Result<Option<String>> {
    let Some(home) = placed.path().filter(|_| !findings.is_empty()) else { return Ok(None) };
    let reference = refs::wip(&unit.id.to_string());
    let taken = Git::open(home)?.snapshot(&reference, SNAPSHOT_MESSAGE)?;
    Ok(taken.map(|snapshot| snapshot.reference))
}

struct Kept<'a> {
    /// The project's recipe, which says the retention.
    recipe: &'a Recipe,
    /// The ref a forced reclaim committed the work to.
    snapshot: Option<String>,
    /// What the uniqueness check decided, and what it rested on.
    rested: Rested,
}

fn trashed(
    subject: (&Project, &Unit, &Environment),
    placed: &Placement,
    kept: Kept<'_>,
) -> Result<Option<Trashed>> {
    let (project, unit, environment) = subject;
    let Placement::Managed(home) = placed else { return Ok(None) };
    let at = Timestamp::now();
    Ok(Some(Trashed {
        environment_id: environment.id,
        unit_id: unit.id,
        project_id: project.id,
        slug: unit.slug.clone(),
        home: home.clone(),
        path: home::trashed(&home::directory()?, &project.name, environment.id),
        snapshot: kept.snapshot,
        pruned_bytes: 0,
        rested: kept.rested,
        trashed_at: at,
        expires_at: expiry(at, kept.recipe.trash_retention_days()),
    }))
}

fn latest(conn: &Connection, unit: &Unit) -> Result<Environment> {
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

pub(super) fn recipe_of(root: &Path) -> Recipe {
    crate::recipe::load(root).map(|effective| effective.recipe).unwrap_or_default()
}

/// Read everything the unit had, by identifier, and report whatever is still there.
///
/// # Errors
/// [`Error::Store`] when the registry could not be read.
pub fn verify(store: &Store, params: &Params) -> Result<(Vec<Leftover>, Vec<Note>)> {
    let environment = params.environment.id;
    let mut leftovers = Vec::new();
    leftovers.extend(rows(store.conn(), environment)?);
    let seen = running(params, &mut leftovers);
    leftovers.extend(directories(params));
    Ok((leftovers, seen))
}

fn rows(conn: &Connection, environment: EnvId) -> Result<Vec<Leftover>> {
    let mut leftovers = Vec::new();
    for allocation in crate::store::port_allocations::list_for_environment(conn, environment)? {
        leftovers.push(Leftover::new("port", format!("{} ({})", allocation.port, allocation.name)));
    }
    for lease in crate::store::leases::list_for_environment(conn, environment)? {
        leftovers.push(Leftover::new("lease", lease.resource.to_string()));
    }
    for session in sessions::list_open(conn, environment)? {
        leftovers.push(Leftover::new("session", session.id.to_string()));
    }
    if let Some(row) =
        environments::get(conn, environment)?.filter(|row| row.state != EnvState::Absent)
    {
        leftovers.push(Leftover::new("row", format!("environment is {:?}", row.state)));
    }
    Ok(leftovers)
}

fn running(params: &Params, leftovers: &mut Vec<Leftover>) -> Vec<Note> {
    for pgid in &params.tethers {
        if stop::Live.alive(Target::Group(*pgid)) {
            leftovers.push(Leftover::new("tether", pgid.to_string()));
        }
    }
    let seen = attributed(
        Own::of(params.unit.id, &params.tethers).and_wrappers(&params.wrappers),
        &watched(params),
    );
    let spared = stop::spared();
    for pid in seen.processes.iter().filter(|pid| !spared.contains(pid)) {
        leftovers.push(Leftover::new("process", pid.to_string()));
    }
    for process in &seen.bystanders {
        leftovers.push(Leftover::new("standing", process.describe()));
    }
    for name in seen.containers {
        leftovers.push(Leftover::new("container", name));
    }
    seen.notes
}

fn watched(params: &Params) -> Vec<PathBuf> {
    let mut homes = vec![params.environment.home.clone()];
    homes.extend(params.entry.as_ref().map(|entry| entry.path.clone()));
    homes
}

fn directories(params: &Params) -> Vec<Leftover> {
    let Some(entry) = &params.entry else { return Vec::new() };
    let mut leftovers = Vec::new();
    if entry.home.exists() {
        leftovers.push(Leftover::new("directory", entry.home.display().to_string()));
    }
    if !entry.path.exists() {
        leftovers.push(Leftover::new("trash", format!("{} is not there", entry.path.display())));
    }
    leftovers
}

fn report(
    prepared: &Prepared,
    done: &Done,
    hooks: Vec<Ran>,
    pruned: Option<Pruned>,
    verified: (Vec<Leftover>, Vec<Note>),
) -> Result<Reclaimed> {
    let params = &prepared.params;
    let torn: Teardown = done.outputs.read(TEARDOWN)?.unwrap_or_default();
    let trimmed: prune::Report = done.outputs.read(PRUNE)?.unwrap_or_default();
    let released: Released = serde_json::from_value(done.committed.clone())
        .map_err(|_| Error::InvalidValue { kind: "released ports", value: KIND.to_owned() })?;
    let (leftovers, mut notes) = verified;
    for note in torn.notes {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    let runtime = decided_on(params.runtime.as_ref(), &done.outputs)?;
    Ok(Reclaimed {
        now: Timestamp::now(),
        slug: params.unit.slug.to_string(),
        findings: prepared.findings.clone(),
        reading: params.reading.clone(),
        runtime,
        snapshot: params.entry.as_ref().and_then(|entry| entry.snapshot.clone()),
        record: done.record.clone(),
        stopped: torn.stopped,
        containers: torn.containers,
        released,
        trashed: params
            .entry
            .as_ref()
            .map(|entry| Trashed { pruned_bytes: trimmed.bytes, ..entry.clone() }),
        trimmed,
        pruned,
        root: root_of(params),
        prunable: prunable(params),
        hooks,
        notes,
        leftovers,
        worktree_remove: offer_remove(params, &prepared.findings),
    })
}

/// Run `git worktree remove` on an adopted worktree the person confirmed.
///
/// # Errors
/// [`Error::Git`] when Git refused, [`Error::NotARepository`] when `path` is not one.
pub fn remove_worktree(path: &Path) -> Result<()> {
    let git = Git::open(path)?;
    let main =
        git.worktrees()?.into_iter().next().map_or_else(|| path.to_path_buf(), |row| row.path);
    Git::open(&main)?.remove_worktree(path)
}

fn offer_remove(params: &Params, findings: &[Finding]) -> Option<PathBuf> {
    if !findings.is_empty() || params.environment.managed {
        return None;
    }
    let home = &params.environment.home;
    let git = Git::open(home).ok()?;
    if !git.layout().ok()?.is_linked() {
        return None;
    }
    let standing = Bases::default().standing(&git, &params.unit).ok()?;
    standing.integration.is_integrated().then(|| home.clone())
}

fn prunable(params: &Params) -> Vec<prune::Removal> {
    if params.prune || params.environment.managed || params.entry.is_some() {
        return Vec::new();
    }
    prune::would_remove(&params.environment.home)
}

fn root_of(params: &Params) -> Option<PathBuf> {
    if params.entry.is_some() || params.environment.managed {
        return None;
    }
    Some(params.environment.home.clone())
}
