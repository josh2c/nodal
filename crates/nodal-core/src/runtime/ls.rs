//! The list of a project's units: what `nodal ls`, and a bare `nodal`, answer with.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rusqlite::Connection;

use crate::Result;
use crate::context::survey::{self, Snapshot, Work};
use crate::doctor::unique;
use crate::git::Integration;
use crate::lifecycle::{assess, witness};
use crate::model::{ActorName, EnvId, HostName, Lock, Needs, Project, Timestamp, UnitId};
use crate::output::notice::{self, Notice};
use crate::output::view::{
    EnvLine, Holder, HolderState, ToolSessions, UnitList, UnitRow, WorkTree,
};
use crate::paths;
use crate::runtime::attribute::{Note, Source};
use crate::runtime::processes::{Processes, Running};
use crate::runtime::{attribute, sessions, stop};
use crate::store::sessions as session_rows;

/// Every unit of a project, with what Git and the process table say about each.
///
/// # Errors
/// [`crate::Error::Store`] when the registry could not be read.
pub fn list(
    conn: &Connection,
    processes: &dyn Processes,
    project: &Project,
    now: Timestamp,
) -> Result<UnitList> {
    let surveyed = survey::project(conn, project)?;
    let held = crate::runtime::lock::live(conn, &project.root, now)?;
    let idle_hours = crate::runtime::lock::idle_hours(&project.root);
    let held = Held::of(conn, &held, idle_hours, processes)?;
    Ok(rows(&surveyed, processes, project, &held, now))
}

/// The writers of a project's units, by unit, with the project's idle window applied.
#[derive(Debug, Default)]
pub struct Held {
    /// Who holds each unit.
    holders: BTreeMap<UnitId, Holder>,
    /// The process groups the registry recorded for each materialisation, from its open
    /// session rows.
    groups: BTreeMap<EnvId, Vec<u32>>,
}

impl Held {
    /// The holders of these locks, with the groups the registry recorded beside them.
    ///
    /// # Errors
    /// [`crate::Error::Store`] when the open session rows could not be read.
    pub fn of(
        conn: &Connection,
        locks: &[Lock],
        idle_hours: u32,
        processes: &dyn Processes,
    ) -> Result<Self> {
        let here = HostName::current();
        let pids: Vec<u32> = locks.iter().filter_map(Lock::pid).collect();
        let seen = crate::runtime::lock::Seen::read(processes, &pids);
        let mut groups: BTreeMap<EnvId, Vec<u32>> = BTreeMap::new();
        for session in session_rows::list_open_all(conn)? {
            if let Some(pgid) = session.pgid {
                groups.entry(session.environment_id).or_default().push(pgid);
            }
        }
        Ok(Self {
            holders: locks
                .iter()
                .filter_map(|lock| {
                    let state = crate::runtime::lock::liveness(lock, &here, &seen);
                    Some((lock.unit_id, Holder::from_lock(lock, idle_hours, state)?))
                })
                .collect(),
            groups,
        })
    }

    /// Who holds one unit, `None` when nobody does.
    #[must_use]
    pub fn of_unit(&self, unit: UnitId) -> Option<Holder> {
        self.holders.get(&unit).cloned()
    }

    fn of_environment(&self, environment: EnvId) -> &[u32] {
        self.groups.get(&environment).map_or(&[], Vec::as_slice)
    }
}

/// The same list, built from a survey the caller has already taken.
#[must_use]
pub fn rows(
    surveyed: &[Snapshot],
    processes: &dyn Processes,
    project: &Project,
    held: &Held,
    now: Timestamp,
) -> UnitList {
    let mut notices = Vec::new();
    let homes: Vec<Placed<'_>> = surveyed
        .iter()
        .filter_map(|subject| {
            let environment = subject.home.as_ref()?;
            Some(Placed::new(
                subject.unit.id,
                &environment.home,
                held.of_environment(environment.id),
            ))
        })
        .collect();
    let seen = scan(processes, &homes, &mut notices);
    let remote =
        Reading { exists: project.remote_url.is_some(), heard: unique::heard(&project.root) };
    let mut units = Vec::new();
    for subject in surveyed {
        notices.extend(
            subject.notes.iter().map(|cause| Notice::about(subject.unit.slug.to_string(), cause)),
        );
        units.push(row(subject, &seen, held, remote));
    }
    order(&mut units);
    let notes = notice::collapse(&notices, "units");
    UnitList { project: project.name.clone(), now, units, worktrees: Vec::new(), notes }
}

/// Put the units a person should look at first at the top.
pub fn order(rows: &mut [UnitRow]) {
    rows.sort_by(|left, right| {
        let key = |row: &UnitRow| {
            let work = row.work.as_ref();
            (
                work.is_some_and(|work| work.integration.is_integrated()),
                std::cmp::Reverse(work.map_or(0, |work| work.main.behind)),
            )
        };
        key(left).cmp(&key(right)).then_with(|| left.slug.as_str().cmp(right.slug.as_str()))
    });
}

fn row(subject: &Snapshot, seen: &Seen, held: &Held, remote: Reading) -> UnitRow {
    let mut row = UnitRow::from_unit(&subject.unit);
    row.holder = held.of_unit(subject.unit.id);
    let Some(environment) = subject.home.as_ref() else { return row };
    row.sessions = seen.attached.of(&environment.home);
    if let Some(holder) = row.holder.as_mut() {
        read_again(holder, &row.sessions);
    }
    row.last_active = Some(environment.last_active);
    row.environment = Some(EnvLine::from_environment(environment));
    row.work = subject.work.as_ref().map(work_tree);
    let reading = Remote {
        exists: remote.exists,
        current: witness::read_since(&paths::resolve(&environment.home), remote.heard),
    };
    row.needs = needs(subject.work.as_ref(), seen.standing(&environment.home), reading);
    row
}

fn read_again(holder: &mut Holder, sessions: &[ToolSessions]) {
    if holder.state != HolderState::Gone {
        return;
    }
    holder.orphan = sessions.iter().any(|seen| seen.tool == holder.actor);
}

#[derive(Debug, Clone, Copy)]
struct Reading {
    /// Whether the project row names a remote.
    exists: bool,
    /// When the project's checkout last heard from it, `None` when nothing says.
    heard: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy)]
struct Remote {
    /// Whether the project has a remote for this machine to be out of date about.
    exists: bool,
    /// Whether anything here read it after this home wrote its own record of it.
    current: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// The table was read, and nothing this unit may not signal stands in the home.
    Clear,
    /// Something Nodal did not start is standing in the home.
    Blocked,
    /// The table could not be read, so whether anything stands there is not known.
    Unread,
}

fn needs(work: Option<&Work>, standing: Standing, remote: Remote) -> Option<Needs> {
    let work = work?;
    if work.dirty + work.staged + work.untracked > 0 {
        return Some(Needs::UniqueLoss);
    }
    match standing {
        Standing::Blocked => return Some(Needs::BlockingRuntime),
        Standing::Unread => return Some(Needs::UnknownEvidence),
        Standing::Clear => {}
    }
    if let Some(loss) = unproved(work, remote) {
        return Some(loss);
    }
    if work.integration == Integration::Conflict || work.divergence.is_behind() {
        return Some(Needs::Diverged);
    }
    if work.integration.is_integrated() || work.divergence.ahead > 0 {
        return Some(Needs::Review);
    }
    Some(Needs::Nothing)
}

fn unproved(work: &Work, remote: Remote) -> Option<Needs> {
    if work.divergence.ahead == 0 {
        return None;
    }
    if !remote.exists {
        return Some(Needs::UniqueLoss);
    }
    if !remote.current {
        return Some(Needs::UnknownEvidence);
    }
    let held = work.remote.as_ref().is_some_and(|upstream| upstream.divergence.ahead == 0);
    (!held).then_some(Needs::UniqueLoss)
}

fn work_tree(work: &Work) -> WorkTree {
    WorkTree {
        dirty: work.dirty,
        staged: work.staged,
        untracked: work.untracked,
        detached: work.detached,
        base: work.base.clone(),
        main: work.divergence,
        integration: work.integration,
        remote: work.remote.clone(),
    }
}

#[derive(Debug, Default)]
struct Attached(BTreeMap<PathBuf, BTreeMap<ActorName, u32>>);

impl Attached {
    fn of(&self, home: &Path) -> Vec<ToolSessions> {
        self.0
            .get(home)
            .map(|counts| {
                counts
                    .iter()
                    .map(|(tool, count)| ToolSessions { tool: tool.clone(), count: *count })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Default)]
struct Seen {
    /// The note a scan that failed left, the one [`assess::unmovable`] reads. When it is
    /// here nothing below is a reading, and its reason is the note under the table.
    unread: Option<Note>,
    /// Who is attached to each home, counted by tool. This is WHO.
    attached: Attached,
    /// The homes something this unit may not signal is standing in.
    bystanders: BTreeSet<PathBuf>,
}

impl Seen {
    fn standing(&self, home: &Path) -> Standing {
        if self.unread.as_ref().is_some_and(|note| note.unread(Source::Environment)) {
            return Standing::Unread;
        }
        if self.bystanders.contains(home) { Standing::Blocked } else { Standing::Clear }
    }
}

struct Placed<'a> {
    /// The unit whose home this is.
    unit: UnitId,
    /// The process groups the registry recorded for it, borrowed from the one reading
    /// the list already took ([`Held::recording`]).
    groups: &'a [u32],
    /// The home, with every link on the way to it followed.
    resolved: PathBuf,
    /// The home, as the registry names it.
    home: PathBuf,
}

impl<'a> Placed<'a> {
    fn new(unit: UnitId, home: &Path, groups: &'a [u32]) -> Self {
        Self { unit, groups, resolved: paths::resolve(home), home: home.to_path_buf() }
    }

    fn own(&self) -> assess::Own<'_> {
        assess::Own::of(self.unit, self.groups)
    }
}

fn scan(processes: &dyn Processes, homes: &[Placed<'_>], notices: &mut Vec<Notice>) -> Seen {
    let running = match processes.scan() {
        Ok(running) => running,
        Err(error) => {
            let note = assess::unread_table(&error);
            notices.push(Notice::general(format!("who: {}", note.why)));
            return Seen { unread: Some(note), ..Seen::default() };
        }
    };
    let mut whys: Vec<String> =
        attribute::withheld(&running).into_iter().map(|note| note.why).collect();
    whys.dedup();
    notices.extend(whys.into_iter().map(|why| Notice::general(format!("who: {why}"))));
    let mut seen = Seen { attached: attached(&running, notices), ..Seen::default() };
    let spared = stop::spared();
    let table = assess::Table::read(&running);
    for placed in homes {
        let placement = std::slice::from_ref(&placed.resolved);
        let (_, standing) = table.sort(placed.own(), placement, &spared, &|_| false);
        if !standing.is_empty() {
            seen.bystanders.insert(placed.home.clone());
        }
    }
    seen
}

fn attached(running: &[Running], notices: &mut Vec<Notice>) -> Attached {
    let derived = match sessions::derive(running) {
        Ok(derived) => derived,
        Err(error) => {
            notices.push(Notice::general(format!("who: {error}")));
            return Attached::default();
        }
    };
    let mut homes: BTreeMap<PathBuf, BTreeMap<ActorName, u32>> = BTreeMap::new();
    for process in derived {
        *homes.entry(process.root).or_default().entry(process.actor.name).or_default() += 1;
    }
    Attached(homes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{Holder, HolderState, Needs, Remote, Standing, ToolSessions, needs, read_again};
    use crate::context::survey::Work;
    use crate::git::{Divergence, Integration};
    use crate::output::view::Remote as Upstream;

    const CURRENT: Remote = Remote { exists: true, current: true };

    const STALE: Remote = Remote { exists: true, current: false };

    fn clean() -> Work {
        Work {
            base: String::from("refs/remotes/origin/main"),
            base_commit: None,
            forked_at: None,
            divergence: Divergence { ahead: 1, behind: 0 },
            integration: Integration::Open,
            dirty: 0,
            staged: 0,
            untracked: 0,
            detached: false,
            remote: Some(Upstream {
                upstream: String::from("origin/nodal/worker-import"),
                divergence: Divergence { ahead: 0, behind: 0 },
            }),
            uncommitted: Vec::new(),
            touched: Vec::new(),
            commits: Vec::new(),
            gained: Vec::new(),
        }
    }

    #[test]
    fn the_most_actionable_reason_is_the_one_reported() {
        let mut work = clean();
        work.dirty = 3;
        work.integration = Integration::Conflict;
        work.divergence.behind = 4;
        assert_eq!(needs(Some(&work), Standing::Blocked, STALE), Some(Needs::UniqueLoss));

        work.dirty = 0;
        assert_eq!(needs(Some(&work), Standing::Blocked, STALE), Some(Needs::BlockingRuntime));
        assert_eq!(needs(Some(&work), Standing::Clear, STALE), Some(Needs::UnknownEvidence));
        assert_eq!(needs(Some(&work), Standing::Clear, CURRENT), Some(Needs::Diverged));
    }

    #[test]
    fn every_kind_of_uncommitted_path_is_possible_unique_loss() {
        for set in [
            |w: &mut Work| w.dirty = 1,
            |w: &mut Work| w.staged = 1,
            |w: &mut Work| {
                w.untracked = 1;
            },
        ] {
            let mut work = clean();
            set(&mut work);
            assert_eq!(needs(Some(&work), Standing::Clear, CURRENT), Some(Needs::UniqueLoss));
        }
    }

    #[test]
    fn an_unread_process_table_is_unknown_and_never_clear() {
        let work = clean();
        assert_eq!(needs(Some(&work), Standing::Unread, CURRENT), Some(Needs::UnknownEvidence));

        let mut quiet = clean();
        quiet.divergence.ahead = 0;
        assert_eq!(needs(Some(&quiet), Standing::Unread, CURRENT), Some(Needs::UnknownEvidence));

        let mut dirty = clean();
        dirty.dirty = 1;
        assert_eq!(needs(Some(&dirty), Standing::Unread, CURRENT), Some(Needs::UniqueLoss));
    }

    #[test]
    fn an_unreadable_remote_is_unknown_only_where_the_unit_has_something_to_lose() {
        let work = clean();
        assert_eq!(needs(Some(&work), Standing::Clear, STALE), Some(Needs::UnknownEvidence));
        assert_eq!(needs(Some(&work), Standing::Clear, CURRENT), Some(Needs::Review));

        let mut nothing_of_its_own = clean();
        nothing_of_its_own.divergence.ahead = 0;
        assert_eq!(needs(Some(&nothing_of_its_own), Standing::Clear, STALE), Some(Needs::Nothing));
    }

    #[test]
    fn a_unit_that_was_never_pushed_is_never_review() {
        let mut never_pushed = clean();
        never_pushed.remote = None;
        assert_eq!(
            needs(Some(&never_pushed), Standing::Clear, STALE),
            Some(Needs::UnknownEvidence)
        );
        assert_eq!(needs(Some(&never_pushed), Standing::Clear, CURRENT), Some(Needs::UniqueLoss));
    }

    #[test]
    fn a_project_with_no_remote_holds_its_commits_and_nothing_else_does() {
        let mut work = clean();
        work.remote = None;
        let no_remote = Remote { exists: false, current: false };
        assert_eq!(needs(Some(&work), Standing::Clear, no_remote), Some(Needs::UniqueLoss));

        let mut quiet = work;
        quiet.divergence.ahead = 0;
        assert_eq!(needs(Some(&quiet), Standing::Clear, no_remote), Some(Needs::Nothing));
    }

    #[test]
    fn an_upstream_the_branch_has_moved_past_is_not_a_copy_of_what_came_after() {
        let mut moved_on = clean();
        moved_on.remote = Some(Upstream {
            upstream: String::from("origin/nodal/worker-import"),
            divergence: Divergence { ahead: 2, behind: 0 },
        });
        assert_eq!(needs(Some(&moved_on), Standing::Clear, CURRENT), Some(Needs::UniqueLoss));

        assert_eq!(needs(Some(&clean()), Standing::Clear, CURRENT), Some(Needs::Review));
    }

    #[test]
    fn integrated_work_reads_as_review_and_a_quiet_unit_as_nothing() {
        let mut integrated = clean();
        integrated.integration = Integration::Integrated(crate::git::integration::Reason::Ancestor);
        integrated.divergence.ahead = 0;
        assert_eq!(needs(Some(&integrated), Standing::Clear, CURRENT), Some(Needs::Review));

        let mut quiet = clean();
        quiet.divergence.ahead = 0;
        assert_eq!(needs(Some(&quiet), Standing::Clear, CURRENT), Some(Needs::Nothing));
    }

    #[test]
    fn a_home_that_could_not_be_read_has_no_ranking_and_is_not_nothing() {
        assert_eq!(needs(None, Standing::Blocked, STALE), None);
        assert_ne!(Needs::Nothing.label(), crate::output::human::NONE);
    }

    fn held(actor: &str, state: HolderState) -> Holder {
        let at = crate::model::Timestamp::from_unix_seconds(1_789_000_000).unwrap();
        Holder {
            actor: crate::model::ActorName::parse(actor).unwrap(),
            host: crate::model::HostName::parse("workshop").unwrap(),
            pid: Some(4_025_274),
            state,
            taken_at: at,
            refreshed_at: at,
            expires_at: at,
            orphan: false,
        }
    }

    fn attached(tool: &str) -> Vec<ToolSessions> {
        vec![ToolSessions { tool: crate::model::ActorName::parse(tool).unwrap(), count: 1 }]
    }

    #[test]
    fn a_killed_holder_that_left_an_orphan_is_gone_and_the_orphan_is_the_second_fact() {
        let mut holder = held("claude-code", HolderState::Gone);
        read_again(&mut holder, &attached("claude-code"));
        assert_eq!(holder.state, HolderState::Gone, "the process that took the hold is gone");
        assert!(holder.orphan, "and something of that actor is still standing in the home");
    }

    #[test]
    fn a_killed_holder_that_left_nothing_is_gone_with_no_second_fact() {
        let mut holder = held("claude-code", HolderState::Gone);
        read_again(&mut holder, &[]);
        assert_eq!(holder.state, HolderState::Gone);
        assert!(!holder.orphan);
    }

    #[test]
    fn another_actor_in_the_home_is_not_this_holders_orphan() {
        let mut holder = held("claude-code", HolderState::Gone);
        read_again(&mut holder, &attached("ada"));
        assert_eq!(holder.state, HolderState::Gone);
        assert!(!holder.orphan);
    }

    #[test]
    fn a_process_carrying_the_units_identifier_does_not_raise_a_gone_holder() {
        let mut holder = held("claude-code", HolderState::Gone);
        read_again(&mut holder, &attached("claude-code"));
        assert_eq!(holder.state, HolderState::Gone, "the orphan is not the holder");
        assert!(holder.orphan);
    }

    #[test]
    fn a_hold_that_could_not_be_read_is_left_exactly_as_it_was() {
        let why = crate::output::view::Unknowable::NoProcessTable;
        let mut holder = held("claude-code", HolderState::Unknown { why });
        read_again(&mut holder, &attached("claude-code"));
        assert_eq!(holder.state, HolderState::Unknown { why });
        assert!(!holder.orphan);
    }
}
