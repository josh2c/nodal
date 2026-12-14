//! Materialization: how a unit home is made from a base.

mod backends;
mod host;
mod policy;
pub mod sharing;

pub use crate::workspace::backends::{apfs, copy, reflink, tree, walk, xattr};
pub use crate::workspace::host::{home, meta, remove, shared};
pub use crate::workspace::policy::{exclude, prune, relocate, tracked};

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::error::Result;
pub use exclude::Excludes;
use sharing::{Shares, Sharing};

/// What a clone left behind. Every count is of entries in the source tree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Regular files put across one at a time.
    pub files: usize,
    /// Directories the copier made itself.
    pub directories: usize,
    /// Symbolic links recreated.
    pub symlinks: usize,
    /// Files that are a second name for a file already copied.
    pub hardlinks: usize,
    /// Extended attributes carried over.
    pub attributes: usize,
    /// Entries the exclusion list left out.
    pub excluded: usize,
    /// Files whose blocks could not be shared, so their bytes were copied.
    pub copied: usize,
    /// Bytes the clone holds, as the source counts them. On a backend that shares
    /// blocks, almost none of them are new bytes on the disk.
    pub bytes: u64,
}

/// How a tree is copied onto one filesystem.
pub trait Materializer {
    /// Backend display name.
    fn name(&self) -> &'static str;

    /// Whether this platform supports this backend.
    fn available(&self) -> bool;

    /// Whether clones share underlying data blocks.
    fn shares_blocks(&self) -> bool;

    /// Filesystem type name hosting `directory`.
    fn filesystem(&self, directory: &Path) -> Option<String>;

    /// Probe whether a single file clone works between `source` and `destination`.
    ///
    /// # Errors
    /// Returns the underlying OS I/O error if cloning fails.
    fn clone_probe(&self, source: &Path, destination: &Path) -> std::io::Result<()>;

    /// Clone `source` to `destination` skipping `exclude` using `workers` threads.
    ///
    /// # Errors
    /// Propagates filesystem or destination errors.
    fn clone_tree_on(
        &self,
        source: &Path,
        destination: &Path,
        exclude: &Excludes,
        workers: usize,
    ) -> Result<Report>;

    /// Clone `source` to `destination` skipping `exclude` with default worker count.
    ///
    /// # Errors
    /// Propagates filesystem or destination errors.
    fn clone_tree(&self, source: &Path, destination: &Path, exclude: &Excludes) -> Result<Report> {
        self.clone_tree_on(source, destination, exclude, tree::workers())
    }
}

fn backends() -> [Box<dyn Materializer>; 3] {
    [Box::new(apfs::ApfsClonefile), Box::new(reflink::ReflinkCopy), Box::new(copy::CopyFallback)]
}

pub(crate) fn sharing_backend() -> Option<Box<dyn Materializer>> {
    backends().into_iter().find(|backend| backend.available() && backend.shares_blocks())
}

/// The backend that makes the cheapest copy, from the answer recorded for the state
/// root.
#[must_use]
pub fn select_backend(record: &Sharing) -> Box<dyn Materializer> {
    if record.shares == Shares::Yes
        && let Some(backend) = sharing_backend()
    {
        return backend;
    }
    tracing::warn!(
        root = %record.root.display(),
        answer = record.shares.word(),
        "nodal does not share blocks at the state root, so each unit home costs its own disk"
    );
    Box::new(copy::CopyFallback)
}

pub(crate) fn nearest(path: &Path) -> Option<&Path> {
    let mut candidate = Some(path);
    while let Some(path) = candidate {
        if path.is_dir() {
            return Some(path);
        }
        candidate = path.parent().filter(|parent| !parent.as_os_str().is_empty());
    }
    None
}

const PROBE_BYTES: usize = 4096;

const PROBE_PREFIX: &str = ".nodal-sharing-";

pub(crate) fn probe_sharing(
    directory: &Path,
    clone: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Shares {
    sweep(directory);
    let (source, destination) = probe_paths(directory);
    let answer = ask(&source, &destination, clone);
    drop(std::fs::remove_file(&destination));
    drop(std::fs::remove_file(&source));
    tracing::debug!(
        directory = %directory.display(),
        answer = answer.word(),
        "asked whether blocks can be shared here"
    );
    answer
}

fn ask(
    source: &Path,
    destination: &Path,
    clone: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Shares {
    if let Err(error) = write_probe(source) {
        return Shares::could_not_ask(&error);
    }
    match clone(source, destination) {
        Ok(()) => Shares::Yes,
        Err(error) if unanswered(&error) => Shares::could_not_ask(&error),
        Err(_) => Shares::No,
    }
}

fn unanswered(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{
        Interrupted, NotFound, PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, StorageFull,
        WouldBlock,
    };
    matches!(
        error.kind(),
        PermissionDenied
            | ReadOnlyFilesystem
            | StorageFull
            | QuotaExceeded
            | WouldBlock
            | Interrupted
            | NotFound
    )
}

const PROBE_STALE: Duration = Duration::from_secs(60);

fn sweep(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(PROBE_PREFIX) && stale(&entry) {
            drop(std::fs::remove_file(entry.path()));
        }
    }
}

fn stale(entry: &std::fs::DirEntry) -> bool {
    entry
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|written| SystemTime::now().duration_since(written).ok())
        .is_some_and(|age| age >= PROBE_STALE)
}

fn probe_paths(directory: &Path) -> (PathBuf, PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0, |since| since.as_nanos());
    let unique = format!("{}-{}-{nanos}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    (
        directory.join(format!("{PROBE_PREFIX}from-{unique}")),
        directory.join(format!("{PROBE_PREFIX}to-{unique}")),
    )
}

fn write_probe(source: &Path) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(source)?;
    file.write_all(&[0; PROBE_BYTES])?;
    file.sync_all()
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail by panicking")]
mod tests {
    use std::io::{Error, ErrorKind};
    use std::path::Path;

    use super::sharing::{Shares, Sharing};
    use super::{
        Materializer, backends, copy::CopyFallback, nearest, probe_sharing, select_backend,
        sharing_backend,
    };
    use crate::model::Timestamp;

    fn record(shares: Shares) -> Sharing {
        Sharing {
            root: Path::new("/home/j/.nodal").to_path_buf(),
            filesystem: Some(String::from("btrfs")),
            shares,
            probed_at: Timestamp::now(),
            device: Some(66),
        }
    }

    #[test]
    fn the_last_backend_works_everywhere() {
        let last = backends().into_iter().next_back().expect("a last backend");
        assert!(last.available(), "the fallback must work on every platform");
        assert!(!last.shares_blocks(), "the fallback copies bytes");
        assert_eq!(last.name(), CopyFallback.name());
    }

    #[test]
    fn one_backend_shares_blocks_on_this_platform() {
        let sharing = sharing_backend();
        assert_eq!(sharing.is_some(), cfg!(any(target_os = "linux", target_os = "macos")));
        if let Some(backend) = sharing {
            assert!(backend.available() && backend.shares_blocks());
        }
    }

    #[test]
    fn a_record_that_shares_blocks_gets_the_backend_that_shares_them() {
        let chosen = select_backend(&record(Shares::Yes));
        let expected = sharing_backend().map_or_else(|| CopyFallback.name(), |ours| ours.name());
        assert_eq!(chosen.name(), expected);
    }

    #[test]
    fn every_other_answer_copies_the_bytes() {
        for answer in
            [Shares::No, Shares::could_not_ask(&Error::from(ErrorKind::ReadOnlyFilesystem))]
        {
            assert_eq!(select_backend(&record(answer)).name(), CopyFallback.name());
        }
    }

    fn probe(directory: &Path, answer: std::io::Result<()>) -> Shares {
        probe_sharing(directory, |source, destination| {
            assert_eq!(source.parent(), Some(directory), "the probe writes where it was asked");
            assert!(source.is_file(), "the clone is offered a file that exists");
            assert!(!destination.exists(), "and a destination that does not");
            answer?;
            std::fs::write(destination, b"cloned")
        })
    }

    #[test]
    fn a_directory_whose_clone_succeeds_shares_blocks() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        assert_eq!(probe(directory.path(), Ok(())), Shares::Yes);
    }

    #[test]
    fn a_directory_whose_clone_is_refused_does_not_share_blocks() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        assert_eq!(probe(directory.path(), Err(Error::from(ErrorKind::Unsupported))), Shares::No);
    }

    #[test]
    fn a_clone_that_could_not_run_is_not_an_answer() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        for kind in [ErrorKind::WouldBlock, ErrorKind::StorageFull, ErrorKind::PermissionDenied] {
            let answer = probe(directory.path(), Err(Error::from(kind)));
            assert!(matches!(answer, Shares::CouldNotAsk { .. }), "{kind:?}: {answer:?}");
        }
    }

    #[test]
    fn a_probe_leaves_nothing_behind() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        for answer in [Ok(()), Err(Error::from(ErrorKind::Unsupported))] {
            probe(directory.path(), answer);
            let left: Vec<_> = std::fs::read_dir(directory.path())
                .expect("a readable directory")
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .collect();
            assert!(left.is_empty(), "{left:?}");
        }
    }

    #[test]
    fn a_probe_clears_what_a_killed_probe_left_and_nothing_newer() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let orphan = directory.path().join(format!("{}orphan", super::PROBE_PREFIX));
        let running = directory.path().join(format!("{}running", super::PROBE_PREFIX));
        for path in [&orphan, &running] {
            std::fs::write(path, b"a probe's file").expect("a file");
        }
        age(&orphan, super::PROBE_STALE * 2);

        assert_eq!(probe(directory.path(), Ok(())), Shares::Yes);
        assert!(!orphan.exists(), "a killed probe's file is still there");
        assert!(running.is_file(), "a probe running now had its file taken");
    }

    fn age(path: &Path, age: std::time::Duration) {
        let then = std::time::SystemTime::now() - age;
        let file = std::fs::File::options().write(true).open(path).expect("a writable file");
        file.set_modified(then).expect("a file whose time can be set");
    }

    #[test]
    fn a_directory_that_cannot_be_written_to_could_not_be_asked() {
        let missing = std::env::temp_dir().join("nodal-no-such-directory-for-a-probe");
        let answer = probe_sharing(&missing, |_, _| Ok(()));
        let Shares::CouldNotAsk { errno, why } = answer else {
            panic!("a directory that is not there answered {answer:?}");
        };
        assert_eq!(errno, Some(libc::ENOENT));
        assert_ne!(why, "");
    }

    #[test]
    fn the_nearest_existing_ancestor_is_where_a_question_is_asked() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let unmade = directory.path().join("home").join("deeper");
        assert_eq!(nearest(&unmade), Some(directory.path()));
        assert_eq!(nearest(directory.path()), Some(directory.path()));
    }

    #[test]
    fn a_regular_file_is_not_where_a_question_is_asked() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let file = directory.path().join("registry.db");
        std::fs::write(&file, b"not a directory").expect("a file");
        assert_eq!(nearest(&file), Some(directory.path()));
        assert_eq!(nearest(&file.join("under")), Some(directory.path()));
    }

    #[test]
    #[cfg(unix)]
    fn a_dangling_link_is_not_where_a_question_is_asked() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let link = directory.path().join("state");
        std::os::unix::fs::symlink(directory.path().join("gone"), &link).expect("a link");
        assert_eq!(nearest(&link), Some(directory.path()));
    }

    #[test]
    fn a_relative_path_with_no_ancestor_has_nowhere_to_ask() {
        assert_eq!(nearest(Path::new("no/such/relative/path")), None);
    }
}
