//! The one reading behind every answer about what a reclaim would take away.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::doctor::size::Bytes;
use crate::git::status::{Entry, State, Summary};
use crate::git::{Git, Oid, Reaches};
use crate::lifecycle::complete::{self, Incomplete, Lacking};
use crate::lifecycle::kernel::{self, Evidence, LossSet, Verdict};
use crate::lifecycle::uniqueness::{Finding, SAMPLE, Witness};
use crate::lifecycle::witness::{self, Checkout};
use crate::model::reading::{self, Answered, Reading, Store, Unchecked};
use crate::model::{Holding, Needs, Timestamp, UnitId};
use crate::paths;
use crate::runtime::attribute::{Note, Source, Standing};
use crate::runtime::processes::{self, Processes as _};
use crate::runtime::stop;
use crate::services::docker;
use crate::workspace::prune;

/// The label a unit's containers carry, which is how they are found again.
pub const UNIT_LABEL: &str = "nodal.unit";

/// The unit whose runtime an assessment should attribute.
#[derive(Debug, Clone, Copy)]
pub struct Attribution<'a> {
    /// The unit, the groups the registry recorded for it, and the wrapper each group
    /// hangs off.
    pub own: Own<'a>,
    /// Whether a reclaim would move this home, which is the whole of what decides
    /// whether a bystander blocks.
    pub moves: bool,
}

/// Where one home's work is read from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Work<'a>(
    /// The ref a trash row names, and nothing for every other caller. Every reading walks
    /// every ref the home holds of its own plus `HEAD`; this one name is walked besides,
    /// which is why the default is the reading with no name in it.
    pub Option<&'a str>,
);

const NOT_ITS_OWN: [&str; 2] = ["refs/remotes/", crate::git::refs::NAMESPACE];

struct Scope {
    /// The tips the reading starts from.
    tips: Vec<Oid>,
    /// What the record says was walked.
    walked: Vec<String>,
    /// What the record says was not, and each of those is a reason rather than a gap.
    not_walked: Vec<String>,
}

impl Work<'_> {
    fn resolve(self, git: &Git, refs: &[crate::git::refs::Ref]) -> Scope {
        let mut named = Vec::new();
        let mut tips = Vec::new();
        for reference in refs {
            if NOT_ITS_OWN.iter().any(|kind| reference.name.starts_with(kind)) {
                continue;
            }
            tips.push(reference.oid.clone());
            named.push(reference.name.clone());
        }
        if !checked_out(git.root(), &named) {
            tips.extend(git.rev_parse(HEAD).ok());
        }
        let mut walked: Vec<String> = WALKED.iter().map(|&name| String::from(name)).collect();
        if let Some(recorded) = self.0 {
            tips.extend(refs.iter().find(|one| one.name == recorded).map(|one| one.oid.clone()));
            walked.push(String::from(recorded));
        }
        tips.sort_unstable();
        tips.dedup();
        Scope {
            tips,
            walked,
            not_walked: NOT_ITS_OWN
                .iter()
                .map(|kind| {
                    format!("{kind}* (a record of somewhere else, not this home's own work)")
                })
                .collect(),
        }
    }
}

const WALKED: [&str; 4] = ["HEAD", "refs/heads/*", "refs/tags/*", "refs/stash"];

const HEAD: &str = "HEAD";

const SYMBOLIC: &str = "ref: ";

fn checked_out(repo: &Path, named: &[String]) -> bool {
    let Some(git_dir) = crate::git::layout::dir(repo) else { return false };
    let Ok(text) = std::fs::read_to_string(git_dir.join(HEAD)) else { return false };
    let Some(reference) = text.trim().strip_prefix(SYMBOLIC) else { return false };
    named.iter().any(|name| name == reference)
}

/// One home, and how much of it to read.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The home to read.
    pub home: &'a Path,
    /// The project's own checkout, read once, when this machine still has one. A
    /// checkout that is not there is simply not asked, and the answer is then the
    /// stricter one.
    pub checkout: Option<&'a Checkout>,
    /// The other repositories on this machine that may hold a copy of a commit, beside
    /// the project's own checkout.
    pub siblings: &'a [PathBuf],
    /// Where this home's work is read from: the branch it is on, or the tips a caller
    /// names because nothing is checked out in it.
    pub work: Work<'a>,
    /// What a reclaim does with this home: move it to the trash, or leave the person
    /// the checkout they adopted. It decides what the report says becomes of the paths
    /// in it, and it is a reading of the registry rather than a guess.
    pub fate: Fate,
    /// Whether to classify the ignored state the home holds.
    pub state: bool,
    /// The project's `[base] invalidate`: the paths it declares regenerable.
    pub declared: &'a [PathBuf],
    /// Whether to say where else each commit lives, rather than only which commits
    /// nothing proved live anywhere else.
    pub dispositions: bool,
    /// The unit whose runtime to attribute, or nothing to leave it unread.
    pub runtime: Option<Attribution<'a>>,
}

impl<'a> Input<'a> {
    /// What a destructive operation asks: the refusal, and nothing it does not act on.
    #[must_use]
    pub const fn refusal(
        home: &'a Path,
        checkout: Option<&'a Checkout>,
        siblings: &'a [PathBuf],
    ) -> Self {
        Self {
            home,
            checkout,
            siblings,
            work: Work(None),
            fate: Fate::Trashed,
            state: false,
            dispositions: false,
            declared: &[],
            runtime: None,
        }
    }
}

/// One reason, ranked, in the words a report prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    /// Which reason it is, which is also where it sorts.
    pub needs: Needs,
    /// What it is about, named.
    pub detail: String,
}

impl Reason {
    /// A reason of a kind, naming what it is about.
    pub fn new(needs: Needs, detail: impl Into<String>) -> Self {
        Self { needs, detail: detail.into() }
    }
}

/// Where else a commit of this home lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Copies {
    /// Nowhere. The remote question was settled and the commit is still only here.
    OnlyHere {
        /// How the remote question was settled, which is what makes this a fact.
        witness: Witness,
    },
    /// Another object store on this machine holds it, whatever any remote has.
    SecondLocalCopy {
        /// The repository that holds it.
        held_by: PathBuf,
    },
    /// A witnessed reading of the remote reaches it.
    RemoteProved {
        /// Which reading, and who took it.
        witness: Witness,
    },
    /// Nothing proved a copy of it, and a reading that could have is missing. Kept,
    /// because unknown is not safe evidence.
    NotChecked {
        /// What this machine could say about the remote.
        witness: Witness,
        /// The stores that hold it and could not be proved to hold the work behind it.
        #[serde(default)]
        stores: Vec<Incomplete>,
    },
}

impl Copies {
    /// The words a report prints over the group.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::OnlyHere { witness } if witness.settled() => "only here",
            Self::OnlyHere { .. } => "only here by the newest reading",
            Self::SecondLocalCopy { .. } => "second local copy",
            Self::RemoteProved { .. } => "proved on the remote",
            Self::NotChecked { .. } => "not checked",
        }
    }

    /// The reading that stands behind the disposition, when one does.
    #[must_use]
    pub const fn witness(&self) -> Option<&Witness> {
        match self {
            Self::OnlyHere { witness }
            | Self::RemoteProved { witness }
            | Self::NotChecked { witness, .. } => Some(witness),
            Self::SecondLocalCopy { .. } => None,
        }
    }

    /// Whether removing this home leaves the commit readable somewhere.
    #[must_use]
    pub const fn survives(&self) -> bool {
        self.needs().is_none()
    }

    /// The disposition of a commit nothing checked and no store on this disk holds.
    #[must_use]
    pub const fn not_checked(witness: Witness) -> Self {
        Self::NotChecked { witness, stores: Vec::new() }
    }

    /// The words a refusal is raised under, which name the store where there is one.
    #[must_use]
    pub fn detail(&self, count: usize) -> String {
        let mut said = format!("{} ({count})", self.label());
        if let Self::NotChecked { stores, .. } = self {
            for store in stores {
                said.push_str("; ");
                said.push_str(&store.because());
            }
        }
        said
    }

    /// Why a reclaim would stop over it, when it would.
    #[must_use]
    pub const fn needs(&self) -> Option<Needs> {
        match self {
            Self::OnlyHere { .. } => Some(Needs::UniqueLoss),
            Self::NotChecked { .. } => Some(Needs::UnknownEvidence),
            Self::SecondLocalCopy { .. } | Self::RemoteProved { .. } => None,
        }
    }
}

/// A commit of this home whose tree a remote tip already holds, under another id.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SameContent {
    /// The commit of this home.
    pub commit: Oid,
    /// The ref whose tip holds the same tree, by its full name.
    pub reference: String,
    /// That ref's tip.
    pub tip: Oid,
    /// The tree object both of them name.
    pub tree: Oid,
}

impl Serialize for SameContent {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;

        let mut row = out.serialize_struct("SameContent", 5)?;
        row.serialize_field("commit", &self.commit)?;
        row.serialize_field("reference", &self.reference)?;
        row.serialize_field("tip", &self.tip)?;
        row.serialize_field("tree", &self.tree)?;
        row.serialize_field("disposition", &Survival::Reconstructable)?;
        row.end()
    }
}

impl SameContent {
    /// The one line a report prints for this row.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{}: same content as {} ({}) under a different id — the tree is one object, \
             so nothing of the work is at risk; the commit is still only here, and a \
             reclaim keeps this home",
            short(&self.commit),
            self.reference,
            short(&self.tip)
        )
    }
}

fn short(oid: &Oid) -> String {
    oid.as_str().chars().take(8).collect()
}

/// The home's commits under one disposition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitGroup {
    /// Where else they live.
    pub copies: Copies,
    /// How many there are. Exact.
    pub count: usize,
    /// The first [`SAMPLE`] of them, newest first. A sample, and the count is the fact.
    pub sample: Vec<Oid>,
}

/// What a reclaim would do to a group of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Survival {
    /// Nothing else holds it. It has to survive, or the work is gone.
    MustSurvive,
    /// A tool writes it again from the tree that is still here.
    Reconstructable,
}

/// What a reclaim does with the home itself, which decides what it does with the
/// paths in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    /// A home Nodal made, which a reclaim moves to the trash.
    Trashed,
    /// A checkout adopted in place, which a reclaim unregisters and leaves.
    LeftInPlace,
}

impl Fate {
    /// The fate of a home the registry calls managed, or not.
    #[must_use]
    pub const fn of(managed: bool) -> Self {
        if managed { Self::Trashed } else { Self::LeftInPlace }
    }
}

/// What a home holds that a reclaim has an opinion about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    /// Tracked paths that differ from `HEAD` or the index, or that are unmerged.
    Uncommitted,
    /// Paths Git does not track and no ignore rule covers.
    Untracked,
    /// The same, under a path the project's `[base] invalidate` names.
    UntrackedDeclared,
    /// Ignored state no tool writes again: a local database, an `.env.local`.
    LocalState,
    /// Ignored state the exclusion table calls regenerable.
    Generated,
}

impl Held {
    /// What a reclaim would do to it.
    #[must_use]
    pub const fn survival(self) -> Survival {
        match self {
            Self::Uncommitted | Self::Untracked | Self::UntrackedDeclared | Self::LocalState => {
                Survival::MustSurvive
            }
            Self::Generated => Survival::Reconstructable,
        }
    }

    /// The words a report prints over the group.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Uncommitted => "uncommitted changes",
            Self::Untracked => "untracked files",
            Self::UntrackedDeclared => "untracked files the project calls regenerable",
            Self::LocalState => "local state no tool writes again",
            Self::Generated => "build output and installed dependencies",
        }
    }

    /// Why it has that disposition, in one clause. Never empty: a disposition without a
    /// reason is a claim a person cannot check.
    #[must_use]
    pub const fn why(self, fate: Fate) -> &'static str {
        match (self, fate) {
            (Self::Uncommitted, _) => "no commit holds it, so removing the home loses it",
            (Self::Untracked, _) => "git does not track it and no ignore rule covers it",
            (Self::UntrackedDeclared, _) => {
                "git does not track it and no ignore rule covers it; the project's base \
                 table declares this path regenerable, and the gate does not act on that \
                 declaration"
            }
            (Self::LocalState, Fate::Trashed) => {
                "an ignore rule covers it and no tool writes it again; the trash keeps it \
                 until nodal gc takes it"
            }
            (Self::LocalState, Fate::LeftInPlace) => {
                "an ignore rule covers it and no tool writes it again; the home is not \
                 moved, so it stays where it is"
            }
            (Self::Generated, Fate::Trashed) => {
                "an ignore rule covers it and the exclusion table calls it regenerable; \
                 the trash does not keep it"
            }
            (Self::Generated, Fate::LeftInPlace) => {
                "an ignore rule covers it and the exclusion table calls it regenerable; \
                 `nodal reclaim --prune` removes it and nothing else does"
            }
        }
    }

    /// Whether a reclaim refuses rather than going ahead over it.
    #[must_use]
    pub const fn refuses(self) -> bool {
        matches!(self, Self::Uncommitted | Self::Untracked | Self::UntrackedDeclared)
    }
}

/// The paths of one home under one disposition.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PathGroup {
    /// What they are, which is what decides their disposition.
    pub held: Held,
    /// What a reclaim does with the home these paths are in, which is the other half of
    /// the sentence. Every group of one reading carries the same value, set once from
    /// [`Input::fate`]: a home is moved or it is not, and the paths in it do not each
    /// get to answer that differently.
    pub fate: Fate,
    /// How many there are. Exact.
    pub count: usize,
    /// The first [`SAMPLE`] of them, in the order they were found.
    pub sample: Vec<PathBuf>,
    /// What they hold, when they were measured. `None` for working-tree paths, which
    /// are read for what they are and not for what they weigh.
    pub bytes: Option<Bytes>,
}

impl Serialize for PathGroup {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;

        let mut group = out.serialize_struct("PathGroup", 6)?;
        group.serialize_field("held", &self.held)?;
        group.serialize_field("disposition", &self.held.survival())?;
        group.serialize_field("why", self.held.why(self.fate))?;
        group.serialize_field("count", &self.count)?;
        group.serialize_field("sample", &self.sample)?;
        group.serialize_field("bytes", &self.bytes)?;
        group.end()
    }
}

/// What is running against one unit, split the way a reclaim splits it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runtime {
    /// The process groups the registry recorded for the unit. A reclaim signals these
    /// first, as groups, so one signal reaches a server and everything it started.
    pub groups: Vec<u32>,
    /// The processes carrying the unit's own identifier. Attribution's certain level,
    /// and the only processes a teardown signals.
    pub processes: Vec<u32>,
    /// The containers carrying the unit's label. A reclaim removes these.
    pub containers: Vec<String>,
    /// The processes matched by working directory alone. Attribution's probable level: a
    /// reclaim never signals one, and refuses to move the home out from under it.
    pub bystanders: Vec<Standing>,
    /// The signals that could not be read, and why. A note is the difference between
    /// "nothing is running" and "I could not look".
    pub notes: Vec<Note>,
    /// How many processes the table held, as far as this account could list it.
    #[serde(default)]
    pub read: usize,
    /// How many of those the host refused to show. Each is a process that could be
    /// standing in this home, and the count is what makes that sentence checkable
    /// rather than a slogan.
    #[serde(default)]
    pub withheld: usize,
    /// Which readings of occupancy this host answered, as
    /// [`processes::OCCUPANCY`] names them. Empty for a table that was not read at all,
    /// because none of them was made.
    #[serde(default)]
    pub occupancy: Vec<String>,
    /// Where in an operation this reading was taken ([`taken`]).
    #[serde(default)]
    pub at: Option<String>,
}

impl Runtime {
    /// Whether the process table was not read at all: nothing asked for it, or it could
    /// not be listed. Which of those is in [`Reading::not_checked`].
    #[must_use]
    pub fn unread(&self) -> bool {
        self.notes.iter().any(|note| note.unread(Source::Environment))
    }

    /// How far the process table was read, in the word a report prints.
    #[must_use]
    pub fn how_far(&self) -> &'static str {
        if self.unread() {
            "unread"
        } else if self.withheld > 0 {
            "read in part"
        } else {
            "read in full"
        }
    }

    /// Say where this reading was taken, and drop the occupancy a table that was never
    /// read has no business listing.
    pub fn taken(&mut self, at: &str) {
        self.at = Some(String::from(at));
        if self.unread() {
            self.occupancy.clear();
        }
    }
}

/// Read both signals for one unit. Never fails, for the reason an
/// [`crate::runtime::attribute::Attributor`] never fails: a machine Nodal cannot look at
/// is still a machine whose home can be reclaimed, and what it could not look at is a
/// line of the report.
#[must_use]
pub fn attributed(own: Own<'_>, homes: &[PathBuf]) -> Runtime {
    let mut seen = processes_of(own, homes);
    match docker::survey(&docker::Cli) {
        Ok(docker::Survey::Ran(containers)) => seen.containers = labelled(containers, own.unit),
        Ok(docker::Survey::Unavailable { why }) => {
            seen.notes.push(Note::new(Source::Docker, why));
        }
        Err(error) => seen.notes.push(Note::new(Source::Docker, error.to_string())),
    }
    seen
}

/// Read the process table alone for one unit: the half of [`attributed`] a move asks.
#[must_use]
pub fn processes_of(own: Own<'_>, homes: &[PathBuf]) -> Runtime {
    let mut seen = Runtime::default();
    match scan(own, homes) {
        Ok(read) => {
            seen.processes = read.certain;
            seen.bystanders = read.standing;
            seen.notes = read.notes;
            seen.read = read.read;
            seen.withheld = read.withheld;
            seen.occupancy =
                processes::OCCUPANCY.iter().map(|&reading| String::from(reading)).collect();
        }
        Err(error) => seen.notes.push(unread_table(&error)),
    }
    seen
}

/// The note a scan that failed leaves: the one fact [`unmovable`] reads to say the
/// table went unread.
#[must_use]
pub fn unread_table(error: &crate::Error) -> Note {
    Note::new(Source::Environment, error.to_string())
}

/// Why a home cannot be moved over what the process table said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmovable<'a> {
    /// Processes Nodal did not start stand in the home.
    Standing(&'a [Standing]),
    /// The process table could not be read. What could not be read is not evidence that
    /// nothing stands in the home.
    Unread(&'a Note),
}

/// Why a move of the home would refuse over this reading, or nothing when it would not.
#[must_use]
pub fn unmovable(runtime: &Runtime) -> Option<Unmovable<'_>> {
    if let Some(note) = runtime.notes.iter().find(|note| note.unread(Source::Environment)) {
        return Some(Unmovable::Unread(note));
    }
    (!runtime.bystanders.is_empty()).then_some(Unmovable::Standing(&runtime.bystanders))
}

fn labelled(containers: Vec<docker::Container>, unit: UnitId) -> Vec<String> {
    let id = unit.to_string();
    containers
        .into_iter()
        .filter(|container| container.label(UNIT_LABEL) == Some(&id))
        .map(|container| container.name)
        .collect()
}

/// Read the process table once and sort what it says about this unit into the two levels
/// attribution has ([`crate::runtime::attribute::Confidence`]).
///
/// # Errors
/// Whatever the process table reported, which on a host that has none is
/// [`Error::ProcessScanUnsupported`].
pub fn scan(own: Own<'_>, homes: &[PathBuf]) -> Result<Seen> {
    let placed: Vec<PathBuf> = homes.iter().map(|home| paths::resolve(home)).collect();
    let spared = stop::spared();
    let running = processes::Processes::scan(&processes::Live)?;
    let (certain, standing) = Table::read(&running).sort(own, &placed, &spared, &has_ended);
    Ok(Seen {
        certain,
        standing,
        notes: crate::runtime::attribute::withheld(&running),
        read: running.len(),
        withheld: running.iter().filter(|process| process.withheld.is_some()).count(),
    })
}

/// One reading of the process table, sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    /// The processes carrying this unit's identifier.
    pub certain: Vec<u32>,
    /// The processes standing in, or holding something inside, one of its homes.
    pub standing: Vec<Standing>,
    /// What the host refused to show, as notes.
    pub notes: Vec<Note>,
    /// How many processes were in the table.
    pub read: usize,
    /// How many of those were refused.
    pub withheld: usize,
}

/// One reading of the process table, prepared once for however many homes are asked
/// about.
pub struct Table<'a> {
    /// The rows themselves.
    running: &'a [processes::Running],
    /// Where each process came from, by identifier.
    lineage: BTreeMap<u32, processes::Lineage>,
    /// The rows this account could not read, which are the only candidates for the
    /// lineage rule. On an ordinary machine this is a few dozen of several hundred.
    withheld: Vec<&'a processes::Running>,
}

impl<'a> Table<'a> {
    /// Prepare one reading. Nothing here asks the machine anything.
    #[must_use]
    pub fn read(running: &'a [processes::Running]) -> Self {
        Self {
            running,
            lineage: running.iter().map(|process| (process.pid, process.lineage)).collect(),
            withheld: running
                .iter()
                .filter(|process| process.withheld == Some(processes::Withheld::AnotherAccount))
                .collect(),
        }
    }

    /// Sort this reading into what a reclaim of one unit signals and what it refuses
    /// over.
    #[must_use]
    pub fn sort(
        &self,
        own: Own<'_>,
        placed: &[PathBuf],
        spared: &[u32],
        ended: &dyn Fn(u32) -> bool,
    ) -> (Vec<u32>, Vec<Standing>) {
        let mut certain = Vec::new();
        let mut standing = Vec::new();
        let mut by_cwd = BTreeSet::new();
        for process in self.running {
            if owns(process, own) {
                certain.push(process.pid);
                continue;
            }
            if !bystander(process, own, placed, spared) || ended(process.pid) {
                continue;
            }
            if in_one_of(process, placed) {
                by_cwd.insert(process.pid);
            }
            let row = Standing::new(process.pid, process.command.clone());
            standing.push(match held_inside(process, placed) {
                Some(held) => row.holding(held.describe()),
                None => row,
            });
        }
        standing.extend(self.withheld_in(&standing, &by_cwd, spared, ended));
        (certain, standing)
    }
}

const LINEAGE: usize = 16;

impl Table<'_> {
    fn withheld_in(
        &self,
        standing: &[Standing],
        by_cwd: &BTreeSet<u32>,
        spared: &[u32],
        ended: &dyn Fn(u32) -> bool,
    ) -> Vec<Standing> {
        let inside: BTreeSet<u32> = standing.iter().map(|row| row.pid).collect();
        if inside.is_empty() {
            return Vec::new();
        }
        self.withheld
            .iter()
            .filter(|process| !spared.contains(&process.pid))
            .filter(|process| !ended(process.pid))
            .filter(|process| descends_from(process, &inside, by_cwd, &self.lineage))
            .map(|process| Standing::new(process.pid, process.command.clone()).holding(WITHHELD))
            .collect()
    }
}

/// What a refusal says about a process it can name and cannot read.
pub const WITHHELD: &str = "started from inside the home; this account may not read it";

fn descends_from(
    process: &processes::Running,
    inside: &BTreeSet<u32>,
    by_cwd: &BTreeSet<u32>,
    lineage: &BTreeMap<u32, processes::Lineage>,
) -> bool {
    let own = process.lineage;
    if own.group.is_some_and(|group| by_cwd.contains(&group)) {
        return true;
    }
    let mut walked = BTreeSet::from([process.pid]);
    let mut at = own.parent;
    for _ in 0..LINEAGE {
        let Some(pid) = at.filter(|pid| *pid > 1) else { return false };
        if inside.contains(&pid) {
            return true;
        }
        if !walked.insert(pid) {
            return false;
        }
        at = lineage.get(&pid).and_then(|line| line.parent);
    }
    false
}

fn held_inside<'a>(
    process: &'a processes::Running,
    placed: &[PathBuf],
) -> Option<&'a processes::Held> {
    process.held.iter().find(|held| placed.iter().any(|home| held.path.starts_with(home)))
}

/// Whether this process is something standing in one of `unit`'s homes that a reclaim of
/// `unit` would never signal — attribution's probable level, and the thing a reclaim
/// refuses to move the home out from under.
#[must_use]
pub fn bystander(
    process: &processes::Running,
    own: Own<'_>,
    placed: &[PathBuf],
    spared: &[u32],
) -> bool {
    !owns(process, own)
        && !spared.contains(&process.pid)
        && (in_one_of(process, placed) || held_inside(process, placed).is_some())
        && !vouched_for_by_a_group(process, own)
}

fn has_ended(pid: u32) -> bool {
    processes::Live
        .presences(&[pid])
        .is_ok_and(|seen| seen.get(&pid) == Some(&processes::Presence::Gone))
}

/// A unit, and the process groups the registry recorded for it.
#[derive(Debug, Clone, Copy)]
pub struct Own<'a> {
    /// The unit.
    pub unit: UnitId,
    /// The process groups the registry recorded for this unit's materialisation: a
    /// tether, or a group a recipe hook left behind.
    pub groups: &'a [u32],
    /// The `nodal run` that each of those groups hangs off, resolved while the group was
    /// still alive ([`wrappers_of`]). Empty for a caller that took no such reading.
    pub wrappers: &'a [Holding],
}

impl<'a> Own<'a> {
    /// The unit and the groups the registry recorded for it.
    #[must_use]
    pub const fn of(unit: UnitId, groups: &'a [u32]) -> Self {
        Self { unit, groups, wrappers: &[] }
    }

    /// The same, with the `nodal run` each group hangs off already resolved.
    #[must_use]
    pub const fn and_wrappers(mut self, wrappers: &'a [Holding]) -> Self {
        self.wrappers = wrappers;
        self
    }
}

/// Whether a process is this unit's own, which is attribution's certain level.
#[must_use]
pub fn owns(process: &processes::Running, own: Own<'_>) -> bool {
    process.var(crate::env::vars::ID).is_some_and(|carried| carried == own.unit.to_string())
}

fn vouched_for_by_a_group(process: &processes::Running, own: Own<'_>) -> bool {
    if stop::group_of(process.pid).is_some_and(|group| own.groups.contains(&group)) {
        return true;
    }
    if own.groups.iter().any(|leader| processes::parent_of(*leader) == Some(process.pid)) {
        return true;
    }
    let parent = processes::parent_of(process.pid);
    own.wrappers.iter().any(|wrapper| {
        is_still(process.pid, *wrapper) || parent.is_some_and(|parent| is_still(parent, *wrapper))
    })
}

fn is_still(pid: u32, wrapper: Holding) -> bool {
    pid == wrapper.pid
        && wrapper.started_at.is_some()
        && processes::started_at(pid) == wrapper.started_at
}

/// The `nodal run` each of these groups hangs off, read while the groups are alive.
#[must_use]
pub fn wrappers_of(groups: &[u32]) -> Vec<Holding> {
    groups
        .iter()
        .filter_map(|leader| processes::parent_of(*leader))
        .filter(|pid| *pid > 1)
        .map(|pid| Holding { pid, started_at: processes::started_at(pid) })
        .collect()
}

fn in_one_of(process: &processes::Running, homes: &[PathBuf]) -> bool {
    let Some(cwd) = process.cwd.as_deref() else { return false };
    homes.iter().any(|home| cwd.starts_with(home))
}

/// Everything one reading of one home found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    /// The home that was read.
    pub home: PathBuf,
    /// Whether a reclaim would move this home, as the caller that asked for the runtime
    /// said. `false` where the runtime was not read at all, because the question only
    /// arises about something standing in a home that is about to move.
    pub moves: bool,
    /// The remotes the home names. Empty means there is nowhere it could have pushed
    /// to, which is worth printing rather than reading as "it did not push".
    pub remotes: Vec<String>,
    /// The home's own commits, grouped by where else they live. Empty means the home
    /// has no commit the project's checkout does not already reach.
    pub commits: Vec<CommitGroup>,
    /// Every commit nothing proved a copy of whose tree a remote tip already holds, under
    /// another identifier ([`SameContent`]).
    #[serde(default)]
    pub content: Vec<SameContent>,
    /// What the home holds, grouped by what a reclaim would do to it.
    pub paths: Vec<PathGroup>,
    /// What is running against it, when that was asked for. `None` is "not read", which
    /// a report must never print as "nothing".
    pub runtime: Option<Runtime>,
    /// Why a person is needed, ranked, most actionable first.
    pub reasons: Vec<Reason>,
    /// The readings of the repository that could not be made, and why. A note is never
    /// a failure, and it is never silence either: a group missing because a listing
    /// failed must not read as a group that is empty.
    pub notes: Vec<String>,
    /// What this verdict rests on: what was asked, what answered, and what was not
    /// checked ([`Reading`]).
    #[serde(default)]
    pub reading: Reading,
}

impl Assessment {
    /// What this reading found that a removal of the home would take away.
    #[must_use]
    pub fn loss_set(&self) -> LossSet {
        LossSet {
            home: self.home.clone(),
            paths: self.paths.clone(),
            commits: self.commits.clone(),
        }
    }

    /// What this reading took beside the loss set: the occupancy of the home, the set it
    /// goes with, and when it was read.
    #[must_use]
    pub fn evidence(&self, set: Vec<PathBuf>, at: Timestamp) -> Evidence {
        Evidence { runtime: self.moves.then(|| self.runtime.clone()).flatten(), set, read_at: at }
    }

    /// The kernel's answer over this reading, which is the one place a safe verdict is
    /// made.
    #[must_use]
    pub fn verdict(&self, set: Vec<PathBuf>, at: Timestamp) -> Verdict {
        kernel::judge(&self.loss_set(), &self.evidence(set, at))
    }

    /// Fill in the ranked reasons from the kernel's verdict over this reading.
    pub fn ranked(&mut self, at: Timestamp) {
        self.reasons = self.verdict(Vec::new(), at).reasons();
    }

    /// The assessment as the findings a destructive operation refuses with.
    #[must_use]
    pub fn findings(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        findings.extend(self.path_finding(&[Held::Uncommitted], |count, sample| {
            Finding::Uncommitted { count, sample }
        }));
        findings.extend(
            self.path_finding(&[Held::Untracked, Held::UntrackedDeclared], |count, sample| {
                Finding::Untracked { count, sample }
            }),
        );
        findings.extend(self.unpushed());
        findings
    }

    fn path_finding(
        &self,
        kinds: &[Held],
        build: impl Fn(usize, Vec<PathBuf>) -> Finding,
    ) -> Option<Finding> {
        let mut count = 0;
        let mut sample = Vec::new();
        for group in self.paths.iter().filter(|group| kinds.contains(&group.held)) {
            count += group.count;
            sample.extend(group.sample.iter().cloned());
        }
        if count == 0 {
            return None;
        }
        Some(build(count, sample.into_iter().take(SAMPLE).collect()))
    }

    fn unpushed(&self) -> Option<Finding> {
        let kept: Vec<&CommitGroup> =
            self.commits.iter().filter(|group| !group.copies.survives()).collect();
        let count = kept.iter().map(|group| group.count).sum();
        if count == 0 {
            return None;
        }
        let sample: Vec<Oid> =
            kept.iter().flat_map(|group| group.sample.clone()).take(SAMPLE).collect();
        let witness = match kept.first().map(|group| &group.copies) {
            Some(Copies::OnlyHere { witness } | Copies::NotChecked { witness, .. }) => {
                witness.clone()
            }
            _ => Witness::default(),
        };
        Some(Finding::Unpushed { count, sample, remotes: self.remotes.clone(), witness })
    }
}

/// Read `home`, and report everything a reclaim of it would have an opinion about.
///
/// # Errors
/// [`crate::Error::Git`] when the status or a revision could not be read, and
/// [`crate::Error::NotARepository`] when `home` is not one.
pub fn assess(input: &Input<'_>) -> Result<Assessment> {
    let git = Git::open(input.home)?;
    let status = git.status()?;
    let mut paths = working(&status, input.fate, input.declared);
    let mut notes = Vec::new();
    if input.state {
        paths.extend(ignored(input.home, input.fate, &mut notes));
    }
    let mut reading = Reading::default();
    let (commits, remotes, content) = history(&git, input, &mut notes, &mut reading)?;
    let runtime = input.runtime.map(|asked| running(asked, input.home));
    unread(input, &mut reading);
    let mut assessment = Assessment {
        home: input.home.to_path_buf(),
        moves: input.runtime.is_some_and(|asked| asked.moves),
        remotes,
        commits,
        content,
        paths,
        runtime,
        reasons: Vec::new(),
        notes,
        reading,
    };
    assessment.ranked(Timestamp::now());
    record_table(&mut assessment.reading, assessment.runtime.as_mut(), taken::PREFLIGHT);
    Ok(assessment)
}

fn unread(input: &Input<'_>, reading: &mut Reading) {
    if !input.state {
        reading.not_checked.push(Unchecked::new(
            "ignored state",
            "not asked for: it is what the trash keeps, and no verdict turns on it",
        ));
    }
    if !input.dispositions {
        reading.not_checked.push(Unchecked::new(
            "where else each commit lives",
            "not asked for: a refusal rests on what nothing proved a copy of, which one reading answers",
        ));
    }
}

/// What the record calls the process table, in the one place that names it.
pub const TABLE: &str = "the process table";

/// Say where in an operation the process table was read, and leave the gap a table
/// nobody could read deserves.
pub fn record_table(reading: &mut Reading, runtime: Option<&mut Runtime>, at: &str) {
    reading.not_checked.retain(|gap| gap.what != TABLE);
    let Some(runtime) = runtime else {
        reading.not_checked.push(Unchecked::new(
            TABLE,
            "not asked for: this reading is about the work in the home, not about what is running",
        ));
        return;
    };
    runtime.taken(at);
    if runtime.unread() {
        reading.not_checked.push(Unchecked::new(TABLE, unread_why(runtime)));
    }
}

fn unread_why(runtime: &Runtime) -> String {
    runtime
        .notes
        .iter()
        .find(|note| note.unread(Source::Environment))
        .map_or_else(|| String::from("it could not be read"), |note| note.why.clone())
}

/// Where in a reading the process table was read, for the record beside it.
pub mod taken {
    /// By `nodal reclaim --check`, or by the reading an operation refuses on.
    pub const PREFLIGHT: &str = "the preflight";
    /// By the step that refuses to move a home somebody is standing in, which is the
    /// reading that decided the rename.
    pub const BEFORE_THE_MOVE: &str = "before the move";
    /// Before the teardown, by an operation that never reached the move.
    pub const BEFORE_THE_TEARDOWN: &str = "before the teardown";
}

pub(crate) fn working(status: &Summary, fate: Fate, declared: &[PathBuf]) -> Vec<PathGroup> {
    let tracked =
        paths_where(status, |entry| matches!(entry.state, State::Tracked { .. } | State::Unmerged));
    let (named, untracked): (Vec<PathBuf>, Vec<PathBuf>) =
        paths_where(status, |entry| entry.state == State::Untracked)
            .into_iter()
            .partition(|path| regenerable(path, declared));
    [
        group(Held::Uncommitted, fate, tracked),
        group(Held::Untracked, fate, untracked),
        group(Held::UntrackedDeclared, fate, named),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn regenerable(path: &Path, declared: &[PathBuf]) -> bool {
    path.ancestors().any(|above| declared.iter().any(|named| above.ends_with(named)))
}

fn group(held: Held, fate: Fate, paths: Vec<PathBuf>) -> Option<PathGroup> {
    if paths.is_empty() {
        return None;
    }
    let count = paths.len();
    Some(PathGroup {
        held,
        fate,
        count,
        sample: paths.into_iter().take(SAMPLE).collect(),
        bytes: None,
    })
}

fn paths_where(status: &Summary, wanted: impl Fn(&Entry) -> bool) -> Vec<PathBuf> {
    status
        .entries
        .iter()
        .filter(|entry| wanted(entry) && !is_nodals_own(entry))
        .map(|entry| entry.path.clone())
        .collect()
}

fn is_nodals_own(entry: &Entry) -> bool {
    entry.state == State::Untracked && crate::env::files::is_own(&entry.path)
}

fn ignored(home: &Path, fate: Fate, notes: &mut Vec<String>) -> Vec<PathGroup> {
    let surveyed = prune::survey(home);
    notes.extend(surveyed.notes);
    let (generated, local): (Vec<prune::Candidate>, Vec<prune::Candidate>) =
        surveyed.candidates.into_iter().partition(|candidate| candidate.reason.is_some());
    [measured(Held::Generated, fate, generated), measured(Held::LocalState, fate, local)]
        .into_iter()
        .flatten()
        .collect()
}

fn measured(held: Held, fate: Fate, candidates: Vec<prune::Candidate>) -> Option<PathGroup> {
    if candidates.is_empty() {
        return None;
    }
    let apparent = candidates.iter().map(|candidate| candidate.bytes).sum();
    let count = candidates.len();
    let sample = candidates.into_iter().take(SAMPLE).map(|candidate| candidate.path).collect();
    Some(PathGroup { held, fate, count, sample, bytes: Some(Bytes::of(apparent, true)) })
}

fn history(
    git: &Git,
    input: &Input<'_>,
    notes: &mut Vec<String>,
    reading: &mut Reading,
) -> Result<(Vec<CommitGroup>, Vec<String>, Vec<SameContent>)> {
    let remotes = git.remotes()?;
    let refs = git.all_refs()?;
    let found = witness::elsewhere(input.home, input.checkout, &refs);
    let checkout = input.checkout.map(Checkout::path);
    let work = input.work.resolve(git, &refs);
    reading.refs.walked.clone_from(&work.walked);
    reading.refs.not_walked.clone_from(&work.not_walked);
    if !input.dispositions {
        let unproved = git.among_outside(&work.tips, &found.tips())?;
        reading.refs.commits = unproved.len();
        if unproved.is_empty() {
            reading.stores = unasked(input, NOTHING_TO_LOOK_FOR);
            return Ok((Vec::new(), remotes, Vec::new()));
        }
        let refused = refusing(input, unproved, &found, &remotes, reading);
        return Ok((refused, remotes, Vec::new()));
    }
    let ours = git.among_outside(&work.tips, &found.own)?;
    reading.refs.commits = ours.len();
    if ours.is_empty() {
        reading.stores = unasked(input, NOTHING_TO_LOOK_FOR);
        return Ok((Vec::new(), remotes, Vec::new()));
    }
    let witness = Witness::of(&remotes, &found);
    let unproved = git.among_outside(&work.tips, &found.tips())?;
    let proved = difference(&ours, &unproved);
    let copies = local_copies(input.home, checkout, input.siblings, unproved, reading);
    let content = same_content(git, &copies.only, notes);
    let mut groups = Vec::new();
    groups.extend(commit_group(Copies::RemoteProved { witness: witness.clone() }, proved));
    groups.extend(held_groups(copies.held));
    groups.extend(commit_group(unchecked(&witness, copies.unread), copies.unchecked));
    groups.extend(commit_group(unreached(&witness), copies.only));
    Ok((groups, remotes, content))
}

const REMOTE_NAMESPACES: [&str; 2] = [crate::git::refs::ORIGIN, "refs/remotes/"];

fn same_content(git: &Git, kept: &[Oid], notes: &mut Vec<String>) -> Vec<SameContent> {
    if kept.is_empty() {
        return Vec::new();
    }
    match rewritten(git, kept) {
        Ok(rows) => rows,
        Err(why) => {
            notes.push(format!("the trees of this home's commits could not be read: {why}"));
            Vec::new()
        }
    }
}

fn rewritten(git: &Git, kept: &[Oid]) -> Result<Vec<SameContent>> {
    let mut tips: Vec<crate::git::refs::Ref> = Vec::new();
    for namespace in REMOTE_NAMESPACES {
        tips.extend(git.list_refs(namespace)?);
    }
    if tips.is_empty() {
        return Ok(Vec::new());
    }
    let tip_oids: Vec<Oid> = tips.iter().map(|one| one.oid.clone()).collect();
    let by_tree: BTreeMap<Oid, &crate::git::refs::Ref> =
        git.trees_of(&tip_oids)?.into_iter().zip(tips.iter()).collect();
    Ok(git
        .trees_of(kept)?
        .into_iter()
        .zip(kept.iter())
        .filter_map(|(tree, commit)| {
            let held = by_tree.get(&tree)?;
            if *commit == held.oid {
                return None;
            }
            Some(SameContent {
                commit: commit.clone(),
                reference: held.name.clone(),
                tip: held.oid.clone(),
                tree,
            })
        })
        .collect())
}

fn refusing(
    input: &Input<'_>,
    unproved: Vec<Oid>,
    found: &witness::Elsewhere,
    remotes: &[String],
    reading: &mut Reading,
) -> Vec<CommitGroup> {
    let checkout = input.checkout.map(Checkout::path);
    let read = local_copies(input.home, checkout, input.siblings, unproved, reading);
    let witness = Witness::of(remotes, found);
    let mut groups = held_groups(read.held);
    groups.extend(commit_group(unchecked(&witness, read.unread), read.unchecked));
    groups.extend(commit_group(unreached(&witness), read.only));
    groups
}

fn unreached(witness: &Witness) -> Copies {
    if witness.unchecked() {
        return Copies::NotChecked { witness: witness.clone(), stores: Vec::new() };
    }
    Copies::OnlyHere { witness: witness.clone() }
}

fn unchecked(witness: &Witness, stores: Vec<Incomplete>) -> Copies {
    Copies::NotChecked { witness: witness.clone(), stores }
}

fn local_copies(
    home: &Path,
    checkout: Option<&Path>,
    siblings: &[PathBuf],
    unproved: Vec<Oid>,
    reading: &mut Reading,
) -> Found {
    let itself = paths::resolve(home);
    let mut left = unproved;
    let mut held = Vec::new();
    let mut doubtful: Vec<(Incomplete, BTreeSet<Oid>)> = Vec::new();
    for (store, role) in stores(checkout, siblings) {
        if left.is_empty() {
            reading.stores.push(asked(store, role, Answered::NotAsked, ACCOUNTED_FOR));
            continue;
        }
        if paths::resolve(store) == itself {
            reading.stores.push(asked(store, role, Answered::NotAsked, ITSELF));
            continue;
        }
        if let Some(lacking) = complete::admits(store, home) {
            let has = Git::at(store).stores(&left).unwrap_or_default();
            doubtful.extend(doubted(store, lacking, has, reading, role));
            continue;
        }
        let Some(reaches) = holds_of(store, &left) else {
            reading.stores.push(asked(store, role, Answered::No, UNREADABLE));
            continue;
        };
        if reaches.reached.is_empty() {
            reading.stores.push(asked(store, role, Answered::Yes, ""));
            continue;
        }
        if let Some(lacking) = complete::incomplete(store, home, &reaches.reached) {
            doubtful.extend(doubted(store, lacking, reaches.stored, reading, role));
            continue;
        }
        let holds: BTreeSet<Oid> = reaches.reached.into_iter().collect();
        reading.stores.push(asked(store, role, Answered::Yes, ""));
        let (found, rest) = left.into_iter().partition(|oid| holds.contains(oid));
        held.push((store.to_path_buf(), found));
        left = rest;
    }
    let unread: Vec<Incomplete> = doubtful
        .iter()
        .filter(|(_, commits)| left.iter().any(|oid| commits.contains(oid)))
        .map(|(store, _)| store.clone())
        .collect();
    let doubted: BTreeSet<&Oid> = doubtful.iter().flat_map(|(_, commits)| commits.iter()).collect();
    let (unchecked, only): (Vec<Oid>, Vec<Oid>) =
        left.into_iter().partition(|oid| doubted.contains(oid));
    Found { held, unread, unchecked, only }
}

struct Found {
    /// Each store that holds a commit and was proved to hold the work behind it.
    held: Vec<(PathBuf, Vec<Oid>)>,
    /// Each store that holds a commit and could not be proved to hold the work.
    unread: Vec<Incomplete>,
    /// The commits only those stores have, which are the ones nobody checked.
    unchecked: Vec<Oid>,
    /// The commits no store on this machine has at all.
    only: Vec<Oid>,
}

fn doubted(
    store: &Path,
    lacking: Lacking,
    has: Vec<Oid>,
    reading: &mut Reading,
    role: reading::Role,
) -> Option<(Incomplete, BTreeSet<Oid>)> {
    let incomplete = Incomplete { store: store.to_path_buf(), lacking };
    reading.stores.push(asked(store, role, Answered::No, incomplete.lacking.because()));
    let has: BTreeSet<Oid> = has.into_iter().collect();
    (!has.is_empty()).then_some((incomplete, has))
}

const ACCOUNTED_FOR: &str = "every commit was already accounted for";

const ITSELF: &str = "this is the home being read";

const UNREADABLE: &str = "not a readable repository, or its own reading failed";

const NOTHING_TO_LOOK_FOR: &str = "the home holds no commit the project does not already reach";

fn stores<'a>(
    checkout: Option<&'a Path>,
    siblings: &'a [PathBuf],
) -> impl Iterator<Item = (&'a Path, reading::Role)> {
    checkout
        .into_iter()
        .map(|path| (path, reading::Role::Checkout))
        .chain(siblings.iter().map(|path| (path.as_path(), reading::Role::Sibling)))
}

fn asked(path: &Path, role: reading::Role, answered: Answered, why: &str) -> Store {
    let why = (!why.is_empty()).then(|| String::from(why));
    Store { path: path.to_path_buf(), role, answered, why }
}

fn unasked(input: &Input<'_>, why: &str) -> Vec<Store> {
    stores(input.checkout.map(Checkout::path), input.siblings)
        .map(|(path, role)| asked(path, role, Answered::NotAsked, why))
        .collect()
}

fn holds_of(store: &Path, commits: &[Oid]) -> Option<Reaches> {
    Git::open(store).ok()?.owned(commits).ok()
}

fn difference(all: &[Oid], fewer: &[Oid]) -> Vec<Oid> {
    let fewer: BTreeSet<&Oid> = fewer.iter().collect();
    all.iter().filter(|oid| !fewer.contains(oid)).cloned().collect()
}

fn commit_group(copies: Copies, commits: Vec<Oid>) -> Option<CommitGroup> {
    if commits.is_empty() {
        return None;
    }
    let count = commits.len();
    Some(CommitGroup { copies, count, sample: commits.into_iter().take(SAMPLE).collect() })
}

fn held_groups(held: Vec<(PathBuf, Vec<Oid>)>) -> Vec<CommitGroup> {
    held.into_iter()
        .filter_map(|(held_by, commits)| commit_group(Copies::SecondLocalCopy { held_by }, commits))
        .collect()
}

fn running(asked: Attribution<'_>, home: &Path) -> Runtime {
    let seen = attributed(asked.own, std::slice::from_ref(&home.to_path_buf()));
    Runtime { groups: asked.own.groups.to_vec(), ..seen }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::path::PathBuf;

    use std::collections::BTreeMap;

    use super::{
        Assessment, CommitGroup, Copies, Fate, Held, Holding, Needs, Own, PathGroup, Reason,
        Timestamp, bystander, owns, processes,
    };
    use crate::git::Oid;
    use crate::git::status::{Change, Entry, State, Submodule};
    use crate::lifecycle::uniqueness::{Finding, Witness};
    use crate::model::UnitId;

    #[test]
    fn a_recorded_group_never_makes_a_process_the_units_own() {
        let unit = UnitId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap();
        let stranger = crate::runtime::processes::Running::new(4_023_598, BTreeMap::new())
            .in_directory("/homes/worker-import")
            .running("somebody else's shell");

        let groups = [4_023_598];
        assert!(
            !owns(&stranger, Own::of(unit, &groups)),
            "a recorded number is not an identity, and this is the list a teardown signals"
        );
        assert!(
            !owns(&stranger, Own::of(unit, &[])),
            "and without the record the answer is the same"
        );
    }

    #[test]
    fn a_process_carrying_the_units_identifier_is_the_units_own() {
        let unit = UnitId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap();
        let mut vars = BTreeMap::new();
        vars.insert(String::from("NODAL_ID"), unit.to_string());
        let theirs = crate::runtime::processes::Running::new(11, vars).running("node dev");
        assert!(owns(&theirs, Own::of(unit, &[])));

        let other = UnitId::parse("01ARZ3NDEKTSV4RRFFQ69G5FB1").unwrap();
        assert!(!owns(&theirs, Own::of(other, &[])), "another unit's is another unit's");
    }

    #[test]
    fn a_wrapper_resolved_before_its_group_was_stopped_is_still_not_a_stranger() {
        let unit = UnitId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap();
        let home = std::path::PathBuf::from("/homes/worker-import");
        let pid = std::process::id();
        let standing = crate::runtime::processes::Running::new(pid, BTreeMap::new())
            .in_directory(&home)
            .running("nodal run");
        let asked = |wrappers: &[Holding]| {
            bystander(
                &standing,
                Own::of(unit, &[]).and_wrappers(wrappers),
                std::slice::from_ref(&home),
                &[],
            )
        };

        let started_at = processes::started_at(pid).unwrap();

        assert!(
            !asked(&[Holding { pid, started_at: Some(started_at) }]),
            "the wrapper is not a stranger once its group has gone"
        );

        let earlier = Timestamp::from_unix_seconds(started_at.unix_seconds() - 60).ok();
        assert!(
            asked(&[Holding { pid, started_at: earlier }]),
            "a number that came round again proves nothing"
        );

        assert!(asked(&[Holding { pid, started_at: None }]), "an undated reading is not evidence");

        let parent = crate::runtime::processes::parent_of(pid).unwrap();
        let carried = [Holding { pid: parent, started_at: processes::started_at(parent) }];
        let vouched = !asked(&carried);
        assert!(vouched, "a process the wrapper started is not a stranger");
    }

    #[test]
    fn a_stranger_in_the_home_is_still_a_bystander() {
        let unit = UnitId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap();
        let home = std::path::PathBuf::from("/homes/worker-import");
        let stranger = crate::runtime::processes::Running::new(5_000, BTreeMap::new())
            .in_directory(&home)
            .running("somebody else's editor");
        let groups = [4_294_967_000];
        assert!(bystander(&stranger, Own::of(unit, &groups), &[home], &[]));
    }

    #[test]
    fn the_files_nodal_writes_into_a_home_are_not_a_persons_work() {
        for own in
            [".nodal/id", ".nodal/env", ".nodal/manifest.toml", ".envrc", ".claude/settings.json"]
        {
            assert!(super::is_nodals_own(&untracked(own)), "{own}");
        }
        assert!(!super::is_nodals_own(&untracked("app/main.txt")));
        assert!(!super::is_nodals_own(&untracked(".nodal-notes")));
    }

    #[test]
    fn a_settings_file_the_project_commits_is_the_projects_and_not_nodals() {
        let tracked = Entry {
            path: PathBuf::from(".claude/settings.json"),
            state: State::Tracked { index: Change::Unmodified, worktree: Change::Modified },
            origin: None,
            submodule: Submodule::No,
        };
        assert!(!super::is_nodals_own(&tracked));
    }

    fn untracked(path: &str) -> Entry {
        Entry {
            path: PathBuf::from(path),
            state: State::Untracked,
            origin: None,
            submodule: Submodule::No,
        }
    }

    fn oid(byte: &str) -> Oid {
        Oid::parse(&byte.repeat(20)).unwrap()
    }

    fn assessed(commits: Vec<CommitGroup>, paths: Vec<PathGroup>) -> Assessment {
        let mut assessment = Assessment {
            home: PathBuf::from("/h"),
            moves: true,
            commits,
            paths,
            ..Assessment::default()
        };
        assessment.ranked(at());
        assessment
    }

    fn at() -> Timestamp {
        Timestamp::parse("2026-09-23T09:00:00Z").unwrap()
    }

    fn goes_ahead(assessment: &Assessment) -> bool {
        assessment.verdict(Vec::new(), at()).safe()
    }

    fn commits(copies: Copies) -> CommitGroup {
        CommitGroup { copies, count: 1, sample: vec![oid("ab")] }
    }

    fn paths(held: Held) -> PathGroup {
        PathGroup {
            held,
            fate: Fate::Trashed,
            count: 1,
            sample: vec![PathBuf::from("a.rs")],
            bytes: None,
        }
    }

    #[test]
    fn only_a_second_copy_or_a_proved_remote_lets_a_reclaim_go_ahead() {
        let checkout = PathBuf::from("/w/project");
        let by = vec![checkout.clone()];
        for safe in [
            Copies::SecondLocalCopy { held_by: checkout },
            Copies::RemoteProved { witness: Witness::checked(by.clone()) },
        ] {
            assert!(safe.survives(), "{safe:?}");
            assert!(goes_ahead(&assessed(vec![commits(safe)], Vec::new())));
        }
        for kept in [
            Copies::OnlyHere { witness: Witness::NoRemote },
            Copies::not_checked(Witness::Unchecked),
        ] {
            assert!(!kept.survives(), "{kept:?}");
            assert!(!goes_ahead(&assessed(vec![commits(kept)], Vec::new())));
        }
    }

    #[test]
    fn an_unread_process_table_keeps_a_home_that_moves_and_not_one_left_in_place() {
        let mut moving = assessed(Vec::new(), Vec::new());
        moving.runtime =
            Some(super::Runtime { notes: vec![unread_table()], ..super::Runtime::default() });
        moving.ranked(at());
        assert!(!goes_ahead(&moving));
        assert_eq!(moving.verdict(Vec::new(), at()).top(), Needs::UnknownEvidence);
        assert_eq!(
            moving.reasons[0].detail,
            "the process table could not be read: a process scan reads /proc, which macos \
             does not have"
        );

        let mut in_place = moving.clone();
        in_place.moves = false;
        in_place.ranked(at());
        assert!(goes_ahead(&in_place), "{:?}", in_place.reasons);
    }

    #[test]
    fn the_check_refuses_the_move_exactly_where_the_move_step_does() {
        use crate::runtime::attribute::{Note, Source, Standing};

        let readings = [
            super::Runtime::default(),
            super::Runtime { notes: vec![unread_table()], ..super::Runtime::default() },
            super::Runtime {
                bystanders: vec![Standing::new(7, Some(String::from("tmux")))],
                ..super::Runtime::default()
            },
            super::Runtime {
                notes: vec![Note::new(Source::Docker, "the daemon is not running")],
                ..super::Runtime::default()
            },
            super::Runtime {
                notes: vec![Note::part(Source::Environment, crate::runtime::attribute::RESTRICTED)],
                ..super::Runtime::default()
            },
        ];
        for runtime in readings {
            let mut moving = assessed(Vec::new(), Vec::new());
            moving.runtime = Some(runtime.clone());
            moving.ranked(at());
            assert_eq!(goes_ahead(&moving), super::unmovable(&runtime).is_none(), "{runtime:?}");
        }
    }

    #[test]
    fn a_table_read_in_part_is_not_an_unread_table() {
        use crate::runtime::attribute::{ANOTHER_ACCOUNT, Note, Source};

        let runtime = super::Runtime {
            notes: vec![
                Note::part(Source::Environment, ANOTHER_ACCOUNT),
                Note::part(Source::Cwd, ANOTHER_ACCOUNT),
            ],
            ..super::Runtime::default()
        };
        assert_eq!(super::unmovable(&runtime), None);
    }

    fn unread_table() -> crate::runtime::attribute::Note {
        crate::runtime::attribute::Note::new(
            crate::runtime::attribute::Source::Environment,
            "a process scan reads /proc, which macos does not have",
        )
    }

    #[test]
    fn a_commit_nothing_checked_is_never_reported_as_the_only_copy() {
        assert_eq!(super::unreached(&Witness::Unchecked).label(), "not checked");
        assert_eq!(super::unreached(&Witness::NoRemote).label(), "only here");
        let direct = Witness::Direct { by: vec![PathBuf::from("/w")] };
        assert_eq!(super::unreached(&direct).label(), "only here");
    }

    #[test]
    fn the_reasons_are_ranked_and_the_top_one_is_the_first() {
        let assessment = assessed(
            vec![commits(Copies::not_checked(Witness::Unchecked))],
            vec![paths(Held::Uncommitted)],
        );
        assert_eq!(assessment.verdict(Vec::new(), at()).top(), Needs::UniqueLoss);
        assert_eq!(
            assessment.reasons.iter().map(|reason| reason.needs).collect::<Vec<Needs>>(),
            vec![Needs::UniqueLoss, Needs::UnknownEvidence]
        );
    }

    #[test]
    fn state_the_trash_keeps_must_survive_and_still_lets_the_reclaim_go_ahead() {
        assert_eq!(Held::LocalState.survival(), super::Survival::MustSurvive);
        assert!(!Held::LocalState.refuses());
        assert!(goes_ahead(&assessed(Vec::new(), vec![paths(Held::LocalState)])));
        assert!(!goes_ahead(&assessed(Vec::new(), vec![paths(Held::Untracked)])));
    }

    #[test]
    fn a_refusal_reading_makes_no_group_whose_sentence_depends_on_the_fate() {
        for held in [Held::Uncommitted, Held::Untracked] {
            assert_eq!(
                held.why(Fate::Trashed),
                held.why(Fate::LeftInPlace),
                "{held:?} is a disposition a refusal reading makes, so it must not read the fate"
            );
        }
        for held in [Held::LocalState, Held::Generated] {
            assert_ne!(
                held.why(Fate::Trashed),
                held.why(Fate::LeftInPlace),
                "{held:?} says what becomes of the path, which a home that moves and a home \
                 that does not answer differently"
            );
        }
    }

    #[test]
    fn every_disposition_gives_a_reason() {
        for held in [Held::Uncommitted, Held::Untracked, Held::LocalState, Held::Generated] {
            for fate in [Fate::Trashed, Fate::LeftInPlace] {
                assert!(!held.why(fate).is_empty(), "{held:?} {fate:?}");
            }
            assert!(!held.label().is_empty(), "{held:?}");
        }
    }

    #[test]
    fn the_findings_are_a_projection_of_the_groups_and_not_a_second_reading() {
        let mut assessment = assessed(
            vec![
                commits(Copies::RemoteProved { witness: Witness::NoRemote }),
                commits(Copies::not_checked(Witness::Unchecked)),
            ],
            vec![paths(Held::Untracked), paths(Held::Generated)],
        );
        assessment.remotes = vec![String::from("origin")];
        let findings = assessment.findings();
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(matches!(findings[0], Finding::Untracked { count: 1, .. }), "{findings:?}");
        let Finding::Unpushed { count, witness, .. } = &findings[1] else {
            panic!("{findings:?}");
        };
        assert_eq!(*count, 1, "the proved commit is not a finding");
        assert_eq!(*witness, Witness::Unchecked);
    }

    #[test]
    fn a_bystander_blocks_a_home_that_moves_and_not_a_checkout_left_in_place() {
        let runtime = super::Runtime {
            bystanders: vec![crate::runtime::attribute::Standing::new(
                7,
                Some(String::from("tmux")),
            )],
            ..super::Runtime::default()
        };
        let mut moving = assessed(Vec::new(), Vec::new());
        moving.runtime = Some(runtime.clone());
        moving.ranked(at());
        assert_eq!(moving.verdict(Vec::new(), at()).top(), Needs::BlockingRuntime);
        assert!(!goes_ahead(&moving));

        let mut in_place = moving.clone();
        in_place.moves = false;
        in_place.ranked(at());
        assert!(goes_ahead(&in_place), "{:?}", in_place.reasons);
    }

    #[test]
    fn a_reason_names_what_it_is_about() {
        let reason = Reason::new(Needs::UniqueLoss, "untracked files (1)");
        assert_ne!(reason.detail, "");
        assert_eq!(reason.needs.label(), "unique loss");
    }
}
