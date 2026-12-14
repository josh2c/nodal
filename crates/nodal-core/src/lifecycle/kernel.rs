//! The one place a `Safe` verdict is made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::git::{Git, Oid};
use crate::lifecycle::assess::{
    self, CommitGroup, Copies, Fate, PathGroup, Reason, Runtime, Unmovable,
};
use crate::lifecycle::uniqueness::SAMPLE;
use crate::model::{Needs, Outside, Timestamp};
use crate::paths;
use crate::runtime::attribute::Standing;

/// What removing one home would take away, as this machine read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LossSet {
    /// The home the set was read from.
    pub home: PathBuf,
    /// What the home holds, grouped by what a removal would do to it.
    pub paths: Vec<PathGroup>,
    /// The home's own commits, grouped by where else this machine proved they live.
    pub commits: Vec<CommitGroup>,
}

/// What this machine read beside the loss set itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// What stands in the home a removal would move, or `None` where nothing here asks.
    pub runtime: Option<Runtime>,
    /// The other homes this one goes with, for a removal that takes several at once.
    pub set: Vec<PathBuf>,
    /// When the readings were taken.
    pub read_at: Timestamp,
}

impl Evidence {
    /// The evidence of a reading that asked about the work and about nothing else.
    #[must_use]
    pub const fn of_work(read_at: Timestamp) -> Self {
        Self { runtime: None, set: Vec::new(), read_at }
    }
}

/// One member of the loss set that a removal would lose, or one thing that stops the move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loss {
    /// Which kind of loss it is, which is also where it sorts.
    pub needs: Needs,
    /// What it is about, named.
    pub detail: String,
}

/// One reading that could not be made, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// What could not be read, and why, in the words a report prints.
    pub why: String,
}

/// What this machine proved about one home: one of three answers, and never a boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every member of the loss set has a copy this machine proved lives outside the home.
    /// The proof names what it rests on.
    Safe(Proof),
    /// A removal would lose something, or something stands in the home.
    Unsafe {
        /// What a removal would lose, or what stops it, ranked.
        lost: Vec<Loss>,
        /// What could not be read beside it.
        unread: Vec<Unread>,
    },
    /// Nothing was found lost, and something could not be read. Unknown is not safe
    /// evidence, so this refuses exactly as [`Verdict::Unsafe`] does.
    Unknown(Vec<Unread>),
}

impl Verdict {
    /// Whether a removal run now would go ahead rather than refuse.
    #[must_use]
    pub const fn safe(&self) -> bool {
        matches!(self, Self::Safe(_))
    }

    /// The proof, for the caller that records what a removal rested on. `None` for both
    /// refusing arms, because neither made one.
    #[must_use]
    pub const fn proof(&self) -> Option<&Proof> {
        match self {
            Self::Safe(proof) => Some(proof),
            Self::Unsafe { .. } | Self::Unknown(_) => None,
        }
    }

    /// Why a person is needed, ranked, most actionable first, and empty for a safe home.
    #[must_use]
    pub fn reasons(&self) -> Vec<Reason> {
        let mut reasons: Vec<Reason> = match self {
            Self::Safe(_) => Vec::new(),
            Self::Unsafe { lost, unread } => lost
                .iter()
                .map(|loss| Reason::new(loss.needs, loss.detail.clone()))
                .chain(unread.iter().map(unknown))
                .collect(),
            Self::Unknown(unread) => unread.iter().map(unknown).collect(),
        };
        reasons.sort_by_key(|reason| reason.needs);
        reasons
    }

    /// The first reason to act on, or [`Needs::Nothing`] for a home with none.
    #[must_use]
    pub fn top(&self) -> Needs {
        self.reasons().first().map_or(Needs::Nothing, |reason| reason.needs)
    }
}

fn unknown(unread: &Unread) -> Reason {
    Reason::new(Needs::UnknownEvidence, unread.why.clone())
}

/// What a safe verdict rests on: each store outside the home that held its commits.
///
/// ```compile_fail
/// use nodal_core::lifecycle::kernel::Proof;
/// use nodal_core::model::Timestamp;
///
/// let forged = Proof { rests_on: Vec::new(), observed_at: Timestamp::now() };
/// ```
///
/// ```compile_fail
/// let forged: nodal_core::lifecycle::kernel::Proof = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    /// Each store outside the home, with what it held.
    rests_on: Vec<Rest>,
    /// When the readings behind it were taken.
    observed_at: Timestamp,
}

/// One store outside the home, and what of the home it held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rest {
    /// Where the store is.
    pub repository: PathBuf,
    /// How many of the home's commits it covered. Exact.
    pub commits: usize,
    /// The first [`SAMPLE`] of them, newest first. A sample, and the count is the fact.
    pub sample: Vec<Oid>,
}

impl Proof {
    /// Each store this proof rests on, in path order.
    #[must_use]
    pub fn rests_on(&self) -> &[Rest] {
        &self.rests_on
    }

    /// When the readings behind it were taken.
    #[must_use]
    pub const fn observed_at(&self) -> Timestamp {
        self.observed_at
    }

    /// The record a row keeps of this proof: each store, with the refs there that reach the
    /// commits.
    #[must_use]
    pub fn record(&self) -> Vec<Outside> {
        self.rests_on
            .iter()
            .map(|rest| Outside {
                repository: rest.repository.clone(),
                references: Git::at(&rest.repository).reaching(&rest.sample, SAMPLE),
                commits: rest.commits,
            })
            .collect()
    }
}

/// Decide whether the contracted loss set of one home is completely readable outside it.
#[must_use]
pub fn judge(set: &LossSet, evidence: &Evidence) -> Verdict {
    let mut refusals: Vec<Loss> = Vec::new();
    let mut unread: Vec<Unread> = Vec::new();
    for group in set.paths.iter().filter(|group| group.held.refuses()) {
        refusals.push(Loss {
            needs: Needs::UniqueLoss,
            detail: format!("{} ({})", group.held.label(), group.count),
        });
    }
    for group in &set.commits {
        match group.copies.needs() {
            Some(Needs::UnknownEvidence) => {
                unread.push(Unread { why: counted(&group.copies, group.count) });
            }
            Some(needs) => {
                refusals.push(Loss { needs, detail: counted(&group.copies, group.count) });
            }
            None => {}
        }
    }
    refusals.extend(joint(set, &evidence.set));
    match blocked(evidence) {
        Some(Blocking::Standing(detail)) => {
            refusals.push(Loss { needs: Needs::BlockingRuntime, detail });
        }
        Some(Blocking::Unread(why)) => unread.push(Unread { why }),
        None => {}
    }
    refusals.sort_by_key(|one| one.needs);
    if !refusals.is_empty() {
        return Verdict::Unsafe { lost: refusals, unread };
    }
    if !unread.is_empty() {
        return Verdict::Unknown(unread);
    }
    Verdict::Safe(proof(set, evidence.read_at))
}

/// Read the loss set of the home at `path`: what its working tree holds.
///
/// # Errors
/// [`crate::Error::Git`] when the status could not be read, and
/// [`crate::Error::NotARepository`] when `path` is not a repository. A directory nobody
/// could read has no loss set rather than an empty one, because a reading nobody took is
/// not a reading that found nothing.
pub fn loss_set(path: &Path, fate: Fate) -> crate::Result<LossSet> {
    let git = Git::open(path)?;
    Ok(LossSet {
        home: path.to_path_buf(),
        paths: assess::working(&git.status()?, fate, &[]),
        commits: Vec::new(),
    })
}

fn counted(copies: &Copies, count: usize) -> String {
    copies.detail(count)
}

/// The losses the set adds, and none of the ones the home already had.
#[must_use]
pub fn joint(loss: &LossSet, set: &[PathBuf]) -> Vec<Loss> {
    loss.commits
        .iter()
        .filter_map(|group| {
            let Copies::SecondLocalCopy { held_by } = &group.copies else { return None };
            if survives(held_by, set) {
                return None;
            }
            Some(Loss {
                needs: Needs::UniqueLoss,
                detail: format!(
                    "{} {} whose only other copy is in {}, which the same removal takes",
                    group.count,
                    if group.count == 1 { "commit" } else { "commits" },
                    held_by.display()
                ),
            })
        })
        .collect()
}

fn survives(store: &Path, set: &[PathBuf]) -> bool {
    let store = paths::resolve(store);
    !set.iter().any(|home| paths::resolve(home) == store)
}

enum Blocking {
    /// Processes Nodal did not start stand in the home, named.
    Standing(String),
    /// The process table could not be read, and why.
    Unread(String),
}

fn blocked(evidence: &Evidence) -> Option<Blocking> {
    let runtime = evidence.runtime.as_ref()?;
    Some(match assess::unmovable(runtime)? {
        Unmovable::Standing(standing) => {
            let named: Vec<String> = standing.iter().take(SAMPLE).map(Standing::label).collect();
            Blocking::Standing(named.join(", "))
        }
        Unmovable::Unread(note) => {
            Blocking::Unread(format!("the process table could not be read: {}", note.why))
        }
    })
}

fn proof(loss: &LossSet, observed_at: Timestamp) -> Proof {
    let mut found: BTreeMap<PathBuf, (usize, Vec<Oid>)> = BTreeMap::new();
    for group in loss.commits.iter().filter(|group| group.copies.survives()) {
        for repository in holders(&group.copies) {
            let seen = found.entry(repository).or_insert((0, Vec::new()));
            seen.0 += group.count;
            seen.1.extend(group.sample.iter().cloned());
        }
    }
    let rests_on = found
        .into_iter()
        .map(|(repository, (commits, sample))| Rest { repository, commits, sample })
        .collect();
    Proof { rests_on, observed_at }
}

fn holders(copies: &Copies) -> Vec<PathBuf> {
    match copies {
        Copies::SecondLocalCopy { held_by } => vec![held_by.clone()],
        Copies::RemoteProved { witness } => witness.by().to_vec(),
        Copies::OnlyHere { .. } | Copies::NotChecked { .. } => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::path::PathBuf;

    use super::{Evidence, LossSet, Verdict, judge};
    use crate::lifecycle::assess::{CommitGroup, Copies, Fate, Held, PathGroup};
    use crate::lifecycle::uniqueness::Witness;
    use crate::model::{Needs, Timestamp};

    fn at() -> Timestamp {
        Timestamp::parse("2026-09-23T09:00:00Z").unwrap()
    }

    fn set(commits: Vec<CommitGroup>, paths: Vec<PathGroup>) -> LossSet {
        LossSet { home: PathBuf::from("/w/home"), paths, commits }
    }

    fn commits(copies: Copies) -> CommitGroup {
        CommitGroup { copies, count: 2, sample: Vec::new() }
    }

    fn paths(held: Held) -> PathGroup {
        PathGroup {
            held,
            fate: Fate::Trashed,
            count: 1,
            sample: vec![PathBuf::from("src/main.rs")],
            bytes: None,
        }
    }

    fn judged(loss: &LossSet) -> Verdict {
        judge(loss, &Evidence::of_work(at()))
    }

    #[test]
    fn only_a_second_copy_or_a_proved_remote_is_safe() {
        let safe = [
            Copies::SecondLocalCopy { held_by: PathBuf::from("/w/project") },
            Copies::RemoteProved { witness: Witness::NoRemote },
        ];
        for copies in safe {
            assert!(judged(&set(vec![commits(copies.clone())], Vec::new())).safe(), "{copies:?}");
        }
        let only = judged(&set(
            vec![commits(Copies::OnlyHere { witness: Witness::NoRemote })],
            Vec::new(),
        ));
        assert!(matches!(only, Verdict::Unsafe { .. }), "{only:?}");
        let checked =
            judged(&set(vec![commits(Copies::not_checked(Witness::default()))], Vec::new()));
        assert!(matches!(checked, Verdict::Unknown(_)), "{checked:?}");
    }

    #[test]
    fn a_home_with_nothing_to_lose_rests_on_nothing() {
        let verdict = judged(&set(Vec::new(), Vec::new()));
        assert!(verdict.safe());
        let proof = verdict.proof().unwrap();
        assert_eq!(proof.rests_on(), []);
        assert_eq!(proof.observed_at(), at());
        assert_eq!(proof.record(), []);
    }

    #[test]
    fn only_the_paths_a_removal_loses_refuse() {
        for held in [Held::Uncommitted, Held::Untracked] {
            assert!(!judged(&set(Vec::new(), vec![paths(held)])).safe(), "{held:?}");
        }
        for held in [Held::LocalState, Held::Generated] {
            assert!(judged(&set(Vec::new(), vec![paths(held)])).safe(), "{held:?}");
        }
    }

    #[test]
    fn a_loss_and_an_unread_reading_are_both_reported() {
        let verdict = judged(&set(
            vec![commits(Copies::not_checked(Witness::default()))],
            vec![paths(Held::Untracked)],
        ));
        let Verdict::Unsafe { lost, unread } = &verdict else { panic!("{verdict:?}") };
        assert_eq!(lost.len(), 1);
        assert_eq!(unread.len(), 1);
        let ranked: Vec<Needs> = verdict.reasons().iter().map(|reason| reason.needs).collect();
        assert_eq!(ranked, [Needs::UniqueLoss, Needs::UnknownEvidence]);
        assert_eq!(verdict.top(), Needs::UniqueLoss);
    }

    #[test]
    fn a_copy_inside_the_set_is_discounted() {
        let held = PathBuf::from("/w/other");
        let loss =
            set(vec![commits(Copies::SecondLocalCopy { held_by: held.clone() })], Vec::new());
        assert!(judged(&loss).safe(), "safe on its own");
        let joint = judge(&loss, &Evidence { set: vec![held], ..Evidence::of_work(at()) });
        assert!(!joint.safe(), "{joint:?}");
        assert_eq!(joint.top(), Needs::UniqueLoss);
    }

    #[test]
    fn only_a_safe_verdict_carries_a_proof() {
        assert!(judged(&set(Vec::new(), Vec::new())).proof().is_some());
        assert!(judged(&set(Vec::new(), vec![paths(Held::Untracked)])).proof().is_none());
        assert!(
            judged(&set(vec![commits(Copies::not_checked(Witness::default()))], Vec::new()))
                .proof()
                .is_none()
        );
    }
}
