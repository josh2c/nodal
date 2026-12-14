//! `nodal gc`: remove what reclaim only moved aside, once its retention has run out.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::git::{Git, Oid, refs, snapshot};
use crate::lifecycle::assess;
use crate::lifecycle::idle;
use crate::lifecycle::journal;
use crate::lifecycle::kernel::{self, Evidence, LossSet};
use crate::lifecycle::uniqueness::Finding;
use crate::lifecycle::witness::Checkout;
use crate::model::{
    EnvState, OperationId, OperationState, Outside, Project, ProjectId, SessionId, Timestamp,
    Trashed, Unit, UnitId, UnitStatus, trash as retention,
};
use crate::output::view::{HeldBack, Idle, Leftover, Retired, Swept};
use crate::runtime::attribute::{Note, Source, Standing};
use crate::runtime::processes::{Processes, Running};
use crate::runtime::stop::{self, Signals as _, Stopped, Target};
use crate::services::docker;
use crate::store::{Store, environments, leases, projects, sessions, trash, units};
use crate::substrate::build::beside;
use crate::workspace::remove::tree as remove_tree;

use super::reclaim;
use crate::{Error, Result};

const UNIT_LABEL: &str = "nodal.unit";

const REMOVING: &str = ".removing";

/// What one sweep was asked to do beyond its ordinary work.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Report the live units nothing has touched for this many days. `None` asks for no
    /// such report, which is not the same as a report that found none.
    pub idle: Option<u32>,
    /// Whether the project's own reclaim hooks run for a merged unit whose home is
    /// given back. `false` is `--no-hooks`.
    pub hooks: bool,
}

/// Reclaim the merged units whose retention has run out, remove every expired home,
/// stop the runtime of units that are gone, and give back lapsed leases.
///
/// # Errors
/// [`Error::Store`] when the registry could not be read or written. A directory that
/// will not go, and a merged unit the uniqueness check refuses, are [`Leftover`]s in
/// the answer rather than errors: one home nobody can remove must not stop the rest of
/// the sweep.
pub fn collect(store: &mut Store, now: Timestamp, options: &Options) -> Result<Swept> {
    let mut leftovers = Vec::new();
    let host = crate::model::HostName::current();
    let gone = crate::runtime::sessions::close_dead_groups(store.conn(), &host, now)?;
    tracing::debug!(gone, "recorded groups that had already ended");
    let registered = projects::list(store.conn())?;
    let retentions = retentions(&registered, &mut leftovers);
    let retired = retire(store, now, options.hooks, &retentions, &mut leftovers)?;
    let expired = trash::list_expired(store.conn(), now)?;
    let stopped = stop_absent(store.conn())?;
    let mut expiry = sweep(store, &expired, &registered)?;
    leftovers.append(&mut expiry.leftovers);
    let records = forget(store.conn(), now, &retentions, &mut leftovers)?;
    let released = release_lapsed(store.conn(), now, &mut leftovers)?;
    for process in &stopped.standing {
        leftovers.push(Leftover::new("standing", process.describe()));
    }
    Ok(Swept {
        now,
        removed: expiry.removed,
        kept: kept(store.conn(), now)?,
        held: expiry.held,
        freed_bytes: Some(expiry.freed),
        stopped: stopped.stopped,
        containers: stopped.containers,
        leases: released,
        records,
        retired,
        idle: match options.idle {
            Some(days) => quiet(store.conn(), now, days)?,
            None => Vec::new(),
        },
        idle_asked: options.idle.is_some(),
        notes: stopped.notes,
        leftovers,
    })
}

#[derive(Debug, Clone, Copy)]
struct Retention<'a> {
    /// The project itself, which the reclaim of one of its units is given. Named rather
    /// than copied: the rows the sweep reads this from outlive every step that uses one.
    project: &'a Project,
    /// Days, from `reclaim.trash_retention`.
    days: u32,
}

fn retentions<'a>(registered: &'a [Project], leftovers: &mut Vec<Leftover>) -> Vec<Retention<'a>> {
    let mut read = Vec::new();
    for project in registered {
        match crate::recipe::load(&project.root) {
            Ok(effective) => {
                read.push(Retention { days: effective.recipe.trash_retention_days(), project });
            }
            Err(why) => {
                leftovers.push(Leftover::new("project", format!("{}: {why}", project.name)));
            }
        }
    }
    read
}

fn retire(
    store: &mut Store,
    now: Timestamp,
    hooks: bool,
    retentions: &[Retention<'_>],
    leftovers: &mut Vec<Leftover>,
) -> Result<Vec<Retired>> {
    let mut retired = Vec::new();
    for (project, unit) in due(store.conn(), now, retentions)? {
        let request = reclaim::Request {
            target: Some(unit.slug.to_string()),
            force: false,
            hooks,
            prune: false,
            take: false,
            cwd: project.root.clone(),
        };
        match reclaim::reclaim(store, &request) {
            Ok(report) => retired.push(Retired {
                slug: unit.slug.clone(),
                trashed: report.trashed.map(|entry| entry.path),
            }),
            Err(Error::Store { path, source }) => return Err(Error::Store { path, source }),
            Err(refused) => leftovers.push(refusal(&unit, &refused)),
        }
    }
    Ok(retired)
}

fn due<'a>(
    conn: &Connection,
    now: Timestamp,
    retentions: &[Retention<'a>],
) -> Result<Vec<(&'a Project, Unit)>> {
    let mut found = Vec::new();
    for Retention { project, days } in retentions {
        for unit in units::list_by_status(conn, project.id, UnitStatus::Merged)? {
            let expires = retention::expiry(unit.updated_at, *days);
            if expires.unix_seconds() <= now.unix_seconds() && live_home(conn, &unit)?.is_some() {
                found.push((*project, unit));
            }
        }
    }
    Ok(found)
}

fn live_home(conn: &Connection, unit: &Unit) -> Result<Option<PathBuf>> {
    let Some(environment) = environments::latest_for_unit(conn, unit.id)? else { return Ok(None) };
    Ok((environment.state != EnvState::Absent).then_some(environment.home))
}

fn refusal(unit: &Unit, why: &Error) -> Leftover {
    let detail = match why {
        Error::NotUnique { findings, .. } => {
            format!("{}: {}", unit.slug, Finding::summarise(findings))
        }
        other => format!("{}: {other}", unit.slug),
    };
    Leftover::new("unit", detail)
}

fn forget(
    conn: &Connection,
    now: Timestamp,
    retentions: &[Retention<'_>],
    leftovers: &mut Vec<Leftover>,
) -> Result<Vec<String>> {
    let mut removed = Vec::new();
    for Retention { project, days } in retentions {
        for unit in units::list(conn, project.id)? {
            let Some(home) = live_home(conn, &unit)? else { continue };
            for record in collectable(conn, &home, &unit, *days, now) {
                match Git::at(&home).delete_ref(&record) {
                    Ok(()) => removed.push(record),
                    Err(why) => {
                        leftovers.push(Leftover::new("record", format!("{record}: {why}")));
                    }
                }
            }
        }
    }
    Ok(removed)
}

fn collectable(
    conn: &Connection,
    home: &Path,
    unit: &Unit,
    days: u32,
    now: Timestamp,
) -> Vec<String> {
    let Ok(taken) = snapshot::list(home, &unit.id.to_string()) else { return Vec::new() };
    taken
        .into_iter()
        .filter(|record| {
            retention::expiry(record.taken_at, days).unix_seconds() <= now.unix_seconds()
                && records_a_run_that_is_over(conn, &record.reference, unit)
        })
        .map(|record| record.reference)
        .collect()
}

fn records_a_run_that_is_over(conn: &Connection, reference: &str, unit: &Unit) -> bool {
    let Some(operation) = refs::operation_in(reference, &unit.id.to_string()) else {
        return false;
    };
    let Ok(id) = OperationId::parse(operation) else { return false };
    let Ok(Some(run)) = journal::get(conn, id) else { return false };
    matches!(run.state, OperationState::Committed | OperationState::RolledBack)
}

fn quiet(conn: &Connection, now: Timestamp, days: u32) -> Result<Vec<Idle>> {
    let mut found = Vec::new();
    for environment in environments::list_all(conn)? {
        if environment.state == EnvState::Absent {
            continue;
        }
        let Some(unit) = units::get(conn, environment.unit_id)? else { continue };
        if !matches!(unit.status, UnitStatus::Open | UnitStatus::Review) {
            continue;
        }
        let sessions = sessions::list_for_environment(conn, environment.id)?;
        if idle::attached(&sessions) {
            continue;
        }
        let since = idle::last_seen(&sessions, environment.last_active, now);
        if idle::is_idle(since, now, days) {
            found.push(Idle { slug: unit.slug, home: environment.home, since });
        }
    }
    found.sort_by_key(|unit| (unit.since.unix_seconds(), unit.slug.to_string()));
    Ok(found)
}

#[derive(Debug, Default)]
struct Outlived {
    /// What became of the processes that carry a gone unit's identifier.
    stopped: Stopped,
    /// The containers that went.
    containers: Vec<String>,
    /// The processes standing in a home that is gone. Reported, never signalled.
    standing: Vec<Standing>,
    /// The signals that could not be read.
    notes: Vec<Note>,
}

fn kept(conn: &Connection, now: Timestamp) -> Result<Vec<Trashed>> {
    Ok(trash::list(conn)?.into_iter().filter(|entry| !entry.has_expired(now)).collect())
}

#[derive(Debug, Default)]
struct Expiry {
    /// The homes that went, oldest first.
    removed: Vec<Trashed>,
    /// What those directories occupied.
    freed: u64,
    /// The homes that stayed although their retention had run out, and why.
    held: Vec<HeldBack>,
    /// The directories that would not go.
    leftovers: Vec<Leftover>,
}

fn sweep(store: &Store, expired: &[Trashed], registered: &[Project]) -> Result<Expiry> {
    let mut swept = Expiry::default();
    let mut readings = Readings::of(registered);
    for entry in expired {
        if read_again(entry) {
            let Some(reading) = readings.of_project(entry.project_id) else {
                swept.leftovers.push(unread(entry, "the registry holds no project it belonged to"));
                continue;
            };
            match held_back(entry, reading) {
                Err(why) => {
                    swept.leftovers.push(unread(entry, &why.to_string()));
                    continue;
                }
                Ok(Some(held)) => {
                    swept.held.push(held);
                    continue;
                }
                Ok(None) => {}
            }
        }
        let going = beside(&entry.path, REMOVING);
        if let Err(why) = begin(&entry.path, &going) {
            swept.leftovers.push(Leftover::new("directory", why.to_string()));
            continue;
        }
        let size = size_of(&going);
        match remove(&going) {
            Ok(()) => {
                trash::remove(store.conn(), entry.environment_id)?;
                swept.freed += size;
                swept.removed.push(entry.clone());
            }
            Err(why) => swept.leftovers.push(Leftover::new("directory", why.to_string())),
        }
    }
    Ok(swept)
}

fn begin(path: &Path, going: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    std::fs::rename(path, going).map_err(Error::io(path))
}

struct Readings<'a> {
    /// The projects this sweep may read, by identifier.
    registered: BTreeMap<ProjectId, &'a Project>,
    /// What each of them answered, read on the first home that needed it.
    read: BTreeMap<ProjectId, Reading>,
}

struct Reading {
    /// The project's own checkout, read once.
    checkout: Checkout,
    /// The other repositories on this machine that may hold a copy of a commit.
    siblings: Vec<PathBuf>,
}

impl<'a> Readings<'a> {
    fn of(registered: &'a [Project]) -> Self {
        let registered = registered.iter().map(|project| (project.id, project)).collect();
        Self { registered, read: BTreeMap::new() }
    }

    fn of_project(&mut self, project: ProjectId) -> Option<&Reading> {
        let root = &self.registered.get(&project)?.root;
        Some(self.read.entry(project).or_insert_with(|| Reading {
            checkout: Checkout::read(root),
            siblings: crate::doctor::scan::siblings(root),
        }))
    }
}

fn read_again(entry: &Trashed) -> bool {
    entry.rested.re_asks() && entry.path.exists()
}

fn unread(entry: &Trashed, why: &str) -> Leftover {
    let path = entry.path.display();
    let told = "remove the directory yourself and the next sweep forgets the row";
    Leftover::new("trashed home", format!("{path}: {why}; {told}"))
}

fn held_back(entry: &Trashed, reading: &Reading) -> Result<Option<HeldBack>> {
    let Some(finding) = only_here(entry, reading)? else { return Ok(None) };
    let gone = gone_copies(entry, finding.commits());
    Ok(Some(HeldBack { entry: entry.clone(), finding, gone }))
}

fn only_here(entry: &Trashed, reading: &Reading) -> Result<Option<Finding>> {
    let input = assess::Input {
        work: assess::Work(entry.snapshot.as_deref()),
        ..assess::Input::refusal(&entry.path, Some(&reading.checkout), &reading.siblings)
    };
    let assessment = assess::assess(&input)?;
    let commits = LossSet {
        home: entry.path.clone(),
        paths: Vec::new(),
        commits: assessment.commits.clone(),
    };
    if kernel::judge(&commits, &Evidence::of_work(Timestamp::now())).safe() {
        return Ok(None);
    }
    Ok(assessment
        .findings()
        .into_iter()
        .find(|finding| matches!(finding, Finding::Unpushed { .. })))
}

fn gone_copies(entry: &Trashed, sample: &[Oid]) -> Vec<Outside> {
    entry
        .rested
        .copies()
        .iter()
        .filter(|copy| {
            Git::open(&copy.repository)
                .and_then(|git| git.held(sample))
                .is_ok_and(|held| held.is_empty())
        })
        .cloned()
        .collect()
}

fn stop_absent(conn: &Connection) -> Result<Outlived> {
    let tethers = absent_tethers(conn)?;
    let gone = absent_units(conn)?;
    let vacated = vacated(conn)?;
    if gone.is_empty() && tethers.is_empty() {
        return Ok(Outlived::default());
    }
    let mut outlived = Outlived::default();
    let (pids, standing, containers) = seen(&gone, &vacated, &mut outlived.notes);
    outlived.standing = standing;
    let mut targets: Vec<Target> = tethers.iter().map(|(_, pgid)| Target::Group(*pgid)).collect();
    targets.extend(pids.into_iter().map(Target::Process));
    outlived.stopped = stop::processes(&stop::Live, &targets, stop::GRACE);
    close_empty(conn, &tethers)?;
    match docker::remove(&docker::Cli, &containers) {
        Ok(removed) => {
            outlived.notes.extend(removed.why.map(|why| Note::new(Source::Docker, why)));
            outlived.containers = removed.containers;
        }
        Err(error) => outlived.notes.push(Note::new(Source::Docker, error.to_string())),
    }
    Ok(outlived)
}

fn absent_tethers(conn: &Connection) -> Result<Vec<(SessionId, u32)>> {
    let mut found = Vec::new();
    for environment in environments::list_by_state(conn, EnvState::Absent)? {
        for session in sessions::list_open_tethers(conn, environment.id)? {
            if let Some(pgid) = session.pgid {
                found.push((session.id, pgid));
            }
        }
    }
    Ok(found)
}

fn close_empty(conn: &Connection, tethers: &[(SessionId, u32)]) -> Result<()> {
    let now = Timestamp::now();
    for (session, pgid) in tethers {
        if stop::Live.alive(Target::Group(*pgid)) {
            continue;
        }
        sessions::end(conn, *session, now)?;
    }
    Ok(())
}

fn seen(
    gone: &[UnitId],
    vacated: &[PathBuf],
    notes: &mut Vec<Note>,
) -> (Vec<u32>, Vec<Standing>, Vec<String>) {
    let mut pids = Vec::new();
    let mut standing = Vec::new();
    match Processes::scan(&crate::runtime::processes::Live) {
        Ok(running) => {
            notes.extend(crate::runtime::attribute::withheld(&running));
            let spared = stop::spared();
            for process in running {
                if names_a_gone_unit(&process, gone) {
                    pids.push(process.pid);
                } else if stands_in(&process, vacated) && !spared.contains(&process.pid) {
                    standing.push(Standing::new(process.pid, process.command.clone()));
                }
            }
        }
        Err(error) => notes.push(Note::new(Source::Environment, error.to_string())),
    }
    let containers = match docker::survey(&docker::Cli) {
        Ok(docker::Survey::Ran(containers)) => labelled(containers, gone),
        Ok(docker::Survey::Unavailable { why }) => {
            notes.push(Note::new(Source::Docker, why));
            Vec::new()
        }
        Err(error) => {
            notes.push(Note::new(Source::Docker, error.to_string()));
            Vec::new()
        }
    };
    (pids, standing, containers)
}

fn vacated(conn: &Connection) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for environment in environments::list_by_state(conn, EnvState::Absent)? {
        paths.push(crate::paths::resolve(&environment.home));
    }
    for entry in trash::list(conn)? {
        paths.push(crate::paths::resolve(&entry.path));
    }
    Ok(paths)
}

fn stands_in(process: &Running, vacated: &[PathBuf]) -> bool {
    process.cwd.as_deref().is_some_and(|cwd| vacated.iter().any(|vacated| cwd.starts_with(vacated)))
}

fn absent_units(conn: &Connection) -> Result<Vec<UnitId>> {
    let mut gone = Vec::new();
    for unit in environments::list_by_state(conn, EnvState::Absent)? {
        let live = environments::list_for_unit(conn, unit.unit_id)?
            .iter()
            .any(|row| row.state != EnvState::Absent);
        if !live && units::get(conn, unit.unit_id)?.is_some() && !gone.contains(&unit.unit_id) {
            gone.push(unit.unit_id);
        }
    }
    Ok(gone)
}

fn names_a_gone_unit(process: &Running, gone: &[UnitId]) -> bool {
    process
        .var(crate::env::vars::ID)
        .and_then(|id| UnitId::parse(id).ok())
        .is_some_and(|id| gone.contains(&id))
}

fn labelled(containers: Vec<docker::Container>, gone: &[UnitId]) -> Vec<String> {
    containers
        .into_iter()
        .filter(|container| {
            container
                .label(UNIT_LABEL)
                .and_then(|id| UnitId::parse(id).ok())
                .is_some_and(|id| gone.contains(&id))
        })
        .map(|container| container.name)
        .collect()
}

fn release_lapsed(
    conn: &Connection,
    now: Timestamp,
    leftovers: &mut Vec<Leftover>,
) -> Result<Vec<String>> {
    let mut released = Vec::new();
    for lease in leases::list_expired(conn, now)? {
        if leases::release(conn, &lease.resource, lease.environment_id)? {
            released.push(lease.resource.to_string());
        } else {
            leftovers.push(Leftover::new("lease", lease.resource.to_string()));
        }
    }
    Ok(released)
}

fn remove(path: &Path) -> Result<()> {
    remove_tree(path)
}

fn size_of(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            total += size_of(&entry.path());
        } else if kind.is_file() {
            total += entry.metadata().map_or(0, |data| data.len());
        }
    }
    total
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{remove, size_of};

    #[test]
    fn a_directory_reads_as_the_sum_of_what_is_under_it() {
        let root = tempfile::TempDir::new().unwrap();
        std::fs::write(root.path().join("a"), [0_u8; 100]).unwrap();
        std::fs::create_dir(root.path().join("d")).unwrap();
        std::fs::write(root.path().join("d").join("b"), [0_u8; 23]).unwrap();
        assert_eq!(size_of(root.path()), 123);
    }

    #[test]
    fn what_is_not_there_reads_as_nothing_and_removes_without_complaint() {
        let root = tempfile::TempDir::new().unwrap();
        let missing = root.path().join("never");
        assert_eq!(size_of(&missing), 0);
        remove(&missing).unwrap();
    }
}
