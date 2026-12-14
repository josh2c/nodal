//! Consolidated submodules for `crates/nodal-core/src/workspace`.

/// The macOS backend: `clonefile(2)`.
pub mod apfs {
    use std::fs::Metadata;
    use std::path::Path;

    use super::super::tree::{Ops, Put, materialize};
    use super::super::{Excludes, Materializer, Report};
    use crate::error::Result;

    /// Shares the blocks of every file with the base it came from, on APFS.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct ApfsClonefile;

    impl Materializer for ApfsClonefile {
        fn name(&self) -> &'static str {
            "clonefile"
        }

        fn available(&self) -> bool {
            platform::AVAILABLE
        }

        fn shares_blocks(&self) -> bool {
            true
        }

        fn filesystem(&self, directory: &Path) -> Option<String> {
            platform::filesystem(directory)
        }

        fn clone_probe(&self, source: &Path, destination: &Path) -> std::io::Result<()> {
            platform::clone_probe(source, destination)
        }

        fn clone_tree_on(
            &self,
            source: &Path,
            destination: &Path,
            exclude: &Excludes,
            workers: usize,
        ) -> Result<Report> {
            materialize(source, destination, exclude, Ops { file: put }, workers)
        }
    }

    fn put(source: &Path, destination: &Path, metadata: &Metadata) -> Result<Put> {
        platform::clone(source, destination)?;
        Ok(Put { bytes: std::os::unix::fs::MetadataExt::size(metadata), shared: true })
    }

    #[cfg(target_os = "macos")]
    mod platform {
        use std::ffi::{CStr, CString};
        use std::os::unix::ffi::OsStrExt;
        use std::path::Path;

        use crate::error::{Error, Result};

        pub(crate) const AVAILABLE: bool = true;

        const CLONE_NOFOLLOW: u32 = 0x0001;

        pub(crate) fn filesystem(directory: &Path) -> Option<String> {
            name(directory)
        }

        fn name(path: &Path) -> Option<String> {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
            // SAFETY: `statfs` is a plain C structure, for which the call fills every
            // field this function reads.
            let mut answer: libc::statfs = unsafe { std::mem::zeroed() };
            // SAFETY: the path is a NUL-terminated C string that outlives the call.
            if unsafe { libc::statfs(path.as_ptr(), &raw mut answer) } != 0 {
                return None;
            }
            let bytes: Vec<u8> = answer
                .f_fstypename
                .iter()
                .take_while(|byte| **byte != 0)
                .map(|byte| u8::try_from(*byte).unwrap_or(0))
                .collect();
            String::from_utf8(bytes).ok()
        }

        pub(crate) fn clone(source: &Path, destination: &Path) -> Result<()> {
            let from = c_path(source).map_err(Error::io(source))?;
            let to = c_path(destination).map_err(Error::io(destination))?;
            call(&from, &to).map_err(Error::io(destination))
        }

        pub(crate) fn clone_probe(source: &Path, destination: &Path) -> std::io::Result<()> {
            call(&c_path(source)?, &c_path(destination)?)
        }

        fn call(from: &CStr, to: &CStr) -> std::io::Result<()> {
            // SAFETY: both paths are NUL-terminated C strings that outlive the call.
            if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } == 0 {
                return Ok(());
            }
            Err(std::io::Error::last_os_error())
        }

        fn c_path(path: &Path) -> std::io::Result<CString> {
            CString::new(path.as_os_str().as_bytes())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
        }
    }

    #[cfg(not(target_os = "macos"))]
    mod platform {
        use std::path::Path;

        use crate::error::{Error, Result};

        pub(crate) const AVAILABLE: bool = false;

        pub(crate) fn filesystem(_directory: &Path) -> Option<String> {
            None
        }

        pub(crate) fn clone_probe(_source: &Path, _destination: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
        }

        pub(crate) fn clone(source: &Path, _destination: &Path) -> Result<()> {
            Err(Error::MaterializeUnsupported { backend: "clonefile", path: source.to_path_buf() })
        }
    }
}

/// The backend that works everywhere: copy the bytes.
pub mod copy {
    use std::fs::Metadata;
    use std::path::Path;

    use super::super::tree::{Ops, Put, materialize};
    use super::super::{Excludes, Materializer, Report};
    use crate::error::{Error, Result};

    /// Copies the bytes of every file. Works on any filesystem.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct CopyFallback;

    impl Materializer for CopyFallback {
        fn name(&self) -> &'static str {
            "copy"
        }

        fn available(&self) -> bool {
            true
        }

        fn shares_blocks(&self) -> bool {
            false
        }

        fn filesystem(&self, _directory: &Path) -> Option<String> {
            None
        }

        fn clone_probe(&self, _source: &Path, _destination: &Path) -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "the fallback backend copies bytes and shares no blocks",
            ))
        }

        fn clone_tree_on(
            &self,
            source: &Path,
            destination: &Path,
            exclude: &Excludes,
            workers: usize,
        ) -> Result<Report> {
            materialize(source, destination, exclude, Ops { file: put }, workers)
        }
    }

    pub(crate) fn put(source: &Path, destination: &Path, _metadata: &Metadata) -> Result<Put> {
        let bytes = std::fs::copy(source, destination).map_err(Error::io(destination))?;
        Ok(Put { bytes, shared: false })
    }
}

/// The Linux backend: one `FICLONE` per file.
pub mod reflink {
    use std::fs::Metadata;
    use std::path::Path;

    use super::super::tree::{Ops, Put, materialize};
    use super::super::{Excludes, Materializer, Report};
    use crate::error::Result;

    /// Shares the blocks of every file with the base it came from. Works on filesystems
    /// with copy-on-write files: btrfs, XFS formatted with reflink, bcachefs.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct ReflinkCopy;

    impl Materializer for ReflinkCopy {
        fn name(&self) -> &'static str {
            "reflink"
        }

        fn available(&self) -> bool {
            platform::AVAILABLE
        }

        fn shares_blocks(&self) -> bool {
            true
        }

        fn filesystem(&self, directory: &Path) -> Option<String> {
            platform::filesystem(directory)
        }

        fn clone_probe(&self, source: &Path, destination: &Path) -> std::io::Result<()> {
            platform::clone_probe(source, destination)
        }

        fn clone_tree_on(
            &self,
            source: &Path,
            destination: &Path,
            exclude: &Excludes,
            workers: usize,
        ) -> Result<Report> {
            materialize(source, destination, exclude, Ops { file: put }, workers)
        }
    }

    fn put(source: &Path, destination: &Path, metadata: &Metadata) -> Result<Put> {
        platform::clone_file(source, destination, metadata)
    }

    #[cfg(target_os = "linux")]
    mod platform {
        use std::fs::{File, Metadata, OpenOptions};
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        use std::path::Path;

        use super::super::super::tree::Put;
        use crate::error::{Error, Result};

        const FICLONE: libc::c_ulong = 0x4004_9409;

        pub(crate) const AVAILABLE: bool = true;

        struct Filesystem {
            /// The value `statfs` reports in `f_type`, held in a type wide enough for
            /// every target, where the field is signed on one and unsigned on another.
            magic: i128,
            /// What it is, for a reader of this table and for a person reading a report.
            name: &'static str,
        }

        const KNOWN: &[Filesystem] = &[
            Filesystem { magic: 0x9123_683E, name: "btrfs" },
            Filesystem { magic: 0x5846_5342, name: "xfs" },
            Filesystem { magic: 0xca45_1a4e, name: "bcachefs" },
            Filesystem { magic: 0x0000_EF53, name: "ext4" },
            Filesystem { magic: 0x0102_1994, name: "tmpfs" },
            Filesystem { magic: 0x794c_7630, name: "overlayfs" },
            Filesystem { magic: 0x2FC1_2FC1, name: "zfs" },
            Filesystem { magic: 0xF2F5_2010, name: "f2fs" },
            Filesystem { magic: 0x7366_746E, name: "ntfs3" },
            Filesystem { magic: 0x0102_1997, name: "9p" },
            Filesystem { magic: 0x6573_5546, name: "fuse" },
        ];

        pub(crate) fn filesystem(directory: &Path) -> Option<String> {
            let magic = magic(directory)?;
            Some(
                KNOWN.iter().find(|filesystem| filesystem.magic == magic).map_or_else(
                    || format!("filesystem 0x{magic:x}"),
                    |found| found.name.to_owned(),
                ),
            )
        }

        fn magic(path: &Path) -> Option<i128> {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
            // SAFETY: `statfs` is a plain C structure of integers, for which every byte
            // pattern is a value, and the call fills it before it is read.
            let mut answer: libc::statfs = unsafe { std::mem::zeroed() };
            // SAFETY: the path is a NUL-terminated C string that outlives the call.
            if unsafe { libc::statfs(path.as_ptr(), &raw mut answer) } != 0 {
                return None;
            }
            Some(i128::from(answer.f_type))
        }

        pub(crate) fn clone_file(
            source: &Path,
            destination: &Path,
            metadata: &Metadata,
        ) -> Result<Put> {
            let from = File::open(source).map_err(Error::io(source))?;
            let to = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(metadata.mode() & 0o777)
                .open(destination)
                .map_err(Error::io(destination))?;
            // SAFETY: both descriptors are open for the length of the call, and `FICLONE`
            // reads the second argument as a descriptor and writes nothing back.
            let answer = unsafe { libc::ioctl(to.as_raw_fd(), FICLONE, from.as_raw_fd()) };
            if answer == 0 {
                return Ok(Put { bytes: metadata.size(), shared: true });
            }
            drop((from, to));
            std::fs::remove_file(destination).map_err(Error::io(destination))?;
            let bytes = std::fs::copy(source, destination).map_err(Error::io(destination))?;
            Ok(Put { bytes, shared: false })
        }

        pub(crate) fn clone_probe(source: &Path, destination: &Path) -> std::io::Result<()> {
            let from = File::open(source)?;
            let to =
                OpenOptions::new().write(true).create_new(true).mode(0o600).open(destination)?;
            // SAFETY: both descriptors are open for the length of the call, and `FICLONE`
            // reads the second argument as a descriptor and writes nothing back.
            if unsafe { libc::ioctl(to.as_raw_fd(), FICLONE, from.as_raw_fd()) } == 0 {
                return Ok(());
            }
            Err(std::io::Error::last_os_error())
        }
    }

    #[cfg(not(target_os = "linux"))]
    mod platform {
        use std::fs::Metadata;
        use std::path::Path;

        use super::super::super::tree::Put;
        use crate::error::{Error, Result};

        pub(crate) const AVAILABLE: bool = false;

        pub(crate) fn filesystem(_directory: &Path) -> Option<String> {
            None
        }

        pub(crate) fn clone_probe(_source: &Path, _destination: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
        }

        pub(crate) fn clone_file(
            source: &Path,
            _destination: &Path,
            _metadata: &Metadata,
        ) -> Result<Put> {
            Err(Error::MaterializeUnsupported { backend: "reflink", path: source.to_path_buf() })
        }
    }
}

/// The one tree copier every backend shares.
pub mod tree {
    use std::collections::HashMap;
    use std::collections::hash_map::Entry as Slot;
    use std::fs::Metadata;
    use std::ops::Range;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::super::exclude::Excludes;
    use super::super::walk::{Entry, Kind, walk};
    use super::super::{Report, meta, xattr};
    use crate::error::{Error, Result};

    const OWNER_WRITE: u32 = 0o200;

    /// The variable that says how many workers a clone runs on.
    pub const WORKERS_VAR: &str = "NODAL_MATERIALIZE_WORKERS";

    const WORKER_CEILING: usize = 8;

    /// What one call of a backend put across.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Put {
        /// How many bytes the entry holds, as the source counts them.
        pub bytes: u64,
        /// Whether the copy shares its blocks with the source. `false` means the bytes
        /// were copied, and the report says so.
        pub shared: bool,
    }

    /// How a backend puts one regular file at `destination`. The copier adds the metadata
    /// afterwards.
    pub type PutFile = fn(source: &Path, destination: &Path, metadata: &Metadata) -> Result<Put>;

    /// What a backend can do: put one regular file across. Everything else about a clone
    /// is the copier's, so that no two backends can make a different tree.
    #[derive(Debug, Clone, Copy)]
    pub struct Ops {
        /// Puts one regular file across.
        pub file: PutFile,
    }

    /// How many workers a clone runs on when nobody says otherwise.
    #[must_use]
    pub fn workers() -> usize {
        if let Some(asked) = requested() {
            return asked;
        }
        std::thread::available_parallelism().map_or(1, |cores| cores.get().min(WORKER_CEILING))
    }

    fn requested() -> Option<usize> {
        let asked = std::env::var_os(WORKERS_VAR)?;
        asked.to_str()?.trim().parse::<usize>().ok().filter(|count| *count > 0)
    }

    /// Copy the tree at `source` into `destination`, leaving out what `exclude` names, on
    /// `workers` workers. A count below one is read as one; [`workers`] is what a caller
    /// with no reason to choose passes.
    ///
    /// # Errors
    /// [`Error::MaterializeDestination`] when the destination cannot be used, [`Error::Io`]
    /// when an entry could not be read or written, and whatever `ops` returns.
    pub fn materialize(
        source: &Path,
        destination: &Path,
        exclude: &Excludes,
        ops: Ops,
        workers: usize,
    ) -> Result<Report> {
        check(source, destination)?;
        let (entries, skipped) = walk(source, exclude)?;
        std::fs::create_dir_all(destination).map_err(Error::io(destination))?;
        let copier = Copier::new(source, destination, ops, &entries);
        let mut report = Report { excluded: skipped.excluded, ..Report::default() };
        merge(&mut report, &copier.directories()?);
        merge(&mut report, &copier.contents(workers.max(1))?);
        copier.finish()?;
        Ok(report)
    }

    struct Copier<'a> {
        /// The tree being copied.
        source: &'a Path,
        /// The tree being made.
        destination: &'a Path,
        /// How this backend puts an entry across.
        ops: Ops,
        /// Every entry of the source the exclusion list kept, parents first.
        entries: &'a [Entry],
        /// For each entry that is a second name for a file, the entry that holds the copy
        /// it must be a hard link to. Decided from the walk, before any worker starts.
        followers: HashMap<usize, usize>,
    }

    impl<'a> Copier<'a> {
        fn new(source: &'a Path, destination: &'a Path, ops: Ops, entries: &'a [Entry]) -> Self {
            Self { source, destination, ops, entries, followers: followers(entries) }
        }

        fn directories(&self) -> Result<Report> {
            let mut report = Report::default();
            for entry in self.entries.iter().filter(|entry| entry.kind == Kind::Directory) {
                let to = entry.under(self.destination);
                std::fs::create_dir_all(&to).map_err(Error::io(&to))?;
                report.directories += 1;
            }
            Ok(report)
        }

        fn contents(&self, workers: usize) -> Result<Report> {
            let groups = self.groups();
            let mut report = run(workers, &groups, |group| self.copies(group.clone()))?;
            if self.followers.is_empty() {
                return Ok(report);
            }
            let linking: Vec<Range<usize>> =
                groups.into_iter().filter(|group| self.holds_a_link(group)).collect();
            merge(&mut report, &run(workers, &linking, |group| self.links(group.clone()))?);
            Ok(report)
        }

        fn groups(&self) -> Vec<Range<usize>> {
            let mut groups: Vec<Range<usize>> = Vec::new();
            let mut parent: Option<&Path> = None;
            for (index, entry) in self.entries.iter().enumerate() {
                let holder = entry.relative.parent();
                match groups.last_mut() {
                    Some(group) if parent == holder => group.end = index + 1,
                    _ => {
                        groups.push(index..index + 1);
                        parent = holder;
                    }
                }
            }
            groups
        }

        fn holds_a_link(&self, group: &Range<usize>) -> bool {
            group.clone().any(|index| self.followers.contains_key(&index))
        }

        fn copies(&self, group: Range<usize>) -> Result<Report> {
            let mut report = Report::default();
            for index in group {
                let Some(entry) = self.entries.get(index) else { continue };
                if self.followers.contains_key(&index) {
                    continue;
                }
                let (from, to) = (entry.under(self.source), entry.under(self.destination));
                match entry.kind {
                    Kind::Symlink => put_symlink(entry, &from, &to, &mut report)?,
                    Kind::File => self.put_file(entry, &from, &to, &mut report)?,
                    Kind::Directory | Kind::Other => {}
                }
            }
            Ok(report)
        }

        fn links(&self, group: Range<usize>) -> Result<Report> {
            let mut report = Report::default();
            for index in group {
                let (Some(first), Some(entry)) =
                    (self.followers.get(&index), self.entries.get(index))
                else {
                    continue;
                };
                let Some(made) = self.entries.get(*first) else { continue };
                let (from, to) = (made.under(self.destination), entry.under(self.destination));
                std::fs::hard_link(&from, &to).map_err(Error::io(&to))?;
                report.hardlinks += 1;
            }
            Ok(report)
        }

        fn put_file(
            &self,
            entry: &Entry,
            from: &Path,
            to: &Path,
            report: &mut Report,
        ) -> Result<()> {
            let put = (self.ops.file)(from, to, &entry.metadata)?;
            report.bytes += put.bytes;
            if !put.shared {
                report.copied += 1;
            }
            report.files += 1;
            report.attributes += attributes(entry, from, to)?;
            meta::permissions(to, &entry.metadata)?;
            meta::times(to, &entry.metadata)
        }

        fn finish(&self) -> Result<()> {
            let made = self.entries.iter().rev().filter(|entry| entry.kind == Kind::Directory);
            for entry in made {
                let to = entry.under(self.destination);
                meta::permissions(&to, &entry.metadata)?;
                meta::times(&to, &entry.metadata)?;
            }
            let root = std::fs::symlink_metadata(self.source).map_err(Error::io(self.source))?;
            xattr::copy(self.source, self.destination)?;
            meta::permissions(self.destination, &root)
        }
    }

    fn put_symlink(entry: &Entry, from: &Path, to: &Path, report: &mut Report) -> Result<()> {
        let target = std::fs::read_link(from).map_err(Error::io(from))?;
        std::os::unix::fs::symlink(&target, to).map_err(Error::io(to))?;
        meta::times(to, &entry.metadata)?;
        report.symlinks += 1;
        Ok(())
    }

    fn followers(entries: &[Entry]) -> HashMap<usize, usize> {
        let mut first: HashMap<(u64, u64), usize> = HashMap::new();
        let mut followers = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            if entry.kind != Kind::File || entry.metadata.nlink() < 2 {
                continue;
            }
            match first.entry((entry.metadata.dev(), entry.metadata.ino())) {
                Slot::Occupied(made) => {
                    followers.insert(index, *made.get());
                }
                Slot::Vacant(empty) => {
                    empty.insert(index);
                }
            }
        }
        followers
    }

    #[derive(Default)]
    struct Done {
        /// What its own share of the work put across.
        report: Report,
        /// The work item it failed on, and why.
        failure: Option<(usize, Error)>,
    }

    fn run<T: Sync>(
        workers: usize,
        work: &[T],
        each: impl Fn(&T) -> Result<Report> + Sync,
    ) -> Result<Report> {
        let next = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let count = workers.clamp(1, work.len().max(1));
        if count == 1 {
            return gather(vec![claim(work, &next, &stop, &each)]);
        }
        let mut all = Vec::with_capacity(count);
        std::thread::scope(|scope| {
            let threads: Vec<_> =
                (0..count).map(|_| scope.spawn(|| claim(work, &next, &stop, &each))).collect();
            for thread in threads {
                match thread.join() {
                    Ok(done) => all.push(done),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
        });
        gather(all)
    }

    fn claim<T>(
        work: &[T],
        next: &AtomicUsize,
        stop: &AtomicBool,
        each: &(impl Fn(&T) -> Result<Report> + Sync),
    ) -> Done {
        let mut done = Done::default();
        while !stop.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = work.get(index) else { break };
            match each(item) {
                Ok(report) => merge(&mut done.report, &report),
                Err(error) => {
                    stop.store(true, Ordering::Relaxed);
                    done.failure = Some((index, error));
                }
            }
        }
        done
    }

    fn gather(all: Vec<Done>) -> Result<Report> {
        let mut report = Report::default();
        let mut failure: Option<(usize, Error)> = None;
        for done in all {
            merge(&mut report, &done.report);
            if let Some((index, error)) = done.failure
                && failure.as_ref().is_none_or(|(first, _)| index < *first)
            {
                failure = Some((index, error));
            }
        }
        failure.map_or(Ok(report), |(_, error)| Err(error))
    }

    fn merge(into: &mut Report, from: &Report) {
        into.files += from.files;
        into.directories += from.directories;
        into.symlinks += from.symlinks;
        into.hardlinks += from.hardlinks;
        into.attributes += from.attributes;
        into.excluded += from.excluded;
        into.copied += from.copied;
        into.bytes += from.bytes;
    }

    fn attributes(entry: &Entry, from: &Path, to: &Path) -> Result<usize> {
        if entry.metadata.mode() & OWNER_WRITE == 0 {
            meta::writable(to, &entry.metadata)?;
        }
        xattr::copy(from, to)
    }

    fn check(source: &Path, destination: &Path) -> Result<()> {
        let refuse = |why: &'static str| {
            Err(Error::MaterializeDestination { destination: destination.to_path_buf(), why })
        };
        if destination.symlink_metadata().is_ok() {
            return refuse("it is already there");
        }
        if destination.starts_with(source) {
            return refuse("it is inside the tree being cloned");
        }
        if source.starts_with(destination) {
            return refuse("it holds the tree being cloned");
        }
        Ok(())
    }
}

/// The filtered walk every backend copies from.
pub mod walk {
    use std::fs::Metadata;
    use std::path::{Path, PathBuf};

    use super::super::exclude::Excludes;
    use crate::error::{Error, Result};

    /// What an entry is. A walk classifies once, from metadata it already read.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        /// A directory, which the copy creates before anything inside it.
        Directory,
        /// A regular file.
        File,
        /// A symbolic link, which the copy recreates rather than follows.
        Symlink,
        /// Anything else: a socket, a device, a fifo. No copy of it is meaningful.
        Other,
    }

    impl Kind {
        #[must_use]
        fn of(metadata: &Metadata) -> Self {
            let kind = metadata.file_type();
            if kind.is_dir() {
                Self::Directory
            } else if kind.is_file() {
                Self::File
            } else if kind.is_symlink() {
                Self::Symlink
            } else {
                Self::Other
            }
        }
    }

    /// One entry of a tree.
    #[derive(Debug, Clone)]
    pub struct Entry {
        /// Its path relative to the root of the walk.
        pub relative: PathBuf,
        /// What it is.
        pub kind: Kind,
        /// Its metadata, read without following links.
        pub metadata: Metadata,
    }

    impl Entry {
        /// Where this entry is, under `root`.
        #[must_use]
        pub fn under(&self, root: &Path) -> PathBuf {
            root.join(&self.relative)
        }
    }

    /// What a walk left out.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Skipped {
        /// Entries the exclusion list matched.
        pub excluded: usize,
        /// Entries that are neither a directory, a file nor a symbolic link.
        pub other: usize,
    }

    /// Every entry under `root` the exclusion list keeps, parents first.
    ///
    /// # Errors
    /// [`Error::Io`] naming the directory that could not be read or the entry whose
    /// metadata could not be read.
    pub fn walk(root: &Path, exclude: &Excludes) -> Result<(Vec<Entry>, Skipped)> {
        let mut entries = Vec::new();
        let mut skipped = Skipped::default();
        let mut queue = vec![PathBuf::new()];
        while let Some(directory) = queue.pop() {
            for entry in read_sorted(&root.join(&directory))? {
                let relative = directory.join(entry.file_name());
                if exclude.excludes(&relative) {
                    skipped.excluded += 1;
                    continue;
                }
                let path = root.join(&relative);
                let metadata = std::fs::symlink_metadata(&path).map_err(Error::io(path))?;
                let kind = Kind::of(&metadata);
                if kind == Kind::Other {
                    skipped.other += 1;
                    continue;
                }
                if kind == Kind::Directory {
                    queue.push(relative.clone());
                }
                entries.push(Entry { relative, kind, metadata });
            }
        }
        Ok((entries, skipped))
    }

    fn read_sorted(directory: &Path) -> Result<Vec<std::fs::DirEntry>> {
        let mut entries = std::fs::read_dir(directory)
            .map_err(Error::io(directory))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Error::io(directory))?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        Ok(entries)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::{Path, PathBuf};

        use super::{Kind, walk};
        use crate::workspace::exclude::Excludes;

        fn tree() -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("src")).unwrap();
            std::fs::create_dir_all(root.path().join("test-results/run")).unwrap();
            std::fs::write(root.path().join("src/main.rs"), "fn main() {}").unwrap();
            std::fs::write(root.path().join("test-results/run/report.xml"), "<r/>").unwrap();
            std::fs::write(root.path().join("README.md"), "# tree").unwrap();
            root
        }

        #[test]
        fn a_walk_reports_every_entry_the_list_keeps() {
            let root = tree();
            let (entries, skipped) = walk(root.path(), &Excludes::default_list()).unwrap();
            let mut paths: Vec<PathBuf> =
                entries.iter().map(|entry| entry.relative.clone()).collect();
            paths.sort();
            assert_eq!(paths, [PathBuf::from("README.md"), "src".into(), "src/main.rs".into()]);
            assert_eq!(skipped.excluded, 1, "the excluded directory is counted once");
        }

        #[test]
        fn a_parent_arrives_before_what_is_under_it() {
            let root = tree();
            let (entries, _) = walk(root.path(), &Excludes::default()).unwrap();
            let position = |path: &str| {
                entries.iter().position(|entry| entry.relative == Path::new(path)).unwrap()
            };
            assert!(position("src") < position("src/main.rs"));
            assert!(position("test-results") < position("test-results/run"));
            assert!(position("test-results/run") < position("test-results/run/report.xml"));
        }

        #[test]
        fn a_link_is_an_entry_and_is_not_followed() {
            let root = tree();
            std::os::unix::fs::symlink("src", root.path().join("link")).unwrap();
            let (entries, _) = walk(root.path(), &Excludes::default_list()).unwrap();
            let link = entries.iter().find(|entry| entry.relative == Path::new("link")).unwrap();
            assert_eq!(link.kind, Kind::Symlink);
            assert!(!entries.iter().any(|entry| entry.relative == Path::new("link/main.rs")));
        }
    }
}

/// Extended attributes, copied from one path to another.
pub mod xattr {
    use std::path::Path;

    use crate::error::Result;

    /// Copy every extended attribute of `source` onto `destination`, and report how many.
    ///
    /// # Errors
    /// [`Error::Io`] naming the path whose attributes could not be read or written.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn copy(source: &Path, destination: &Path) -> Result<usize> {
        let mut copied = 0;
        for name in names(source)? {
            let Some(value) = read(source, &name)? else { continue };
            write(destination, &name, &value)?;
            copied += 1;
        }
        Ok(copied)
    }

    /// Copy every extended attribute of `source` onto `destination`, and report how many.
    ///
    /// # Errors
    /// None on this platform.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn copy(_source: &Path, _destination: &Path) -> Result<usize> {
        Ok(0)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod unix {
        use std::ffi::{CString, OsStr, OsString};
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        use std::path::Path;

        use crate::error::{Error, Result};

        fn c_path(path: &Path) -> Result<CString> {
            CString::new(path.as_os_str().as_bytes()).map_err(|_| Error::Io {
                path: path.to_path_buf(),
                source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
            })
        }

        fn c_name(path: &Path, name: &OsStr) -> Result<CString> {
            CString::new(name.as_bytes()).map_err(|_| Error::Io {
                path: path.to_path_buf(),
                source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
            })
        }

        fn unsupported(error: &std::io::Error) -> bool {
            #[cfg(target_os = "linux")]
            let empty = [libc::ENOTSUP, libc::ENODATA];
            #[cfg(target_os = "macos")]
            let empty = [libc::ENOTSUP, libc::ENOATTR];
            error.raw_os_error().is_some_and(|code| empty.contains(&code))
        }

        pub(crate) fn names(path: &Path) -> Result<Vec<OsString>> {
            let c_path = c_path(path)?;
            // SAFETY: `c_path` is a NUL-terminated C string that lives for the whole call. A
            // null buffer with a size of zero asks the system for the size it needs, so the
            // call reads the path and writes nothing.
            let size = call(path, || unsafe { list(c_path.as_ptr(), std::ptr::null_mut(), 0) })?;
            let Some(size) = size else { return Ok(Vec::new()) };
            let mut buffer = vec![0_u8; size];
            // SAFETY: `c_path` is a NUL-terminated C string that lives for the whole call, and
            // `buffer` is a live allocation of exactly the length passed, so the call writes
            // inside it. An attribute list that grew since the probe returns ERANGE, which
            // `call` reports as an error rather than a write past the end.
            let read = call(path, || unsafe {
                list(c_path.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len())
            })?;
            let Some(read) = read else { return Ok(Vec::new()) };
            buffer.truncate(read);
            Ok(buffer
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
                .map(|name| OsString::from_vec(name.to_vec()))
                .collect())
        }

        pub(crate) fn read(path: &Path, name: &OsStr) -> Result<Option<Vec<u8>>> {
            let (c_path, c_name) = (c_path(path)?, c_name(path, name)?);
            // SAFETY: `c_path` and `c_name` are NUL-terminated C strings that live for the
            // whole call. A null buffer with a size of zero asks the system for the size it
            // needs, so the call reads the two strings and writes nothing.
            let size = call(path, || unsafe {
                get(c_path.as_ptr(), c_name.as_ptr(), std::ptr::null_mut(), 0)
            })?;
            let Some(size) = size else { return Ok(None) };
            let mut buffer = vec![0_u8; size];
            // SAFETY: `c_path` and `c_name` are NUL-terminated C strings that live for the
            // whole call, and `buffer` is a live allocation of exactly the length passed, so
            // the call writes inside it. A value that grew since the probe returns ERANGE,
            // which `call` reports as an error rather than a write past the end.
            let read = call(path, || unsafe {
                get(c_path.as_ptr(), c_name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len())
            })?;
            let Some(read) = read else { return Ok(None) };
            buffer.truncate(read);
            Ok(Some(buffer))
        }

        pub(crate) fn write(path: &Path, name: &OsStr, value: &[u8]) -> Result<()> {
            let (c_path, c_name) = (c_path(path)?, c_name(path, name)?);
            // SAFETY: `c_path` and `c_name` are NUL-terminated C strings that live for the
            // whole call, and `value` is a live slice of exactly the length passed. The call
            // reads all three and writes to none of them.
            let written = unsafe {
                set(c_path.as_ptr(), c_name.as_ptr(), value.as_ptr().cast(), value.len())
            };
            if written == 0 {
                return Ok(());
            }
            Err(Error::Io { path: path.to_path_buf(), source: std::io::Error::last_os_error() })
        }

        fn call(path: &Path, run: impl FnOnce() -> isize) -> Result<Option<usize>> {
            let answer = run();
            if answer >= 0 {
                return Ok(Some(usize::try_from(answer).unwrap_or(0)));
            }
            let error = std::io::Error::last_os_error();
            if unsupported(&error) {
                return Ok(None);
            }
            Err(Error::Io { path: path.to_path_buf(), source: error })
        }

        #[cfg(target_os = "linux")]
        unsafe fn list(path: *const libc::c_char, buffer: *mut libc::c_char, size: usize) -> isize {
            // SAFETY: the caller of this function guarantees that `path` is a NUL-terminated
            // C string and that `buffer` holds `size` writable bytes. This function forwards
            // both unchanged and adds no requirement of its own.
            unsafe { libc::llistxattr(path, buffer, size) }
        }

        #[cfg(target_os = "linux")]
        unsafe fn get(
            path: *const libc::c_char,
            name: *const libc::c_char,
            buffer: *mut libc::c_void,
            size: usize,
        ) -> isize {
            // SAFETY: the caller of this function guarantees that `path` and `name` are
            // NUL-terminated C strings and that `buffer` holds `size` writable bytes. This
            // function forwards all three unchanged and adds no requirement of its own.
            unsafe { libc::lgetxattr(path, name, buffer, size) }
        }

        #[cfg(target_os = "linux")]
        unsafe fn set(
            path: *const libc::c_char,
            name: *const libc::c_char,
            value: *const libc::c_void,
            size: usize,
        ) -> libc::c_int {
            // SAFETY: the caller of this function guarantees that `path` and `name` are
            // NUL-terminated C strings and that `value` holds `size` readable bytes. This
            // function forwards all three unchanged and adds no requirement of its own.
            unsafe { libc::lsetxattr(path, name, value, size, 0) }
        }

        #[cfg(target_os = "macos")]
        unsafe fn list(path: *const libc::c_char, buffer: *mut libc::c_char, size: usize) -> isize {
            // SAFETY: the caller of this function guarantees that `path` is a NUL-terminated
            // C string and that `buffer` holds `size` writable bytes. This function forwards
            // both unchanged and adds no requirement of its own.
            unsafe { libc::listxattr(path, buffer, size, libc::XATTR_NOFOLLOW) }
        }

        #[cfg(target_os = "macos")]
        unsafe fn get(
            path: *const libc::c_char,
            name: *const libc::c_char,
            buffer: *mut libc::c_void,
            size: usize,
        ) -> isize {
            // SAFETY: the caller of this function guarantees that `path` and `name` are
            // NUL-terminated C strings and that `buffer` holds `size` writable bytes. This
            // function forwards all three unchanged and adds no requirement of its own.
            unsafe { libc::getxattr(path, name, buffer, size, 0, libc::XATTR_NOFOLLOW) }
        }

        #[cfg(target_os = "macos")]
        unsafe fn set(
            path: *const libc::c_char,
            name: *const libc::c_char,
            value: *const libc::c_void,
            size: usize,
        ) -> libc::c_int {
            // SAFETY: the caller of this function guarantees that `path` and `name` are
            // NUL-terminated C strings and that `value` holds `size` readable bytes. This
            // function forwards all three unchanged and adds no requirement of its own.
            unsafe { libc::setxattr(path, name, value, size, 0, libc::XATTR_NOFOLLOW) }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use unix::{names, read, write};

    #[cfg(test)]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::ffi::OsStr;

        use super::{copy, unix};

        fn holds_attributes(path: &std::path::Path) -> bool {
            unix::write(path, OsStr::new(NAME), b"probe").is_ok()
        }

        const NAME: &str = "user.nodal.test";

        #[test]
        fn an_attribute_survives_a_copy() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("source");
            let destination = directory.path().join("destination");
            std::fs::write(&source, "content").unwrap();
            std::fs::write(&destination, "content").unwrap();
            let carried = unix::names(&source).unwrap().len();
            if !holds_attributes(&source) {
                return;
            }
            unix::write(&source, OsStr::new(NAME), b"kept").unwrap();
            let copied = copy(&source, &destination).unwrap();
            assert_eq!(
                copied,
                carried + 1,
                "the source carried {carried} attributes before the test wrote one"
            );
            assert_eq!(
                unix::read(&destination, OsStr::new(NAME)).unwrap().as_deref(),
                Some(&b"kept"[..])
            );
        }

        #[test]
        fn a_file_without_attributes_copies_none() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("source");
            let destination = directory.path().join("destination");
            std::fs::write(&source, "content").unwrap();
            std::fs::write(&destination, "content").unwrap();
            let carried = unix::names(&source).unwrap().len();
            let copied = copy(&source, &destination).unwrap();
            assert_eq!(copied, carried, "the source carried {carried} attributes of its own");
        }
    }
}
