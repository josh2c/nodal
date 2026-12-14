//! Whether a clone holds commits nothing else on this machine holds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::git::refs::{DEFAULT, HEADS, REMOTE as ORIGIN, TRACKING};
use crate::git::{Git, Oid};

/// One remote-tracking ref: which branch of which remote, and the commit it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTip {
    /// The branch name, without the remote, as the remote spells it.
    pub branch: String,
    /// The commit the ref holds.
    pub oid: Oid,
}

/// What one clone can say, read once while the clone is inspected.
#[derive(Debug, Clone, Default)]
pub struct CloneReading {
    /// The commit HEAD names, `None` when the clone has no commit.
    pub head: Option<Oid>,
    /// Every ref tip. Each one is a commit this object store holds.
    pub tips: Vec<Oid>,
    /// The tips of the refs this clone holds of its own accord: a branch, a tag, a stash.
    pub own: Vec<Oid>,
    /// The remote-tracking refs, which say what this clone last saw of a remote.
    pub remotes: Vec<RemoteTip>,
    /// When this clone last heard from a remote, `None` when that cannot be read.
    pub heard: Option<SystemTime>,
    /// Whether this clone fetches every branch, and so can say that one is gone.
    pub complete: bool,
    /// Whether the object store is shallow, which makes it no proof of anything.
    pub shallow: bool,
    /// Why this clone could not be read, `None` when it was.
    pub unreadable: Option<String>,
}

/// What this run proved about one clone: how much of it is nowhere else, and why it could
/// not be checked when it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proved {
    /// Commits of HEAD that no remote-tracking ref this run trusts already holds.
    pub off_remote: Option<usize>,
    /// Commits of HEAD that no other copy on this machine holds.
    pub only_copy: Option<usize>,
    /// Why the proof was not made, `None` when it was.
    pub unchecked: Option<String>,
    /// The clones whose reading of the remote was used to check this one's refs.
    pub witnesses: Vec<PathBuf>,
}

const UNWITNESSED: &str = "no clone of this remote here heard from it more recently, so this clone's own \
     remote-tracking refs could not be checked";

impl Proved {
    fn unchecked(why: impl Into<String>) -> Self {
        Self {
            off_remote: None,
            only_copy: None,
            unchecked: Some(why.into()),
            witnesses: Vec::new(),
        }
    }

    fn empty() -> Self {
        Self { off_remote: Some(0), only_copy: Some(0), unchecked: None, witnesses: Vec::new() }
    }
}

/// One clone and what it can say.
#[derive(Debug, Clone)]
pub struct Subject {
    /// The working tree.
    pub path: PathBuf,
    /// What was read from it.
    pub reading: CloneReading,
}

/// Prove, for each clone of one group, what it is the only copy of.
#[must_use]
pub fn prove(subjects: &[Subject]) -> Vec<Proved> {
    let elsewhere = held_by_others(subjects);
    subjects
        .iter()
        .enumerate()
        .map(|(index, subject)| one(subject, &trusted(subjects, index), &elsewhere[index]))
        .collect()
}

fn confirmed(subject: &Subject, witnesses: &[&Subject]) -> Vec<Oid> {
    let mine: Vec<Oid> = subject.reading.remotes.iter().map(|tip| tip.oid.clone()).collect();
    if mine.is_empty() {
        return Vec::new();
    }
    for witness in witnesses {
        let git = Git::at(&witness.path);
        let theirs: Vec<Oid> = witness.reading.remotes.iter().map(|tip| tip.oid.clone()).collect();
        let Ok(stored) = git.stores(&mine) else {
            continue;
        };
        let Ok(gone) = git.among_outside(&stored, &theirs) else {
            continue;
        };
        let gone: BTreeSet<Oid> = gone.into_iter().collect();
        return stored.into_iter().filter(|oid| !gone.contains(oid)).collect();
    }
    Vec::new()
}

fn one(subject: &Subject, trusted: &Trusted, elsewhere: &[Oid]) -> Proved {
    if let Some(why) = &subject.reading.unreadable {
        return Proved::unchecked(why.clone());
    }
    let Some(head) = &subject.reading.head else {
        return Proved::empty();
    };
    let git = Git::at(&subject.path);
    if trusted.witnesses.is_empty() && !subject.reading.remotes.is_empty() {
        return unwitnessed(&git, head, elsewhere);
    }
    let off_remote = match git.count_outside(head.as_str(), &trusted.tips) {
        Ok(count) => count,
        Err(error) => return Proved::unchecked(error.to_string()),
    };
    let witnesses = trusted.witnesses.clone();
    if off_remote == 0 {
        return Proved { off_remote: Some(0), only_copy: Some(0), unchecked: None, witnesses };
    }
    let mut anywhere: Vec<Oid> = trusted.tips.clone();
    anywhere.extend_from_slice(elsewhere);
    match git.count_outside(head.as_str(), &anywhere) {
        Ok(only_copy) => Proved {
            off_remote: Some(off_remote),
            only_copy: Some(only_copy),
            unchecked: None,
            witnesses,
        },
        Err(error) => Proved::unchecked(error.to_string()),
    }
}

fn unwitnessed(git: &Git, head: &Oid, elsewhere: &[Oid]) -> Proved {
    match git.count_outside(head.as_str(), elsewhere) {
        Ok(0) => {
            Proved { off_remote: None, only_copy: Some(0), unchecked: None, witnesses: Vec::new() }
        }
        Ok(_) => Proved::unchecked(UNWITNESSED),
        Err(error) => Proved::unchecked(error.to_string()),
    }
}

/// What this run is willing to believe the remote holds, and who vouched for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trusted {
    /// The commits a checked remote-tracking ref holds.
    pub tips: Vec<Oid>,
    /// The clones whose reading of the remote was used. Empty means nothing checked it.
    pub witnesses: Vec<PathBuf>,
}

fn trusted(subjects: &[Subject], index: usize) -> Trusted {
    believed(&subjects[index], &freshest(subjects, index))
}

/// What a reading of the remote proves for one checkout, when the remote is on this disk.
#[derive(Debug, Clone)]
pub struct Read {
    /// The tips a commit is counted against.
    pub tips: Vec<Oid>,
    /// Whether a reading of the remote itself stood behind them.
    pub checked: bool,
}

/// What one repository's rows are counted against: the remote itself where it can be read,
/// and this repository's own record of it where it cannot.
#[must_use]
pub fn seen(root: &Path) -> Read {
    match read_directly(root) {
        Some(trusted) => Read { tips: trusted.tips, checked: true },
        None => Read { tips: Git::at(root).seen_on_remotes().unwrap_or_default(), checked: false },
    }
}

/// Two `for-each-ref` and one `git remote get-url`, and nothing else. It is asked once per
/// repository a report covers, so what it reads is what the answer needs: the branches the
/// remote has, and the branches this checkout tracks of it. A full reading of the checkout
/// would answer the same question and cost four more invocations per repository.
#[must_use]
pub fn read_directly(checkout: &Path) -> Option<Trusted> {
    let remote = local(checkout, &Git::at(checkout).remote_url(ORIGIN).ok()??)?;
    let remote = remote.as_path();
    let theirs = heads(remote);
    if theirs.is_empty() {
        return None;
    }
    let reading = |remotes| CloneReading { remotes, ..CloneReading::default() };
    let subject = Subject { path: checkout.to_path_buf(), reading: reading(tracked(checkout)) };
    let witness = Subject { path: remote.to_path_buf(), reading: reading(theirs) };
    Some(believed(&subject, &[&witness]))
}

fn local(checkout: &Path, url: &str) -> Option<PathBuf> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let named = match trimmed.strip_prefix(FILE) {
        Some(path) => path,
        None if trimmed.split_once("://").is_some() => return None,
        None if scp_like(trimmed) => return None,
        None => trimmed,
    };
    let path = Path::new(named);
    Some(if path.is_absolute() { path.to_path_buf() } else { checkout.join(path) })
}

const FILE: &str = "file://";

fn scp_like(url: &str) -> bool {
    url.find(':').is_some_and(|colon| url.find('/').is_none_or(|slash| colon < slash))
}

/// What this repository last saw of `origin`, branch by branch. One `for-each-ref`.
#[must_use]
pub fn tracked(checkout: &Path) -> Vec<RemoteTip> {
    let prefix = format!("{TRACKING}{ORIGIN}/");
    tracked_in(&Git::at(checkout).list_refs(&prefix).unwrap_or_default())
}

/// The same, read out of a listing somebody else already took.
#[must_use]
pub fn tracked_in(refs: &[crate::git::refs::Ref]) -> Vec<RemoteTip> {
    let prefix = format!("{TRACKING}{ORIGIN}/");
    refs.iter()
        .filter_map(|reference| {
            let branch = reference.name.strip_prefix(&prefix)?.to_owned();
            (branch != DEFAULT).then_some(RemoteTip { branch, oid: reference.oid.clone() })
        })
        .collect()
}

/// A repository's own branches, read as the tips a clone of it would fetch.
#[must_use]
pub fn heads(repo: &Path) -> Vec<RemoteTip> {
    Git::at(repo)
        .list_refs(HEADS)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|reference| {
            let branch = reference.name.strip_prefix(HEADS)?.to_owned();
            Some(RemoteTip { branch, oid: reference.oid })
        })
        .collect()
}

/// The doctrine itself: what one repository's own remote-tracking refs are worth once
/// `witnesses` have checked them.
#[must_use]
pub fn believed(subject: &Subject, witnesses: &[&Subject]) -> Trusted {
    if witnesses.is_empty() {
        return Trusted::default();
    }
    let mut tips: Vec<Oid> = subject
        .reading
        .remotes
        .iter()
        .filter_map(|tip| witnessed(witnesses, &tip.branch))
        .collect();
    tips.extend(confirmed(subject, witnesses));
    tips.sort_unstable();
    tips.dedup();
    Trusted { tips, witnesses: witnesses.iter().map(|witness| witness.path.clone()).collect() }
}

fn witnessed(witnesses: &[&Subject], branch: &str) -> Option<Oid> {
    witnesses
        .iter()
        .flat_map(|witness| witness.reading.remotes.iter())
        .find(|tip| tip.branch == branch)
        .map(|tip| tip.oid.clone())
}

fn freshest(subjects: &[Subject], index: usize) -> Vec<&Subject> {
    let subject = &subjects[index];
    let candidates: Vec<&Subject> = subjects
        .iter()
        .enumerate()
        .filter(|(other, candidate)| *other != index && fresher(&candidate.reading, subject))
        .map(|(_, candidate)| candidate)
        .collect();
    let latest = candidates.iter().filter_map(|candidate| candidate.reading.heard).max();
    let Some(latest) = latest else {
        return Vec::new();
    };
    candidates.into_iter().filter(|candidate| candidate.reading.heard == Some(latest)).collect()
}

fn fresher(candidate: &CloneReading, subject: &Subject) -> bool {
    if !candidate.complete || candidate.unreadable.is_some() {
        return false;
    }
    match (candidate.heard, subject.reading.heard) {
        (Some(later), Some(earlier)) => later > earlier,
        _ => false,
    }
}

fn held_by_others(subjects: &[Subject]) -> Vec<Vec<Oid>> {
    let mut holders: BTreeMap<&Oid, usize> = BTreeMap::new();
    let mine: Vec<BTreeSet<&Oid>> = subjects
        .iter()
        .map(|subject| {
            if witnessable(&subject.reading) {
                subject.reading.tips.iter().collect()
            } else {
                BTreeSet::new()
            }
        })
        .collect();
    for tips in &mine {
        for oid in tips {
            *holders.entry(oid).or_default() += 1;
        }
    }
    mine.iter()
        .map(|tips| {
            holders
                .iter()
                .filter(|(oid, held)| **held > usize::from(tips.contains(*oid)))
                .map(|(oid, _)| (*oid).clone())
                .collect()
        })
        .collect()
}

fn witnessable(reading: &CloneReading) -> bool {
    !reading.shallow && reading.unreadable.is_none()
}

const HEARD: [&str; 2] = ["FETCH_HEAD", "refs/remotes"];

/// When this clone last heard from a remote.
#[must_use]
pub fn heard(path: &Path) -> Option<SystemTime> {
    let git_dir = path.join(".git");
    if !git_dir.is_dir() {
        return None;
    }
    HEARD
        .iter()
        .filter_map(|name| std::fs::metadata(git_dir.join(name)).ok()?.modified().ok())
        .max()
}

/// Whether these refspecs bring in every branch of the remote.
#[must_use]
pub fn complete(refspecs: &[String]) -> bool {
    refspecs.iter().any(|spec| spec.contains("refs/heads/*"))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail by panicking")]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use super::{
        CloneReading, RemoteTip, Subject, complete, fresher, held_by_others, tracked_in, trusted,
    };
    use crate::git::Oid;
    use crate::git::refs::Ref;

    fn reference(name: &str, seed: u8) -> Ref {
        Ref {
            name: name.to_owned(),
            oid: Oid::parse(&format!("{seed:02x}").repeat(20)).expect("a well formed id"),
        }
    }

    #[test]
    fn a_remote_ref_gives_up_its_remote_and_keeps_its_branch() {
        let tips = [reference("refs/remotes/origin/nodal/doctor", 1)];
        let remotes = tracked_in(&tips);
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0].branch, "nodal/doctor");
    }

    #[test]
    fn a_ref_of_another_remote_says_nothing_about_origin() {
        let tips = [
            reference("refs/remotes/backup/main", 1),
            reference("refs/remotes/upstream/main", 2),
            reference("refs/remotes/origin/main", 3),
        ];
        let remotes = tracked_in(&tips);
        assert_eq!(remotes.len(), 1, "only origin is read: {remotes:?}");
        assert_eq!(remotes[0].oid, reference("refs/remotes/origin/main", 3).oid);
    }

    #[test]
    fn the_default_branch_pointer_is_not_a_branch() {
        let tips = [reference("refs/remotes/origin/HEAD", 1)];
        assert_eq!(tracked_in(&tips), []);
    }

    #[test]
    fn a_local_branch_is_not_a_remote_tip() {
        let tips = [reference("refs/heads/main", 1)];
        assert_eq!(tracked_in(&tips), []);
    }

    fn oid(seed: u8) -> Oid {
        Oid::parse(&format!("{seed:02x}").repeat(20)).expect("a well formed id")
    }

    fn subject(name: &str, reading: CloneReading) -> Subject {
        Subject { path: name.into(), reading }
    }

    fn clone_of(branch: &str, seed: u8, seconds: u64) -> CloneReading {
        CloneReading {
            head: Some(oid(seed)),
            tips: vec![oid(seed)],
            own: vec![oid(seed)],
            remotes: vec![RemoteTip { branch: branch.to_owned(), oid: oid(seed) }],
            heard: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            complete: true,
            shallow: false,
            unreadable: None,
        }
    }

    #[test]
    fn a_fresher_witness_without_the_branch_takes_the_ref_away() {
        let old = subject("old", clone_of("gone", 1, 100));
        let new = subject("new", clone_of("main", 2, 200));
        assert!(trusted(&[old, new], 0).tips.is_empty(), "a deleted branch is not proof of a push");
    }

    #[test]
    fn a_rewritten_branch_is_read_at_the_freshest_tip() {
        let old = subject("old", clone_of("main", 1, 100));
        let new = subject("new", clone_of("main", 2, 200));
        assert_eq!(trusted(&[old, new], 0).tips, vec![oid(2)], "the old tip is not the remote");
    }

    #[test]
    fn a_ref_no_fresher_clone_can_check_is_not_believed() {
        let alone = subject("alone", clone_of("main", 1, 100));
        let older = subject("older", clone_of("other", 2, 50));
        let trusted = trusted(&[alone, older], 0);
        assert!(trusted.tips.is_empty(), "an unchecked ref proves nothing: {trusted:?}");
        assert!(trusted.witnesses.is_empty(), "{trusted:?}");
    }

    #[test]
    fn the_clone_that_checked_a_ref_is_named() {
        let old = subject("old", clone_of("main", 1, 100));
        let new = subject("new", clone_of("main", 2, 200));
        let trusted = trusted(&[old, new], 0);
        assert_eq!(trusted.witnesses, vec![PathBuf::from("new")]);
    }

    #[test]
    fn a_slightly_fresher_clone_does_not_outvote_the_freshest_one() {
        let stale = subject("stale", clone_of("gone", 1, 100));
        let mut nearly = clone_of("main", 2, 110);
        nearly.remotes.push(RemoteTip { branch: String::from("gone"), oid: oid(1) });
        let today = subject("today", clone_of("main", 3, 900));
        let subjects = [stale, subject("nearly", nearly), today];
        assert!(trusted(&subjects, 0).tips.is_empty(), "the freshest clone has no such branch");
    }

    #[test]
    fn an_older_clone_is_not_a_witness() {
        let subject_ = subject("subject", clone_of("main", 1, 200));
        let older = clone_of("other", 2, 100);
        assert!(!fresher(&older, &subject_));
    }

    #[test]
    fn a_single_branch_clone_is_not_a_witness() {
        let subject_ = subject("subject", clone_of("main", 1, 100));
        let mut narrow = clone_of("other", 2, 200);
        narrow.complete = false;
        assert!(!fresher(&narrow, &subject_));
        assert!(!complete(&[String::from("+refs/heads/main:refs/remotes/origin/main")]));
        assert!(complete(&[String::from("+refs/heads/*:refs/remotes/origin/*")]));
    }

    #[test]
    fn a_tip_two_clones_share_is_held_elsewhere_for_both_of_them() {
        let shared = oid(7);
        let left =
            subject("left", CloneReading { tips: vec![shared.clone()], ..CloneReading::default() });
        let right = subject(
            "right",
            CloneReading { tips: vec![shared.clone()], ..CloneReading::default() },
        );
        let held = held_by_others(&[left, right]);
        assert_eq!(held[0], vec![shared.clone()]);
        assert_eq!(held[1], vec![shared]);
    }

    #[test]
    fn a_tip_only_one_clone_holds_is_held_nowhere_else() {
        let lone = subject("lone", CloneReading { tips: vec![oid(7)], ..CloneReading::default() });
        let other =
            subject("other", CloneReading { tips: vec![oid(8)], ..CloneReading::default() });
        assert_eq!(held_by_others(&[lone, other])[0], vec![oid(8)]);
    }

    #[test]
    fn a_shallow_clone_stands_for_nothing() {
        let deep = subject("deep", CloneReading { tips: vec![oid(7)], ..CloneReading::default() });
        let shallow = subject(
            "shallow",
            CloneReading { tips: vec![oid(7)], shallow: true, ..CloneReading::default() },
        );
        assert_eq!(held_by_others(&[deep, shallow])[0], []);
    }
}
