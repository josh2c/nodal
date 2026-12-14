//! What a destructive operation may believe already exists outside a unit home.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use crate::Result;
use crate::doctor::unique::{self, CloneReading, RemoteTip, Subject, Trusted, believed};
use crate::doctor::{inspect, origin};
use crate::git::refs::{REMOTE as ORIGIN, TRACKING};
use crate::git::{Git, Oid, fetched, refs, union};
use crate::lifecycle::uniqueness::{Unobserved, Unread};
use crate::model::Timestamp;

/// What this machine can prove already exists outside one home.
#[derive(Debug, Clone, Default)]
pub struct Elsewhere {
    /// Commits the checkout reaches from a ref of its own: a branch, a tag, a stash.
    pub own: Vec<Oid>,
    /// Commits the checkout holds under a reading of a remote that nothing vouched for,
    /// or with no ref on them at all.
    pub copies: Vec<Oid>,
    /// Commits a witnessed reading of the remote proves the remote still holds.
    pub remote: Vec<Oid>,
    /// The repositories whose reading of the remote was used. Empty means nothing on
    /// this machine read the remote, so nothing about the remote is proved.
    pub witnesses: Vec<PathBuf>,
    /// Whether the witness is the remote itself rather than another clone of it.
    pub direct: bool,
    /// The branches the witness's last fetch says nothing about, each with which of the
    /// two readings left it unanswered ([`Unobserved`]).
    pub unobserved: Vec<Unobserved>,
}

impl Elsewhere {
    /// Every commit another object store on this machine holds, however it names it.
    #[must_use]
    pub fn local(&self) -> Vec<Oid> {
        union(&self.own, &self.copies)
    }

    /// Every tip a removal may rest on: what the checkout keeps of its own accord, and
    /// what a dated observation of the remote proves.
    #[must_use]
    pub fn tips(&self) -> Vec<Oid> {
        union(&self.own, &self.remote)
    }
}

/// The project's own checkout, read once.
#[derive(Debug)]
pub struct Checkout {
    /// Where it is.
    path: PathBuf,
    /// What it can say about where its commits also live, or why it could not be read.
    reading: CloneReading,
    /// The grouping name of its `origin`, `None` when it has none to read.
    origin: Option<String>,
    /// The commits of its own tips that its object store really holds ([`stored`]).
    held: Vec<Oid>,
    /// Its own branches, read the first time a home needs them ([`Checkout::heads`]).
    heads: OnceLock<Vec<RemoteTip>>,
}

impl Checkout {
    /// Read the checkout at `path`.
    #[must_use]
    pub fn read(path: &Path) -> Self {
        let mut reading = inspect::reading(path);
        let path = path.to_path_buf();
        let mut origin = None;
        let mut held = Vec::new();
        if reading.unreadable.is_none() && !reading.shallow {
            origin = named(&path).map(|origin| origin.name);
            match stored(&path, &reading.tips) {
                Ok(found) => held = found,
                Err(why) => reading.unreadable = Some(why.to_string()),
            }
        }
        Self { path, reading, origin, held, heads: OnceLock::new() }
    }

    /// Where it is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn heads(&self) -> &[RemoteTip] {
        self.heads.get_or_init(|| unique::heads(&self.path))
    }
}

/// Everything this machine can say about where `home`'s commits also live.
#[must_use]
pub fn elsewhere(home: &Path, checkout: Option<&Checkout>, refs: &[refs::Ref]) -> Elsewhere {
    let Some(checkout) = checkout else {
        return Elsewhere::default();
    };
    let reading = &checkout.reading;
    if reading.unreadable.is_some() || reading.shallow {
        return Elsewhere::default();
    }
    let origin = named(home);
    let relation = relation(origin.as_ref().map(|origin| origin.name.as_str()), checkout);
    let subject = Subject {
        path: home.to_path_buf(),
        reading: CloneReading { remotes: unique::tracked_in(refs), ..CloneReading::default() },
    };
    let asked = Asked { checkout, origin, subject: &subject };
    let mut unobserved = Vec::new();
    let trusted = vouched(&asked, relation, reading.clone(), &mut unobserved);
    let Ok(held) = holdings(checkout, &trusted.tips) else {
        return Elsewhere::default();
    };
    let carried: BTreeSet<&Oid> = held.iter().collect();
    let own: Vec<Oid> = reading.own.iter().filter(|oid| carried.contains(oid)).cloned().collect();
    let remote: Vec<Oid> =
        trusted.tips.iter().filter(|oid| carried.contains(oid)).cloned().collect();
    let named: BTreeSet<&Oid> = own.iter().chain(&remote).collect();
    let copies: Vec<Oid> = held.iter().filter(|oid| !named.contains(oid)).cloned().collect();
    Elsewhere {
        own,
        copies,
        remote,
        witnesses: trusted.witnesses,
        direct: relation == Relation::IsTheRemote,
        unobserved,
    }
}

fn holdings<'a>(checkout: &'a Checkout, trusted: &[Oid]) -> Result<Cow<'a, [Oid]>> {
    let named: BTreeSet<&Oid> = checkout.reading.tips.iter().collect();
    let extra: Vec<Oid> = trusted.iter().filter(|oid| !named.contains(oid)).cloned().collect();
    if extra.is_empty() {
        return Ok(Cow::Borrowed(&checkout.held));
    }
    Ok(Cow::Owned(union(&checkout.held, &vouched_for(&checkout.path, &extra)?)))
}

fn vouched(
    asked: &Asked<'_>,
    relation: Relation,
    reading: CloneReading,
    unobserved: &mut Vec<Unobserved>,
) -> Trusted {
    let Some(witness) = witness(asked, relation, reading, unobserved) else {
        return Trusted::default();
    };
    believed(asked.subject, &[&witness])
}

struct Asked<'a> {
    /// The repository that may answer.
    checkout: &'a Checkout,
    /// The home's `origin`, read once: the url a record of a fetch is asked about, and
    /// the name the relation compares ([`Origin`]).
    origin: Option<Origin>,
    /// The home, and what was read of it.
    subject: &'a Subject,
}

fn witness(
    asked: &Asked<'_>,
    relation: Relation,
    mut reading: CloneReading,
    unobserved: &mut Vec<Unobserved>,
) -> Option<Subject> {
    match relation {
        Relation::SameRemote if reading.complete => {
            reading.remotes = observed(asked, unobserved)?;
        }
        Relation::IsTheRemote => reading.remotes = asked.checkout.heads().to_vec(),
        _ => return None,
    }
    Some(Subject { path: asked.checkout.path.clone(), reading })
}

fn observed(asked: &Asked<'_>, unobserved: &mut Vec<Unobserved>) -> Option<Vec<RemoteTip>> {
    let home = asked.subject.path.as_path();
    let url = &asked.origin.as_ref()?.url;
    let observation =
        fetched::last(&asked.checkout.path, url).filter(|read| !read.seen.is_empty())?;
    let tracks: BTreeSet<&str> =
        asked.checkout.reading.remotes.iter().map(|tip| tip.branch.as_str()).collect();
    let mut seen = Vec::new();
    for tip in &asked.subject.reading.remotes {
        let branch = tip.branch.clone();
        let tracking = format!("{TRACKING}{ORIGIN}/{branch}");
        let wrote = refs::last_moved(home, &tracking);
        match observation.branch(&branch) {
            Some(oid) if not_older(observation.at, wrote) => {
                seen.push(RemoteTip { branch, oid: oid.clone() });
            }
            None if strictly_later(observation.at, wrote) && !tracks.contains(branch.as_str()) => {}
            None if strictly_later(observation.at, wrote) => {
                unobserved.push(Unobserved { branch, reading: Unread::Unnamed });
            }
            _ => unobserved.push(Unobserved { branch, reading: Unread::Older }),
        }
    }
    Some(seen)
}

fn not_older(read: Timestamp, wrote: Option<Timestamp>) -> bool {
    wrote.is_none_or(|written| read >= written)
}

fn strictly_later(read: Timestamp, wrote: Option<Timestamp>) -> bool {
    wrote.is_none_or(|written| read > written)
}

fn stored(repo: &Path, tips: &[Oid]) -> Result<Vec<Oid>> {
    Git::at(repo).stores(tips)
}

fn vouched_for(repo: &Path, wanted: &[Oid]) -> Result<Vec<Oid>> {
    Git::at(repo).held(wanted)
}

/// Whether a repository that last heard from the remote at `heard` heard from it after
/// `home` last wrote its own record of that remote.
#[must_use]
pub fn read_since(home: &Path, heard: Option<SystemTime>) -> bool {
    match (heard, wrote_origin(home)) {
        (Some(read), Some(written)) => read > written,
        _ => false,
    }
}

fn wrote_origin(repo: &Path) -> Option<SystemTime> {
    let git_dir = repo.join(".git");
    if !git_dir.is_dir() {
        return None;
    }
    let mut newest = modified(&git_dir.join("packed-refs"));
    let mut pending = vec![git_dir.join("refs/remotes").join(ORIGIN)];
    while let Some(path) = pending.pop() {
        newest = newest.max(modified(&path));
        for entry in std::fs::read_dir(&path).into_iter().flatten().flatten() {
            pending.push(entry.path());
        }
    }
    newest
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
    /// Both were cloned from one remote.
    SameRemote,
    /// The home's `origin` is this checkout, which is how a project with no remote of
    /// its own is built.
    IsTheRemote,
    /// Neither, so the checkout answers for nothing out there.
    Unrelated,
}

fn relation(origin: Option<&str>, checkout: &Checkout) -> Relation {
    let Some(origin) = origin else {
        return Relation::Unrelated;
    };
    if checkout.origin.as_deref().is_some_and(|theirs| theirs == origin) {
        return Relation::SameRemote;
    }
    if resolved(&checkout.path).is_some_and(|path| origin::normalize(&path) == origin) {
        return Relation::IsTheRemote;
    }
    Relation::Unrelated
}

fn named(repo: &Path) -> Option<Origin> {
    let url = Git::at(repo).remote_url(ORIGIN).ok()??;
    let name = origin::normalize(&url);
    (!name.is_empty()).then_some(Origin { url, name })
}

#[derive(Debug, PartialEq, Eq)]
struct Origin {
    /// The url as the repository's configuration holds it.
    url: String,
    /// The spelling every clone of that remote shares.
    name: String,
}

fn resolved(path: &Path) -> Option<String> {
    Some(std::fs::canonicalize(path).ok()?.to_str()?.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
mod tests {
    use super::{Checkout, Relation, elsewhere, named, relation};

    #[test]
    fn a_path_that_is_not_a_repository_witnesses_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let absent = directory.path().join("gone");
        assert_eq!(named(&absent), None);
        let origin = named(&absent);
        let none = relation(
            origin.as_ref().map(|origin| origin.name.as_str()),
            &Checkout::read(directory.path()),
        );
        assert_eq!(none, Relation::Unrelated);
        assert_eq!(
            elsewhere(&absent, Some(&Checkout::read(&absent)), &[]).witnesses,
            [] as [std::path::PathBuf; 0]
        );
    }

    #[test]
    fn a_home_with_no_checkout_to_ask_believes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let read = elsewhere(directory.path(), None, &[]);
        assert!(read.tips().is_empty(), "{read:?}");
        assert!(read.witnesses.is_empty(), "{read:?}");
    }
}
