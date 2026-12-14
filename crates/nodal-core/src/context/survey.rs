//! What is true of every unit of a project, read from the project rather than told.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::context::refresh;
use crate::engine::{default_workers, parallel_map};
use crate::git::history::{Commit, FileChange};
use crate::git::status::{Change, Head, State, Summary};
use crate::git::{Divergence, Git, Integration, Oid, Standing};
use crate::model::manifest::Origin;
use crate::model::{
    CommitId, EnvName, EnvState, Environment, Epistemic, Event, EventKind, Project, Unit, UnitId,
    UnitStatus,
};
use crate::output::view::Remote;
use crate::store::{environments, events, units};
use crate::{Error, Result};

const COMMANDS: u32 = 10;

const STATED: u32 = 20;

const TESTS: u32 = 1;

const COMMITS: u32 = 64;

const FALLBACK_BRANCHES: [&str; 2] = ["main", "master"];

/// Where a unit's branch stands, and what it and the base have done since they parted.
#[derive(Debug, Clone)]
pub struct Work {
    /// The revision the branch is measured against, as it was named.
    pub base: String,
    /// The commit the branch and the base agree on now.
    pub base_commit: Option<Oid>,
    /// The commit the unit forked from, as the registry recorded it at create.
    pub forked_at: Option<CommitId>,
    /// How far the branch has moved from the base, in commits, both ways.
    pub divergence: Divergence,
    /// What merging the branch into the base would do.
    pub integration: Integration,
    /// Paths changed in the working tree and not staged.
    pub dirty: u32,
    /// Paths staged and not committed.
    pub staged: u32,
    /// Paths Git does not track and no ignore rule covers.
    pub untracked: u32,
    /// Whether HEAD names a commit rather than a branch.
    pub detached: bool,
    /// How the branch stands against its upstream, when it has one.
    pub remote: Option<Remote>,
    /// What the working tree holds that no commit does.
    pub uncommitted: Vec<FileChange>,
    /// Which files the branch's commits changed, against the base commit.
    pub touched: Vec<FileChange>,
    /// The branch's own commits, newest first, and never more than a page of them.
    pub commits: Vec<Commit>,
    /// What the base gained since the base commit, newest first, and bounded the same way.
    pub gained: Vec<Commit>,
}

/// One unit as the project holds it now.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The registry's row for the unit.
    pub unit: Unit,
    /// Its newest materialisation that is not absent, when it has one on this machine.
    pub home: Option<Environment>,
    /// What Git says about that home, when Git could be asked.
    pub work: Option<Work>,
    /// The commands run in it, newest first.
    pub commands: Vec<Event>,
    /// The last test result the log carries, when it carries one.
    pub tests: Vec<Event>,
    /// The notes and handoffs somebody stated, newest first.
    pub stated: Vec<Event>,
    /// What could not be read, and why. One cause per line, without the slug: the
    /// snapshot names the unit, and a reader that groups by cause needs the cause on
    /// its own ([`crate::output::notice`]).
    pub notes: Vec<String>,
    /// The generated names whose value Nodal made rather than an adapter, as the home's
    /// manifest marks them ([`crate::env::stand_in`]).
    pub stand_ins: Vec<EnvName>,
}

impl Snapshot {
    /// Whether a sibling's ledger names this unit.
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        matches!(self.unit.status, UnitStatus::Open | UnitStatus::Review)
    }
}

/// Pre-fetched SQLite rows for a project so Git/FS surveying runs in parallel off-DB.
#[derive(Debug, Clone)]
pub struct ProjectState {
    root: PathBuf,
    units: Vec<UnitInput>,
}

#[derive(Debug, Clone)]
struct UnitInput {
    unit: Unit,
    home: Option<Environment>,
    commands: Vec<Event>,
    tests: Vec<Event>,
    stated: Vec<Event>,
}

/// Read all SQLite rows required to survey `project` in 3 batched queries.
///
/// # Errors
/// [`crate::Error::Store`] when the registry cannot be read.
pub fn read_project_state(conn: &Connection, project: &Project) -> Result<ProjectState> {
    let homes = live_homes(&environments::list_for_project(conn, project.id)?);
    let all_events = events::list_for_project_desc(conn, project.id)?;
    let (mut commands, mut tests, mut stated) = partition_events(all_events);
    let unit_rows = units::list(conn, project.id)?;
    let mut inputs = Vec::with_capacity(unit_rows.len());
    for unit in unit_rows {
        let id = unit.id;
        inputs.push(UnitInput {
            home: homes.get(&id).cloned(),
            commands: commands.remove(&id).unwrap_or_default(),
            tests: tests.remove(&id).unwrap_or_default(),
            stated: stated.remove(&id).unwrap_or_default(),
            unit,
        });
    }
    Ok(ProjectState { root: project.root.clone(), units: inputs })
}

/// Execute per-unit Git and filesystem surveys in parallel without touching SQLite.
#[must_use]
pub fn survey_state(state: &ProjectState) -> Vec<Snapshot> {
    let checkout = Checkout { path: &state.root, stamp: refresh::stamp(&state.root) };
    parallel_map(&state.units, default_workers(), |input| survey_unit(input, &checkout))
}

/// Survey every unit of a project in parallel, returning snapshots in registry order.
///
/// # Errors
/// [`crate::Error::Store`] when the registry could not be read.
pub fn project(conn: &Connection, project: &Project) -> Result<Vec<Snapshot>> {
    let state = read_project_state(conn, project)?;
    Ok(survey_state(&state))
}

struct Checkout<'a> {
    path: &'a Path,
    stamp: refresh::Stamp,
}

fn survey_unit(input: &UnitInput, checkout: &Checkout<'_>) -> Snapshot {
    let mut notes = Vec::new();
    let home = input.home.clone();
    if home.as_ref().is_some_and(|environment| !environment.home.is_dir()) {
        notes.push(String::from(HOME_GONE));
        return build_snapshot(input, home, None, notes);
    }
    if let Some(environment) = home.as_ref().filter(|environment| environment.managed)
        && let Err(error) = refresh::ensure(&environment.home, checkout.path, &checkout.stamp)
    {
        notes.push(error.to_string());
    }
    let mut bases = Bases::default();
    let work = match &home {
        Some(environment) => match work(&Git::at(&environment.home), &input.unit, &mut bases) {
            Ok(work) => Some(work),
            Err(error) => {
                notes.push(error.to_string());
                None
            }
        },
        None => None,
    };
    build_snapshot(input, home, work, notes)
}

/// The note a unit gets when its home is not on this disk.
pub const HOME_GONE: &str = "its home is not on this disk";

fn build_snapshot(
    input: &UnitInput,
    home: Option<Environment>,
    work: Option<Work>,
    notes: Vec<String>,
) -> Snapshot {
    Snapshot {
        commands: input.commands.clone(),
        tests: input.tests.clone(),
        stated: input.stated.clone(),
        stand_ins: stand_ins(home.as_ref()),
        unit: input.unit.clone(),
        home,
        work,
        notes,
    }
}

type EventBuckets =
    (HashMap<UnitId, Vec<Event>>, HashMap<UnitId, Vec<Event>>, HashMap<UnitId, Vec<Event>>);

fn partition_events(all: Vec<Event>) -> EventBuckets {
    let mut commands: HashMap<UnitId, Vec<Event>> = HashMap::new();
    let mut tests: HashMap<UnitId, Vec<Event>> = HashMap::new();
    let mut stated: HashMap<UnitId, Vec<Event>> = HashMap::new();
    let (cmd_cap, test_cap, stated_cap) = (COMMANDS as usize, TESTS as usize, STATED as usize);
    for event in all {
        match event.kind {
            EventKind::Command => push_capped(&mut commands, event, cmd_cap),
            EventKind::TestResult => push_capped(&mut tests, event, test_cap),
            EventKind::Note | EventKind::Handoff if event.epistemic == Epistemic::Stated => {
                push_capped(&mut stated, event, stated_cap);
            }
            _ => {}
        }
    }
    (commands, tests, stated)
}

fn push_capped(map: &mut HashMap<UnitId, Vec<Event>>, event: Event, cap: usize) {
    let bucket = map.entry(event.unit).or_default();
    if bucket.len() < cap {
        bucket.push(event);
    }
}

fn stand_ins(home: Option<&Environment>) -> Vec<EnvName> {
    let Some(environment) = home else { return Vec::new() };
    let Ok(manifest) = crate::env::files::read_manifest(&environment.home) else {
        return Vec::new();
    };
    manifest
        .env
        .into_iter()
        .filter(|(_, origin)| *origin == Origin::StandIn)
        .map(|(name, _)| name)
        .collect()
}

fn work(git: &Git, unit: &Unit, bases: &mut Bases) -> Result<Work> {
    let summary = git.status()?;
    let standing = bases.standing(git, unit)?;
    let base_commit = git.merge_base("HEAD", &standing.base).ok();
    let (touched, commits, gained) = match &base_commit {
        Some(commit) => since(git, commit.as_str(), &standing.base, standing.divergence)?,
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    Ok(Work {
        base: readable(&standing.base),
        base_commit,
        forked_at: unit.base_commit.clone(),
        divergence: standing.divergence,
        integration: standing.integration,
        dirty: count(&summary, side_worktree),
        staged: count(&summary, side_index),
        untracked: count(&summary, is_untracked),
        detached: matches!(summary.head, Head::Detached(_)),
        remote: summary.upstream.clone().map(|upstream| Remote {
            upstream,
            divergence: Divergence { ahead: summary.ahead, behind: summary.behind },
        }),
        uncommitted: uncommitted(&summary),
        touched,
        commits,
        gained,
    })
}

fn since(
    git: &Git,
    commit: &str,
    base: &str,
    divergence: Divergence,
) -> Result<(Vec<FileChange>, Vec<Commit>, Vec<Commit>)> {
    let (touched, commits) = if divergence.ahead == 0 {
        (Vec::new(), Vec::new())
    } else {
        (
            git.changed_files(&format!("{commit}..HEAD"))?,
            git.log(&format!("{commit}..HEAD"), COMMITS)?,
        )
    };
    let gained = if divergence.behind == 0 {
        Vec::new()
    } else {
        git.log(&format!("{commit}..{base}"), COMMITS)?
    };
    Ok((touched, commits, gained))
}

fn count(summary: &Summary, asks: fn(&State) -> bool) -> u32 {
    let counted = summary.entries.iter().filter(|entry| asks(&entry.state)).count();
    u32::try_from(counted).unwrap_or(u32::MAX)
}

fn side_worktree(state: &State) -> bool {
    match state {
        State::Tracked { worktree, .. } => *worktree != Change::Unmodified,
        State::Unmerged => true,
        State::Untracked | State::Ignored => false,
    }
}

fn side_index(state: &State) -> bool {
    matches!(state, State::Tracked { index, .. } if *index != Change::Unmodified)
}

fn is_untracked(state: &State) -> bool {
    *state == State::Untracked
}

fn uncommitted(summary: &Summary) -> Vec<FileChange> {
    summary
        .uncommitted()
        .map(|entry| FileChange {
            change: worst(&entry.state),
            path: entry.path.clone(),
            origin: entry.origin.clone(),
        })
        .collect()
}

fn worst(state: &State) -> Change {
    match state {
        State::Tracked { index, worktree } => match worktree {
            Change::Unmodified => *index,
            other => *other,
        },
        State::Unmerged => Change::Other('U'),
        State::Untracked => Change::Other('?'),
        State::Ignored => Change::Other('!'),
    }
}

fn live_homes(environments: &[Environment]) -> HashMap<UnitId, Environment> {
    let mut live = HashMap::new();
    for environment in environments {
        if environment.state != EnvState::Absent {
            live.insert(environment.unit_id, environment.clone());
        }
    }
    live
}

/// The revision each home is measured against, remembered once for the project.
#[derive(Debug, Default)]
pub struct Bases {
    /// The full ref name that answered last, when one has.
    chosen: Option<String>,
}

impl Bases {
    /// Where a unit's branch stands against the branch it merges into.
    ///
    /// # Errors
    /// [`Error::GitUnknownBranch`] when no candidate is a revision the home has, and
    /// whatever Git reported for the last one tried.
    pub fn standing(&mut self, git: &Git, unit: &Unit) -> Result<Standing> {
        let mut last = None;
        for candidate in self.candidates(unit) {
            match git.standing(&candidate) {
                Ok(standing) => {
                    self.chosen = Some(candidate);
                    return Ok(standing);
                }
                Err(error) => last = Some(error),
            }
        }
        Err(last.unwrap_or_else(|| Error::GitUnknownBranch {
            repo: PathBuf::from(git.root()),
            branch: String::from("main"),
        }))
    }

    fn candidates(&self, unit: &Unit) -> Vec<String> {
        let mut names: Vec<String> = self.chosen.iter().cloned().collect();
        for source in [Source::Checkout, Source::Home] {
            if let Some(parent) = &unit.parent_branch {
                push_branch(&mut names, parent.as_str(), source);
            }
            names.push(source.head());
            for fallback in FALLBACK_BRANCHES {
                push_branch(&mut names, fallback, source);
            }
        }
        let mut seen = BTreeSet::new();
        names.retain(|name| seen.insert(name.clone()));
        names
    }
}

fn readable(reference: &str) -> String {
    let namespaces = [
        (crate::git::refs::ORIGIN, "origin/"),
        (crate::git::refs::CHECKOUT, ""),
        ("refs/remotes/", ""),
        ("refs/heads/", ""),
    ];
    for (prefix, shown) in namespaces {
        if let Some(rest) = reference.strip_prefix(prefix) {
            return format!("{shown}{rest}");
        }
    }
    reference.to_owned()
}

#[derive(Debug, Clone, Copy)]
enum Source {
    /// Copied out of the person's own checkout on this survey, and so as new as their
    /// repository is.
    Checkout,
    /// The home's own, which is where the base was built and has not moved since.
    Home,
}

impl Source {
    const fn namespaces(self) -> [&'static str; 2] {
        match self {
            Self::Checkout => [crate::git::refs::ORIGIN, crate::git::refs::CHECKOUT],
            Self::Home => ["refs/remotes/origin/", "refs/heads/"],
        }
    }

    fn head(self) -> String {
        format!("{}HEAD", self.namespaces()[0])
    }
}

fn push_branch(names: &mut Vec<String>, branch: &str, source: Source) {
    for namespace in source.namespaces() {
        names.push(format!("{namespace}{branch}"));
    }
}

/// Read one of an event's references.
#[must_use]
pub fn reference<'a>(event: &'a Event, name: &str) -> Option<&'a str> {
    event.refs.iter().find(|(key, _)| key.as_str() == name).map(|(_, value)| value.as_str())
}
