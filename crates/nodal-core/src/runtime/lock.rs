//! One writer per home: taking the write on a unit, refreshing it, and handing it over.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;

use crate::model::{Actor, EventKind, HostName, Lock, Project, Recipe, Timestamp, Unit, UnitId};
use crate::output::view::{HolderState, Unknowable};
use crate::runtime::processes::{Presence, Processes};
use crate::store::{events, locks};
use crate::{Error, Result};

const ABSOLUTE_WINDOWS: u32 = 2;

/// What entering a home did to its lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entered {
    /// The lock was free, or had lapsed, and this actor now holds it.
    Took,
    /// This actor already held it, and the idle window starts again.
    Refreshed,
    /// Another actor held it and `--take` moved it here.
    TakenOver,
}

/// Take or refresh the write on `unit` for the actor running now.
///
/// # Errors
/// [`Error::UnitLocked`] when another actor holds the unit and `take` is false,
/// [`Error::Store`] when the registry could not be read or written, and
/// [`Error::Actor`] when this process cannot say who it is.
pub fn enter(
    conn: &Connection,
    unit: &Unit,
    project: &Project,
    take: bool,
    now: Timestamp,
) -> Result<Entered> {
    let entry = Entry {
        actor: crate::runtime::actor::current()?,
        host: HostName::current(),
        session: crate::runtime::processes::current_session(),
        take,
        now,
        idle_hours: idle_hours(&project.root),
    };
    let held = locks::get(conn, unit.id)?;
    let Some(holder) = held.as_ref().filter(|held| held.holds_anyone(now, entry.idle_hours)) else {
        let mine = entry.claim(unit.id);
        if locks::take(conn, &mine, now, mine.idle_deadline(entry.idle_hours))? {
            if let Some(lapsed) = held.as_ref().filter(|held| held.actor.is_some()) {
                record_hand_off(conn, unit.id, lapsed, &entry, Moved::LeaseExpired)?;
            }
            return Ok(Entered::Took);
        }
        let Some(won) = locks::get(conn, unit.id)? else {
            return Err(Error::StoreMissingRow { table: "lock", id: unit.id.to_string() });
        };
        return settle(conn, unit, &won, &entry);
    };
    settle(conn, unit, holder, &entry)
}

struct Entry {
    /// Who is entering.
    actor: Actor,
    /// The host they are entering from.
    host: HostName,
    /// The POSIX session this process is in, `None` where the host will not say.
    session: Option<u32>,
    /// Whether `--take` was given.
    take: bool,
    /// The instant of the entry.
    now: Timestamp,
    /// The project's idle window.
    idle_hours: u32,
}

impl Entry {
    fn claim(&self, unit: UnitId) -> Lock {
        Lock {
            unit_id: unit,
            host: self.host.clone(),
            actor: Some(self.actor.clone()),
            process: Some(crate::runtime::processes::current_process()),
            session: self.session,
            taken_at: self.now,
            refreshed_at: self.now,
            expires_at: absolute_expiry(self.now, self.idle_hours),
        }
    }
}

/// What the record says about the lineage a re-entry comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lineage {
    /// The hold was taken from this session. The same worker, entering again.
    Same,
    /// Another session of the same actor, and it is still there: a second holder.
    Second,
    /// The whole table was read and no process is in the recorded session. The holder is
    /// proven dead, and this is the only answer that lets a hold go.
    Gone,
    /// Nothing states a lineage, or the reading could not be taken. Never "it is gone".
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// The table was read all the way through and no process is in the lineage the hold
    /// was taken from. The holder is proven dead.
    ProvenDead,
    /// Neither clock kept it: the idle window ran out with nobody entering the home, or
    /// the absolute expiry a bundle carried has passed. Nothing was read about anybody.
    LeaseExpired,
    /// A person asked, with `--take`.
    Asked,
}

impl Moved {
    const fn why(self) -> &'static str {
        match self {
            Self::ProvenDead => "the previous holder was proven gone from this host",
            Self::LeaseExpired => "the previous holder's lease had expired",
            Self::Asked => "asked for",
        }
    }
}

/// Which of the four a holder, this process and a reading of the table make.
#[must_use]
pub fn lineage(holder: &Lock, here: Option<u32>, session_holds_a_process: Option<bool>) -> Lineage {
    if holder.was_taken_from(here) {
        return Lineage::Same;
    }
    match (holder.session, here, session_holds_a_process) {
        (Some(_), Some(_), Some(true)) => Lineage::Second,
        (Some(_), Some(_), Some(false)) => Lineage::Gone,
        _ => Lineage::Unreadable,
    }
}

fn reading_of(holder: &Lock, here: Option<u32>) -> Option<bool> {
    if holder.was_taken_from(here) {
        return None;
    }
    let (Some(recorded), Some(_)) = (holder.session, here) else { return None };
    crate::runtime::processes::session_is_live(recorded)
}

fn settle(conn: &Connection, unit: &Unit, holder: &Lock, entry: &Entry) -> Result<Entered> {
    if holder.is_held_by(&entry.actor, &entry.host) {
        match lineage(holder, entry.session, reading_of(holder, entry.session)) {
            Lineage::Same | Lineage::Unreadable => {
                let mine = Lock {
                    session: holder.session.or(entry.session),
                    ..entry.claim(holder.unit_id)
                };
                if locks::take(conn, &mine, entry.now, holder.idle_deadline(entry.idle_hours))? {
                    return Ok(Entered::Refreshed);
                }
                return contested(conn, unit, entry);
            }
            Lineage::Gone => return take_over(conn, unit, holder, entry, Moved::ProvenDead),
            Lineage::Second => {}
        }
    }
    if !entry.take {
        return Err(refusal(unit, holder, entry));
    }
    take_over(conn, unit, holder, entry, Moved::Asked)
}

fn contested(conn: &Connection, unit: &Unit, entry: &Entry) -> Result<Entered> {
    let Some(won) = locks::get(conn, unit.id)? else {
        return Err(Error::StoreMissingRow { table: "lock", id: unit.id.to_string() });
    };
    if !entry.take {
        return Err(refusal(unit, &won, entry));
    }
    take_over(conn, unit, &won, entry, Moved::Asked)
}

fn take_over(
    conn: &Connection,
    unit: &Unit,
    from: &Lock,
    entry: &Entry,
    why: Moved,
) -> Result<Entered> {
    locks::hand_over(conn, &entry.claim(unit.id))?;
    record_hand_off(conn, unit.id, from, entry, why)?;
    Ok(Entered::TakenOver)
}

/// Record this actor as the writer of a unit whose row is being written right now.
///
/// # Errors
/// [`Error::Store`] when the row could not be written, and [`Error::Actor`] when this
/// process cannot say who it is.
pub fn open(conn: &Connection, unit: UnitId, idle_hours: u32, now: Timestamp) -> Result<()> {
    let mine = Lock {
        unit_id: unit,
        host: HostName::current(),
        actor: Some(crate::runtime::actor::current()?),
        process: Some(crate::runtime::processes::current_process()),
        session: crate::runtime::processes::current_session(),
        taken_at: now,
        refreshed_at: now,
        expires_at: absolute_expiry(now, idle_hours),
    };
    locks::hand_over(conn, &mine)
}

/// Take or refresh the write on the home at `home`, refusing a second actor.
///
/// # Errors
/// As [`enter`].
pub fn claim(
    conn: &Connection,
    home: &Path,
    take: bool,
    now: Timestamp,
) -> Result<Option<Entered>> {
    let Some((unit, project)) = crate::runtime::entry::registered(conn, home)? else {
        return Ok(None);
    };
    enter(conn, &unit, &project, take, now).map(Some)
}

/// Refresh the write on the home at `home`, and refuse nobody.
///
/// # Errors
/// [`Error::Store`] when the registry could not be read or written, and [`Error::Actor`]
/// when this process cannot say who it is.
pub fn touch(conn: &Connection, home: &Path, now: Timestamp) -> Result<Option<Entered>> {
    match claim(conn, home, false, now) {
        Ok(entered) => Ok(entered),
        Err(Error::UnitLocked { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// Give up the write on `unit`, whoever on this host holds it.
///
/// # Errors
/// [`Error::Store`] on a failed statement.
pub fn release(conn: &Connection, unit: UnitId) -> Result<bool> {
    locks::release(conn, unit, &HostName::current())
}

/// Who holds `unit`, once the clock has been applied: `None` when the hold has lapsed.
///
/// # Errors
/// [`Error::Store`] on a failed statement.
pub fn holder(conn: &Connection, unit: &Unit, root: &Path, now: Timestamp) -> Result<Option<Lock>> {
    let idle_hours = idle_hours(root);
    Ok(locks::get(conn, unit.id)?.filter(|held| held.holds_anyone(now, idle_hours)))
}

/// Every lock the registry holds that has not lapsed, for a project whose root is
/// `root`.
///
/// # Errors
/// [`Error::Store`] on a failed statement.
pub fn live(conn: &Connection, root: &Path, now: Timestamp) -> Result<Vec<Lock>> {
    let idle_hours = idle_hours(root);
    Ok(locks::list_all(conn)?
        .into_iter()
        .filter(|held| held.holds_anyone(now, idle_hours))
        .collect())
}

/// What became of the process that took a hold, read and never signalled.
#[must_use]
pub fn liveness(lock: &Lock, here: &HostName, seen: &Seen) -> HolderState {
    if &lock.host != here {
        return HolderState::Unknown { why: Unknowable::AnotherHost };
    }
    let Some(held) = lock.process.as_ref() else {
        return HolderState::Unknown { why: Unknowable::NoPid };
    };
    match seen.of(held.pid) {
        None => HolderState::Unknown { why: Unknowable::NoProcessTable },
        Some(Presence::Gone) => HolderState::Gone,
        Some(Presence::Running { started_at }) => match (started_at, held.started_at) {
            (Some(found), Some(recorded)) if is_the_same_start(found, recorded) => {
                HolderState::Live
            }
            (Some(_), Some(_)) => HolderState::Gone,
            (None, _) | (_, None) => HolderState::Unknown { why: Unknowable::Undated },
        },
    }
}

const PIN_SLACK_SECONDS: i64 = 1;

fn is_the_same_start(found: Timestamp, recorded: Timestamp) -> bool {
    found.unix_seconds().saturating_sub(recorded.unix_seconds()).abs() <= PIN_SLACK_SECONDS
}

/// What one reading of the process table said about the identifiers a caller asked for.
#[derive(Debug, Default)]
pub struct Seen(Option<BTreeMap<u32, Presence>>);

impl Seen {
    /// Read this host's table for these identifiers.
    #[must_use]
    pub fn read(processes: &dyn Processes, pids: &[u32]) -> Self {
        Self(processes.presences(pids).ok())
    }

    #[must_use]
    fn of(&self, pid: u32) -> Option<Presence> {
        self.0.as_ref().map(|seen| seen.get(&pid).copied().unwrap_or(Presence::Gone))
    }
}

/// The idle window a project's recipe asks for, or the default when it does not say.
///
/// # Panics
/// Never.
#[must_use]
pub fn idle_hours(root: &Path) -> u32 {
    crate::recipe::load(root)
        .map_or_else(|_| Recipe::default(), |effective| effective.recipe)
        .lock_idle_hours()
}

fn absolute_expiry(now: Timestamp, idle_hours: u32) -> Timestamp {
    let ahead = i64::from(idle_hours.saturating_mul(ABSOLUTE_WINDOWS)).saturating_mul(3_600);
    Timestamp::from_unix_seconds(now.unix_seconds().saturating_add(ahead)).unwrap_or(now)
}

fn refusal(unit: &Unit, held: &Lock, entry: &Entry) -> Error {
    Error::UnitLocked {
        slug: unit.slug.to_string().into_boxed_str(),
        actor: held
            .actor
            .as_ref()
            .map_or_else(String::new, |actor| actor.name.to_string())
            .into_boxed_str(),
        host: held.host.to_string().into_boxed_str(),
        since: crate::output::human::span(entry.now, held.taken_at).into_boxed_str(),
        hold: hold_line(held, entry).into_boxed_str(),
    }
}

fn hold_line(held: &Lock, entry: &Entry) -> String {
    if held.is_held_by(&entry.actor, &entry.host) {
        let named = held.session.map_or_else(String::new, |sid| format!(" session {sid}"));
        return format!(
            " That is a second process of the same name: the hold belongs to{named}, \
             and this command is in another one."
        );
    }
    let pids: Vec<u32> = held.pid().into_iter().collect();
    let seen = Seen::read(&crate::runtime::processes::Live, &pids);
    match liveness(held, &HostName::current(), &seen) {
        HolderState::Gone => {
            let named = held.process.as_ref().map_or_else(
                || String::from("the process"),
                |process| format!("pid {}", process.pid),
            );
            format!(
                " {named} that took it is gone from this host; nodal show says whether \
                 anything of that actor is still in the home."
            )
        }
        HolderState::Live | HolderState::Unknown { .. } => String::new(),
    }
}

fn moves_the_hold(from: &Lock, entry: &Entry) -> bool {
    if !from.is_held_by(&entry.actor, &entry.host) {
        return true;
    }
    matches!((from.session, entry.session), (Some(recorded), Some(here)) if recorded != here)
}

fn record_hand_off(
    conn: &Connection,
    unit: UnitId,
    from: &Lock,
    entry: &Entry,
    why: Moved,
) -> Result<()> {
    if !moves_the_hold(from, entry) {
        return Ok(());
    }
    let was = from.actor.as_ref().map_or_else(String::new, |actor| actor.name.to_string());
    let to = &entry.actor;
    let why = why.why();
    events::note(
        conn,
        (unit, None),
        EventKind::Handoff,
        format!("write lock taken from {was} by {}: {why}", to.name),
        &[
            ("from", was.clone()),
            ("to", to.name.to_string()),
            ("host", entry.host.to_string()),
            ("why", why.to_string()),
        ],
    )
}
