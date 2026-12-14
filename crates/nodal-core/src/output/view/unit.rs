//! The units of a project: the list `nodal ls` prints, and one unit in full.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::doctor::size::Bytes;
use crate::git::integration::{Divergence, Integration};
use crate::model::{
    ActorName, BranchName, EnvId, EnvState, Environment, Epistemic, Event, FingerprintPart,
    HostName, Lock, Needs, Objective, OperationState, Ports, ProjectName, Slug, Timestamp, Unit,
    UnitId, UnitStatus, Version,
};
use crate::output::Render;
use crate::output::human::{self, Block, Doc, Field, NONE, Table};
use crate::output::view::event;
use crate::output::view::verdict::{RowKind, WorktreeRow};
use crate::substrate::tools::Pinned;

/// How current a unit's environment is against the project it came from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "parts")]
pub enum Freshness {
    /// Not computed for this answer.
    #[default]
    Unknown,
    /// Every fingerprint part matches the project.
    Fresh,
    /// These parts of the fingerprint moved under the unit.
    Stale(Vec<FingerprintPart>),
}

/// How a branch stands against its upstream on a remote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
    /// The upstream ref, as Git names it.
    pub upstream: String,
    /// Commits to push, and commits to pull.
    pub divergence: Divergence,
}

/// What Git says about the unit's branch, at the moment it was asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkTree {
    /// Paths changed in the working tree and not staged.
    pub dirty: u32,
    /// Paths staged and not committed.
    pub staged: u32,
    /// Paths Git does not track and no ignore rule covers.
    pub untracked: u32,
    /// Whether HEAD names a commit rather than a branch.
    pub detached: bool,
    /// The revision the work merges into, as it was named.
    pub base: String,
    /// How far the branch has moved from that revision.
    pub main: Divergence,
    /// What merging the branch into that revision would do.
    pub integration: Integration,
    /// How the branch stands against its upstream, when it has one.
    pub remote: Option<Remote>,
}

impl WorkTree {
    /// Paths that carry work a commit would capture.
    #[must_use]
    pub const fn uncommitted(&self) -> u32 {
        self.dirty + self.staged + self.untracked
    }
}

/// The actors attached to a unit's home right now, counted by the tool each one is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSessions {
    /// What the tool is called.
    pub tool: ActorName,
    /// How many of its processes are in the unit's home.
    pub count: u32,
}

/// What became of the process that took a hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HolderState {
    /// The process that took the hold is in this host's process table.
    Live,
    /// It is not there. The hold stands until it lapses, and the work in the home is
    /// whatever that session left.
    Gone,
    /// Nothing here can say, and [`Unknowable`] says what stopped the reading. This is
    /// not "gone": a reading that could not be taken proves nothing.
    Unknown {
        /// What stopped the reading.
        why: Unknowable,
    },
}

/// Why liveness could not be read for a hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unknowable {
    /// The hold was taken on another machine, where a process identifier of this one
    /// means nothing.
    AnotherHost,
    /// The row records no process. A row written before locks carried one, or a hold
    /// taken by something that did not say.
    NoPid,
    /// This host publishes no process table this account may read.
    NoProcessTable,
    /// A process carries the identifier, and one of the two sides is undated: the row
    /// records no start instant, or this host would not date what it found. The
    /// holder's process and a later one wearing its number read the same, so the
    /// reading resolves no identity and proves nothing.
    Undated,
}

impl Unknowable {
    /// Why the reading could not be taken, in one clause.
    #[must_use]
    pub const fn why(self) -> &'static str {
        match self {
            Self::AnotherHost => "the hold was taken on another machine",
            Self::NoPid => "the lock row records no process",
            Self::NoProcessTable => "this host has no process table to read",
            Self::Undated => "the process found at that identifier is not dated on both sides",
        }
    }
}

impl HolderState {
    /// The word a report puts between the actor and the clock.
    #[must_use]
    pub const fn verb(&self) -> &'static str {
        match self {
            Self::Live | Self::Unknown { .. } => "holds",
            Self::Gone => "gone,",
        }
    }
}

/// The actor holding the write on a unit, as a report shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    /// Who holds it. A row that records no actor holds nobody, so it never becomes a
    /// holder and this is never absent.
    pub actor: ActorName,
    /// The host the hold was taken from.
    pub host: HostName,
    /// The process that took it. Recorded so a person can look; nothing signals it.
    pub pid: Option<u32>,
    /// Whether that process is still on this host, when this host can say.
    #[serde(flatten)]
    pub state: HolderState,
    /// When the hold began.
    pub taken_at: Timestamp,
    /// When an entry last touched the home, which the idle window runs from.
    pub refreshed_at: Timestamp,
    /// When the hold lapses: the earlier of the absolute expiry and the end of the idle
    /// window, because either one releases it.
    pub expires_at: Timestamp,
    /// Whether a process of the holder's actor is still standing in the home although
    /// the process that took the hold has gone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orphan: bool,
}

impl Holder {
    /// The holder of a lock, with the project's idle window applied to its clock.
    #[must_use]
    pub fn from_lock(lock: &Lock, idle_hours: u32, state: HolderState) -> Option<Self> {
        let idle =
            Timestamp::from_unix_seconds(lock.idle_deadline(idle_hours)).unwrap_or(lock.expires_at);
        Some(Self {
            actor: lock.actor.as_ref()?.name.clone(),
            host: lock.host.clone(),
            pid: lock.pid(),
            state,
            taken_at: lock.taken_at,
            refreshed_at: lock.refreshed_at,
            expires_at: lock.expires_at.min(idle),
            orphan: false,
        })
    }
}

/// A process seen running against the unit's environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// The command, as short as it can be while still being recognisable.
    pub command: String,
    /// The port it is listening on, when one was attributed to it.
    pub port: Option<u16>,
}

/// The unit's environment, reduced to what a list or a detail shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvLine {
    /// Identity of the environment.
    pub id: EnvId,
    /// Where it is on disk.
    pub home: PathBuf,
    /// Whether it exists, is stopped or is running.
    pub state: EnvState,
    /// Whether Nodal created the home, or adopted a checkout it must never reclaim.
    pub managed: bool,
    /// What the home occupies, or why nothing measured it.
    pub disk: Disk,
    /// The ports allocated to it.
    pub ports: Ports,
    /// Processes attributed to it.
    pub running: Vec<Running>,
    /// The Nodal that made this home, as its own manifest records it. `None` when the
    /// manifest cannot be read, which is what a home made before homes recorded one,
    /// and a home whose manifest has gone, both look like.
    #[serde(default)]
    pub made_by: Option<Version>,
}

impl EnvLine {
    /// The parts of an environment row a list shows, with nothing measured yet.
    #[must_use]
    pub fn from_environment(environment: &Environment) -> Self {
        Self {
            id: environment.id,
            home: environment.home.clone(),
            state: environment.state,
            managed: environment.managed,
            disk: Disk::unmeasured(environment.state),
            ports: environment.ports.clone(),
            running: Vec::new(),
            made_by: made_by(&environment.home),
        }
    }
}

fn made_by(home: &std::path::Path) -> Option<Version> {
    crate::env::files::read_manifest(home).ok().map(|manifest| manifest.binary_version)
}

/// What a home occupies, or why the figure is not there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Disk {
    /// What a walk of the home found.
    Measured {
        /// The figure, with what is not known about it.
        #[serde(flatten)]
        bytes: Bytes,
    },
    /// Nothing walked it, and this is why.
    Unmeasured {
        /// What stopped the reading.
        why: Unmeasured,
    },
}

/// Why a home was not measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unmeasured {
    /// The reader did not ask for one. A list does not walk a home.
    NotAsked,
    /// There is no home on the disk to walk.
    NoHome,
}

impl Unmeasured {
    /// Why the figure is not there, in one clause.
    #[must_use]
    pub const fn why(self) -> &'static str {
        match self {
            Self::NotAsked => "a list does not walk a home; nodal show measures it",
            Self::NoHome => "the unit has no home on this disk",
        }
    }

    /// The same, in the two words a table column has room for.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotAsked => "not measured",
            Self::NoHome => "no home",
        }
    }
}

impl Disk {
    /// The state of a home nothing has measured, which is every home a list reads.
    #[must_use]
    pub const fn unmeasured(state: EnvState) -> Self {
        let why = match state {
            EnvState::Absent => Unmeasured::NoHome,
            EnvState::Stopped | EnvState::Running => Unmeasured::NotAsked,
        };
        Self::Unmeasured { why }
    }

    /// The same home, walked.
    #[must_use]
    pub const fn measured(bytes: Bytes) -> Self {
        Self::Measured { bytes }
    }
}

/// One unit, as a list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitRow {
    /// Identity of the unit.
    pub id: UnitId,
    /// The CLI handle.
    pub slug: Slug,
    /// Where the unit is in its life.
    pub status: UnitStatus,
    /// The branch it owns.
    pub branch: BranchName,
    /// What it is for, when it was stated or recovered.
    pub objective: Option<Objective>,
    /// How that is known: stated by a person or an agent, or observed by an adoption
    /// that recovered it from the records of the session that made the checkout.
    pub objective_epistemic: Option<Epistemic>,
    /// How current its environment is.
    pub freshness: Freshness,
    /// Why this unit needs a person, ranked ([`Needs`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Needs>,
    /// What Git says about the branch, when it was asked.
    pub work: Option<WorkTree>,
    /// Its environment, when it has one.
    pub environment: Option<EnvLine>,
    /// When the unit was created, which its age is measured from.
    pub created_at: Timestamp,
    /// Who holds the write on it, when anybody does.
    #[serde(default)]
    pub holder: Option<Holder>,
    /// Who is attached to it right now, by tool.
    pub sessions: Vec<ToolSessions>,
    /// When something was last seen happening in it.
    pub last_active: Option<Timestamp>,
}

impl UnitRow {
    /// A row for a unit with nothing computed about it yet.
    #[must_use]
    pub fn from_unit(unit: &Unit) -> Self {
        Self {
            id: unit.id,
            slug: unit.slug.clone(),
            status: unit.status,
            branch: unit.branch.clone(),
            objective: unit.objective.clone(),
            objective_epistemic: unit.objective_epistemic,
            freshness: Freshness::Unknown,
            needs: None,
            work: None,
            environment: None,
            created_at: unit.created_at,
            holder: None,
            sessions: Vec::new(),
            last_active: None,
        }
    }
}

/// Every unit of a project: what `nodal ls`, and a bare `nodal`, answer with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitList {
    /// The project the units belong to.
    pub project: ProjectName,
    /// The instant the list was taken, which every relative time is measured from.
    pub now: Timestamp,
    /// The units, in the order the producer chose.
    pub units: Vec<UnitRow>,
    /// The worktrees of the project's repository that are not units: folders another
    /// tool made, in the same table as the units and marked as what they are.
    #[serde(default)]
    pub worktrees: Vec<WorktreeRow>,
    /// What a signal could not answer. A note is not a failure: it is the difference
    /// between "nothing is attached" and "I could not see".
    pub notes: Vec<String>,
}

impl UnitList {
    /// Whether the list holds anything but units.
    #[must_use]
    pub fn is_mixed(&self) -> bool {
        !self.worktrees.is_empty()
    }
}

impl Render for UnitList {
    const KIND: &'static str = "unit list";

    fn doc(&self) -> Doc {
        let mut doc = Doc::new();
        if self.units.is_empty() && self.worktrees.is_empty() {
            doc.push(Block::line(format!("{}: no units yet", self.project)));
        } else {
            doc.push(Block::table(list_table(self)));
        }
        for note in &self.notes {
            doc.push(Block::line(note.clone()));
        }
        doc
    }
}

/// One commit of a home that Nodal made before it changed something, as a report lists
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// The ref the commit is on.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The commit itself.
    pub commit: String,
    /// When it was taken.
    pub taken_at: Timestamp,
    /// What took it.
    #[serde(flatten)]
    pub taken_by: Taker,
}

/// What wrote a snapshot ref.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "taken_by", rename_all = "snake_case")]
pub enum Taker {
    /// The runner, before one operation's first step.
    Operation {
        /// The run, as the journal identifies it.
        operation: String,
        /// Which operation it was, as the journal recorded it. `None` where the row is
        /// no longer there: the ref outlives the registry row it was named after.
        op: Option<String>,
        /// How that run ended. A record of a run that rolled back is still a record of
        /// the home, and it says which it is rather than leaving a reader to assume the
        /// operation happened. `None` where the journal no longer holds the row.
        outcome: Option<OperationState>,
    },
    /// The work-in-progress ref `nodal done` and a forced reclaim write.
    WorkInProgress,
    /// The branch as it stood before a merge squashed it.
    PreMerge,
    /// A ref of the unit's namespace that is not one of Nodal's snapshots: the copies a
    /// home takes of the checkout's branches, and the ref a merge fetches its target on.
    Other,
}

/// One unit in full: what `nodal show` answers with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitDetail {
    /// The instant the answer was taken.
    pub now: Timestamp,
    /// The unit itself.
    pub unit: UnitRow,
    /// What Nodal recorded of the home before it changed it, oldest first.
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    /// What has happened in it, most recent last.
    pub history: Vec<Event>,
    /// Every tool the project pins, with what this host answered about it.
    #[serde(default)]
    pub toolchain: Vec<Pinned>,
}

impl Render for UnitDetail {
    const KIND: &'static str = "unit";

    fn doc(&self) -> Doc {
        let mut fields = detail_fields(&self.unit, self.now);
        fields.extend(toolchain_fields(&self.toolchain));
        let mut doc = Doc::from_iter([Block::fields(fields)]);
        if !self.snapshots.is_empty() {
            doc.push(Block::blank());
            doc.push(Block::table(snapshot_table(&self.snapshots, self.now)));
        }
        if !self.history.is_empty() {
            doc.push(Block::blank());
            doc.push(Block::table(event::table(&self.history, self.now)));
        }
        doc
    }
}

const SNAPSHOT_COLUMNS: [&str; 3] = ["taken", "what it records", "ref"];

fn snapshot_table(snapshots: &[Snapshot], now: Timestamp) -> Table {
    let mut table = Table::new(&SNAPSHOT_COLUMNS);
    for snapshot in snapshots {
        table.push(vec![
            human::since(now, snapshot.taken_at),
            taker_cell(&snapshot.taken_by),
            snapshot.reference.clone(),
        ]);
    }
    table
}

const fn ended(state: OperationState) -> Option<&'static str> {
    match state {
        OperationState::Committed => None,
        OperationState::Running => Some("still running"),
        OperationState::RolledBack => Some("rolled back"),
        OperationState::Failed => Some("failed"),
    }
}

fn taker_cell(taker: &Taker) -> String {
    match taker {
        Taker::Operation { op, outcome, .. } => {
            let named = op.as_ref().map_or_else(
                || String::from("the home before an operation"),
                |kind| format!("the home before {kind}"),
            );
            match outcome.and_then(ended) {
                Some(said) => format!("{named} ({said})"),
                None => named,
            }
        }
        Taker::WorkInProgress => String::from("the home, work in progress"),
        Taker::PreMerge => String::from("the branch before a squash"),
        Taker::Other => String::from("a ref of this unit"),
    }
}

const LIST_COLUMNS: [&str; 9] =
    ["unit", "needs", "state", "branch", "main", "remote", "who", "age", "objective"];

const MIXED_COLUMNS: [&str; 10] =
    ["kind", "name", "needs", "state", "branch", "main", "remote", "who", "age", "objective"];

pub(crate) fn list_table(list: &UnitList) -> Table {
    let mixed = list.is_mixed();
    let mut table = Table::new(if mixed { &MIXED_COLUMNS[..] } else { &LIST_COLUMNS[..] });
    for unit in &list.units {
        let mut cells = vec![
            unit.slug.to_string(),
            unit.needs.map_or(NONE, Needs::label).to_owned(),
            state_cell(unit),
            branch_cell(unit),
            main_cell(unit),
            remote_cell(unit),
            who_cell(unit, list.now),
            human::span(list.now, unit.created_at),
            objective_cell(unit),
        ];
        if mixed {
            cells.insert(0, RowKind::Unit.label().to_owned());
        }
        table.push(cells);
    }
    for found in &list.worktrees {
        table.push(worktree_cells(found, list.now));
    }
    table
}

fn worktree_cells(found: &WorktreeRow, now: Timestamp) -> Vec<String> {
    let branch = found.branch.clone().unwrap_or_else(|| String::from("detached"));
    let dirty =
        if found.uncommitted > 0 { format!(" *{}", found.uncommitted) } else { String::new() };
    let unpushed = match found.unpushed {
        Some(0) => String::from(NONE),
        Some(kept) => format!("^{kept}"),
        None => String::from("^?"),
    };
    vec![
        RowKind::Worktree.label().to_owned(),
        found.name.clone(),
        String::from(NONE),
        found.note.clone().unwrap_or_else(|| String::from(NONE)),
        format!("{branch}{dirty}"),
        found.done.label(),
        unpushed,
        String::from(NONE),
        found.age_cell(now),
        found.for_cell(),
    ]
}

fn detail_fields(unit: &UnitRow, now: Timestamp) -> Vec<Field> {
    let mut fields = vec![
        Field::new("unit", format!("{}  ({})", unit.slug, status_label(unit.status))),
        Field::new("objective", objective_cell(unit)),
        Field::new("branch", branch_cell(unit)),
        Field::new("needs", needs_cell(unit)),
        Field::new("freshness", freshness_cell(&unit.freshness)),
    ];
    fields.push(Field::new("main", main_cell(unit)));
    fields.push(Field::new("remote", remote_cell(unit)));
    fields.push(Field::new("who", who_cell(unit, now)));
    if let Some(line) = hold_cell(unit.holder.as_ref()) {
        fields.push(Field::new("hold", line));
    }
    fields.push(Field::new("age", human::span(now, unit.created_at)));
    if let Some(environment) = &unit.environment {
        fields.push(Field::new("home", environment.home.display().to_string()));
        fields.push(Field::new("env", environment_label(environment)));
        fields.push(Field::new("ports", ports_cell(environment)));
        fields.push(Field::new("running", running_cell(unit)));
        fields.push(Field::new("disk", disk_field(environment)));
        fields.push(Field::new(
            "made by",
            environment
                .made_by
                .as_ref()
                .map_or_else(|| String::from(NONE), |version| format!("nodal {version}")),
        ));
    }
    fields.push(Field::new("last", last_cell(unit, now)));
    fields
}

fn toolchain_fields(pinned: &[Pinned]) -> Vec<Field> {
    pinned.iter().map(|one| Field::new("toolchain", one.line())).collect()
}

/// The name a unit's status carries in output. A table, so the words are in one place.
#[must_use]
pub fn status_label(status: UnitStatus) -> &'static str {
    match status {
        UnitStatus::Open => "open",
        UnitStatus::Review => "review",
        UnitStatus::Merged => "merged",
        UnitStatus::Archived => "archived",
    }
}

fn state_label(state: EnvState) -> &'static str {
    match state {
        EnvState::Absent => "absent",
        EnvState::Stopped => "stopped",
        EnvState::Running => "running",
    }
}

fn part_label(part: FingerprintPart) -> &'static str {
    match part {
        FingerprintPart::Toolchain => "toolchain",
        FingerprintPart::Dependencies => "deps",
        FingerprintPart::Schema => "schema",
        FingerprintPart::Services => "services",
        FingerprintPart::Recipe => "recipe",
        FingerprintPart::Generated => "generated",
        FingerprintPart::Secrets => "secrets",
    }
}

fn state_cell(unit: &UnitRow) -> String {
    let status = status_label(unit.status);
    match &unit.freshness {
        Freshness::Stale(_) => format!("{status} · {}", freshness_cell(&unit.freshness)),
        Freshness::Unknown | Freshness::Fresh => status.to_owned(),
    }
}

fn needs_cell(unit: &UnitRow) -> String {
    match unit.needs {
        None => String::from(NONE),
        Some(Needs::Nothing) => Needs::Nothing.label().to_owned(),
        Some(needs) => format!(
            "{} — nodal reclaim {} --check says what a reclaim would take",
            needs.label(),
            unit.slug
        ),
    }
}

fn freshness_cell(freshness: &Freshness) -> String {
    match freshness {
        Freshness::Unknown => String::from(NONE),
        Freshness::Fresh => String::from("fresh"),
        Freshness::Stale(parts) => {
            let named: Vec<&str> = parts.iter().copied().map(part_label).collect();
            format!("stale ({})", named.join(", "))
        }
    }
}

fn branch_cell(unit: &UnitRow) -> String {
    let Some(work) = &unit.work else { return unit.branch.to_string() };
    let name =
        if work.detached { format!("{} (detached)", unit.branch) } else { unit.branch.to_string() };
    format!("{name}{}", marks(&[(work.dirty, '*'), (work.staged, '+'), (work.untracked, '?')]))
}

fn marks(counts: &[(u32, char)]) -> String {
    counts
        .iter()
        .filter(|(count, _)| *count > 0)
        .fold(String::new(), |marks, (count, mark)| marks + &format!(" {mark}{count}"))
}

fn main_cell(unit: &UnitRow) -> String {
    let Some(work) = &unit.work else { return String::from(NONE) };
    let counts = marks(&[(work.main.ahead, '+'), (work.main.behind, '-')]);
    format!("{}{counts}", work.integration.label())
}

fn remote_cell(unit: &UnitRow) -> String {
    let Some(remote) = unit.work.as_ref().and_then(|work| work.remote.as_ref()) else {
        return String::from(NONE);
    };
    let counts = marks(&[(remote.divergence.ahead, '^'), (remote.divergence.behind, 'v')]);
    if counts.is_empty() { String::from("even") } else { counts.trim_start().to_owned() }
}

fn who_cell(unit: &UnitRow, now: Timestamp) -> String {
    let mut named = Vec::new();
    if let Some(holder) = &unit.holder {
        named.push(holds_cell(holder, now));
    }
    named.extend(unit.sessions.iter().map(|each| format!("{} {}", each.tool, each.count)));
    human::join(&named)
}

fn holds_cell(holder: &Holder, now: Timestamp) -> String {
    format!(
        "{} {} {}",
        holder.actor,
        holder.state.verb(),
        left(&holder.state, human::span(holder.expires_at, now))
    )
}

fn hold_cell(holder: Option<&Holder>) -> Option<String> {
    let holder = holder?;
    let named = holder.pid.map_or_else(|| String::from("the process"), |pid| format!("pid {pid}"));
    match &holder.state {
        HolderState::Live => None,
        HolderState::Gone => Some(format!(
            "{named} is not on this host any more; the hold stands until it lapses{}",
            orphan_clause(holder)
        )),
        HolderState::Unknown { why } => Some(format!("liveness not read: {}", why.why())),
    }
}

fn orphan_clause(holder: &Holder) -> String {
    if holder.orphan {
        format!("; an orphan of {} stands in the home", holder.actor)
    } else {
        String::new()
    }
}

fn left(state: &HolderState, span: String) -> String {
    match state {
        HolderState::Live | HolderState::Unknown { .. } => span,
        HolderState::Gone => format!("{span} left"),
    }
}

fn measured_cell(bytes: &Bytes) -> String {
    let floor = if bytes.complete { "" } else { "at least " };
    format!("{floor}{} apparent", human::bytes(bytes.apparent))
}

fn disk_field(environment: &EnvLine) -> String {
    match &environment.disk {
        Disk::Measured { bytes } => {
            format!("{}{}{}", measured_cell(bytes), human::JOIN, bytes.exclusive_unknown)
        }
        Disk::Unmeasured { why } => format!("{}: {}", why.label(), why.why()),
    }
}

fn running_cell(unit: &UnitRow) -> String {
    let Some(environment) = &unit.environment else { return String::from(NONE) };
    let named: Vec<String> = environment
        .running
        .iter()
        .map(|process| match process.port {
            Some(port) => format!("{} :{port}", process.command),
            None => process.command.clone(),
        })
        .collect();
    human::join(&named)
}

pub(crate) fn ports_cell(environment: &EnvLine) -> String {
    let named: Vec<String> =
        environment.ports.0.iter().map(|(name, port)| format!("{name} {port}")).collect();
    human::join(&named)
}

fn environment_label(environment: &EnvLine) -> String {
    let owned = if environment.managed { "managed" } else { "unmanaged: never reclaimed" };
    format!("{} · {owned}", state_label(environment.state))
}

pub(crate) fn objective_cell(unit: &UnitRow) -> String {
    let Some(objective) = &unit.objective else { return String::from(NONE) };
    match unit.objective_epistemic {
        Some(Epistemic::Observed) => format!("{objective} (recovered)"),
        Some(Epistemic::Stated) | None => objective.to_string(),
    }
}

fn last_cell(unit: &UnitRow, now: Timestamp) -> String {
    unit.last_active.map_or_else(|| String::from(NONE), |at| human::since(now, at))
}
