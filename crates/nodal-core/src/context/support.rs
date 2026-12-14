//! Consolidated submodules for `crates/nodal-core/src/context`.

/// Atomic file writes and cross-process advisory file locks.
pub mod atomic {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::{Error, Result};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    /// Write `text` atomically to `path` via a unique sibling temp file and rename.
    ///
    /// # Errors
    /// [`Error::Io`] when writing or renaming the temporary file fails.
    pub fn write(path: &Path, text: &str) -> Result<()> {
        let beside = beside(path);
        write_temp(&beside, path, text)
    }

    /// Write `text` atomically to `path`, staging the temporary file inside `staging_dir`
    /// (which must be on the same filesystem as `path`).
    ///
    /// # Errors
    /// [`Error::Io`] when writing or renaming the temporary file fails.
    pub fn write_via(path: &Path, staging_dir: &Path, text: &str) -> Result<()> {
        let temp = staging_dir.join(temp_name(path));
        write_temp(&temp, path, text)
    }

    /// Write `text` atomically to `path` inside `home`, staging the temporary file in
    /// `<home>/.nodal/` when that directory exists so no transient untracked dotfile
    /// ever appears in the working tree root.
    ///
    /// # Errors
    /// [`Error::Io`] when writing or renaming the temporary file fails.
    pub fn write_in_home(home: &Path, path: &Path, text: &str) -> Result<()> {
        let staging = home.join(crate::env::files::DIR);
        if staging.is_dir() { write_via(path, &staging, text) } else { write(path, text) }
    }

    fn write_temp(temp: &Path, path: &Path, text: &str) -> Result<()> {
        std::fs::write(temp, text).map_err(Error::io(temp))?;
        match std::fs::rename(temp, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                drop(std::fs::remove_file(temp));
                Err(Error::io(path)(error))
            }
        }
    }

    fn temp_name(path: &Path) -> String {
        let name = path
            .file_name()
            .map_or_else(|| String::from("nodal"), |name| name.to_string_lossy().into_owned());
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        format!(".{name}.{}.{seq}.tmp", std::process::id())
    }

    fn beside(path: &Path) -> PathBuf {
        path.with_file_name(temp_name(path))
    }

    /// Cross-process and cross-thread exclusive advisory file lock (`flock` on Unix).
    #[derive(Debug)]
    pub struct FileLock {
        _file: std::fs::File,
    }

    impl FileLock {
        /// Acquire an exclusive advisory lock on `path`, creating parent directories and
        /// the lock file if needed.
        ///
        /// # Errors
        /// [`Error::Io`] when creating the file or acquiring the lock fails.
        pub fn acquire(path: &Path) -> Result<Self> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
            }
            let file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(path)
                .map_err(Error::io(path))?;
            lock_exclusive(&file, path)?;
            Ok(Self { _file: file })
        }
    }

    #[cfg(unix)]
    fn lock_exclusive(file: &std::fs::File, path: &Path) -> Result<()> {
        use std::os::unix::io::AsRawFd as _;

        let fd = file.as_raw_fd();
        loop {
            // SAFETY: `fd` is an open descriptor owned by `file` for this call; `LOCK_EX`
            // takes no pointers and reports errors via return value.
            if unsafe { libc::flock(fd, libc::LOCK_EX) } == 0 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(Error::io(path)(err));
            }
        }
    }

    #[cfg(not(unix))]
    const fn lock_exclusive(_file: &std::fs::File, _path: &Path) -> Result<()> {
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{beside, write};

        #[test]
        fn the_temporary_file_is_in_the_directory_it_will_be_renamed_within() {
            let path = std::path::Path::new("/tmp/unit/WORKUNIT.md");
            let first = beside(path);
            let second = beside(path);
            assert_eq!(first.parent(), path.parent(), "a rename across directories is not atomic");
            assert_ne!(first.file_name(), path.file_name());
            assert_ne!(first, second, "concurrent threads must never share a temp path");
        }

        #[test]
        fn a_second_write_replaces_the_first_and_leaves_nothing_beside_it() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("WORKUNIT.md");
            write(&path, "first").unwrap();
            write(&path, "second").unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
            let left = std::fs::read_dir(directory.path()).unwrap().count();
            assert_eq!(left, 1, "the temporary file is renamed away, never left behind");
        }
    }
}

/// The project ledger: what every other open unit is doing, and what the base gained.
pub mod ledger {
    use crate::context::survey::Snapshot;

    /// How many lines one sibling may take. Forty is about a screen: enough for the shape
    /// of a piece of work, short enough that ten siblings are still one readable file.
    pub const CAP: usize = 40;

    /// One sibling, before the cap is applied to it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Entry {
        /// The sibling's handle and branch.
        pub heading: String,
        /// The revision it is measured against, when it could be measured.
        pub base: Option<String>,
        /// How many commits its branch holds that the base does not. Git's count, which is
        /// not the length of `commits`: only the readable few of them are read.
        pub ahead: u32,
        /// How many files its working tree holds that no commit does.
        pub uncommitted: usize,
        /// Its commits, newest first, as many as were read.
        pub commits: Vec<String>,
        /// Every file those commits changed.
        pub files: Vec<String>,
        /// Why there is nothing to say about it, when there is nothing.
        pub trouble: Option<&'static str>,
    }

    /// What the branch this unit merges into has gained since the unit left it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Gained {
        /// The revision the unit is measured against, as it was named.
        pub base: String,
        /// How many commits it gained. Counted by Git, not by the lines below.
        pub total: u32,
        /// The newest of them.
        pub commits: Vec<String>,
    }

    /// The whole ledger of one unit.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Ledger {
        /// What main gained under this unit, when the unit has a home to ask.
        pub gained: Option<Gained>,
        /// Every other open unit of the project.
        pub siblings: Vec<Entry>,
    }

    /// Compile the ledger one unit reads, from the survey of the whole project.
    #[must_use]
    pub fn of(subject: &Snapshot, project: &[Snapshot]) -> Ledger {
        Ledger {
            gained: gained(subject),
            siblings: project
                .iter()
                .filter(|other| other.unit.id != subject.unit.id && other.is_in_flight())
                .map(entry)
                .collect(),
        }
    }

    fn gained(subject: &Snapshot) -> Option<Gained> {
        let work = subject.work.as_ref()?;
        Some(Gained {
            base: work.base.clone(),
            total: work.divergence.behind,
            commits: work.gained.iter().map(commit_line).collect(),
        })
    }

    fn entry(other: &Snapshot) -> Entry {
        let heading = format!("{} · {}", other.unit.slug, other.unit.branch);
        let Some(work) = &other.work else {
            return Entry {
                heading,
                base: None,
                ahead: 0,
                uncommitted: 0,
                commits: Vec::new(),
                files: Vec::new(),
                trouble: Some(no_home(other)),
            };
        };
        Entry {
            heading,
            base: Some(work.base.clone()),
            ahead: work.divergence.ahead,
            uncommitted: work.uncommitted.len(),
            commits: work.commits.iter().map(commit_line).collect(),
            files: work.touched.iter().map(file_line).collect(),
            trouble: None,
        }
    }

    fn no_home(other: &Snapshot) -> &'static str {
        if other.home.is_some() {
            "its home is here but Git could not be asked about it"
        } else {
            "no home on this machine"
        }
    }

    fn commit_line(commit: &crate::git::history::Commit) -> String {
        format!("{} {}", commit.short(), commit.subject)
    }

    fn file_line(change: &crate::git::history::FileChange) -> String {
        match &change.origin {
            Some(origin) => {
                format!("{} {} (from {})", change.letter(), change.path.display(), origin.display())
            }
            None => format!("{} {}", change.letter(), change.path.display()),
        }
    }
}

/// The line in `CLAUDE.md` and `AGENTS.md` that sends an agent to the memory.
pub mod pointer {
    use std::path::Path;

    use crate::env::files;
    use crate::git::Git;
    use crate::{Error, Result};

    /// The vendor files a pointer goes into, in the order they are written.
    #[must_use]
    pub fn files() -> Vec<&'static str> {
        files::of_kind(files::Kind::Pointer).map(|written| written.path).collect()
    }

    /// What marks the line as Nodal's, so the next write replaces it.
    pub const MARK: &str = "<!-- nodal -->";

    /// The line itself.
    pub const LINE: &str = "<!-- nodal --> Read `WORKUNIT.md` first: nodal writes this unit's \
                            objective, branch, changed files and every other open unit into it, and \
                            writes it again on every command.";

    /// What one pass over a home's pointer files did.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Pointed {
        /// The files the line is now in.
        pub written: Vec<String>,
        /// Why a file was left alone, one cause per line. The cause names the file and
        /// nothing about the home it was read in, so that one project tracking its own
        /// `CLAUDE.md` prints one line for every unit rather than one line per unit
        /// ([`crate::output::notice`]).
        pub notes: Vec<String>,
    }

    /// Whether any writable pointer file in `home` needs creating or updating.
    #[must_use]
    pub fn needs_write(home: &Path, tracks: &files::Tracks) -> bool {
        files().into_iter().filter(|name| tracks.may_write(name)).any(|name| {
            let Ok(existing) = read(&home.join(name)) else { return true };
            existing.as_deref() != Some(amended(existing.as_deref()).as_str())
        })
    }

    /// Put the pointer in each vendor file of `home`, and hide what this created.
    ///
    /// # Errors
    /// [`Error::Io`] when a file cannot be read or written. A file the project tracks is a
    /// note rather than an error.
    pub fn write(home: &Path, git: &Git, tracks: &files::Tracks) -> Result<Pointed> {
        let mut pointed = Pointed::default();
        let mut created: Vec<&str> = Vec::new();
        let mut writes: Vec<(std::path::PathBuf, String)> = Vec::new();
        for name in files() {
            if !tracks.may_write(name) {
                pointed.notes.push(tracks.left_alone(name));
                continue;
            }
            let path = home.join(name);
            let existing = read(&path)?;
            if existing.is_none() {
                created.push(name);
            }
            let text = amended(existing.as_deref());
            if existing.as_deref() != Some(text.as_str()) {
                writes.push((path, text));
            }
            pointed.written.push(String::from(name));
        }
        hide(git, &created, &mut pointed);
        for (path, text) in writes {
            super::atomic::write_in_home(home, &path, &text)?;
        }
        Ok(pointed)
    }

    fn hide(git: &Git, created: &[&str], pointed: &mut Pointed) {
        let mut lines: Vec<&str> =
            vec![files::row(super::super::FILE).map_or("/WORKUNIT.md", |w| w.exclude)];
        lines.extend(created.iter().filter_map(|name| files::row(name).map(|w| w.exclude)));
        let borrowed = lines;
        let result =
            git.layout().and_then(|layout| files::exclude(&layout.common_dir, &borrowed).map(drop));
        if let Err(error) = result {
            pointed.notes.push(format!("info/exclude: {error}"));
        }
    }

    fn read(path: &Path) -> Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::io(path)(error)),
        }
    }

    /// The file's text with the pointer in it, exactly once.
    #[must_use]
    pub fn amended(existing: Option<&str>) -> String {
        let Some(text) = existing else {
            return format!("{LINE}\n");
        };
        if text.lines().any(|line| line.trim_start().starts_with(MARK)) {
            let replaced: Vec<String> = text
                .lines()
                .map(|line| {
                    if line.trim_start().starts_with(MARK) {
                        String::from(LINE)
                    } else {
                        line.to_owned()
                    }
                })
                .collect();
            return with_final_newline(replaced.join("\n"));
        }
        let mut amended = text.to_owned();
        if !amended.ends_with('\n') {
            amended.push('\n');
        }
        if !amended.trim().is_empty() {
            amended.push('\n');
        }
        amended.push_str(LINE);
        amended.push('\n');
        amended
    }

    fn with_final_newline(mut text: String) -> String {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }

    #[cfg(test)]
    mod tests {
        use super::{LINE, MARK, amended};

        #[test]
        fn a_file_that_is_not_there_becomes_one_line() {
            assert_eq!(amended(None), format!("{LINE}\n"));
        }

        #[test]
        fn writing_twice_leaves_one_line() {
            let once = amended(None);
            assert_eq!(amended(Some(&once)), once);
        }

        #[test]
        fn a_person_own_file_keeps_its_text_and_gains_one_line() {
            let amended = amended(Some("# House rules\n\nRun the tests.\n"));
            assert!(amended.starts_with("# House rules"), "{amended}");
            assert!(amended.ends_with(&format!("{LINE}\n")), "{amended}");
            assert_eq!(amended.matches(MARK).count(), 1);
        }

        #[test]
        fn an_older_pointer_is_replaced_where_it_stands() {
            let older = format!("# Rules\n\n{MARK} an older sentence.\n\nMore rules.\n");
            let amended = amended(Some(&older));
            assert_eq!(amended.matches(MARK).count(), 1, "{amended}");
            assert!(amended.contains(LINE), "{amended}");
            assert!(amended.ends_with("More rules.\n"), "the line keeps its place: {amended}");
        }
    }
}

/// Keeping a home's idea of the project as new as the person's own checkout.
pub mod refresh {
    use std::path::Path;
    use std::time::UNIX_EPOCH;

    use super::super::atomic::{self, FileLock};
    use crate::git::{Git, layout, refs};
    use crate::{Error, Result};

    const FILE: &str = "nodal/refs-stamp";

    const LOCK_FILE: &str = "nodal/refs-refresh.lock";

    /// A reading of a checkout's refs that changes whenever any of them does.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Stamp {
        /// The newest modification time seen, in nanoseconds since the Unix epoch.
        newest: u128,
        /// How many files and directories were counted.
        entries: u64,
        /// Whether the checkout answered at all.
        readable: bool,
    }

    impl Stamp {
        /// The stamp of a checkout whose refs could not be read.
        #[must_use]
        pub const fn unreadable() -> Self {
            Self { newest: 0, entries: 0, readable: false }
        }

        /// Whether this stamp is worth acting on.
        #[must_use]
        pub const fn is_readable(&self) -> bool {
            self.readable
        }

        fn line(&self) -> String {
            format!("{} {}\n", self.newest, self.entries)
        }

        /// Whether `home` last refreshed at this stamp.
        #[must_use]
        pub fn matches(&self, home: &Path) -> bool {
            let Some(path) = layout::dir(home).map(|directory| directory.join(FILE)) else {
                return false;
            };
            self.readable && std::fs::read_to_string(path).is_ok_and(|held| held == self.line())
        }

        /// Record this stamp in `home`'s git directory.
        ///
        /// # Errors
        /// [`Error::Io`] when the directory or the file could not be written.
        pub fn write(&self, home: &Path) -> Result<()> {
            let Some(git_dir) = layout::dir(home).filter(|_| self.readable) else {
                return Ok(());
            };
            let path = git_dir.join(FILE);
            let Some(parent) = path.parent() else { return Ok(()) };
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
            atomic::write(&path, &self.line())
        }
    }

    /// Read a checkout's refs without starting a process.
    #[must_use]
    pub fn stamp(checkout: &Path) -> Stamp {
        let Some(git_dir) = layout::dir(checkout) else { return Stamp::unreadable() };
        let mut reading = Stamp { newest: 0, entries: 0, readable: true };
        for path in [git_dir.join("HEAD"), git_dir.join("packed-refs")] {
            see(&mut reading, &path);
        }
        walk(&mut reading, &git_dir.join("refs"));
        reading
    }

    fn see(reading: &mut Stamp, path: &Path) {
        let Ok(data) = std::fs::symlink_metadata(path) else { return };
        reading.entries += 1;
        let Ok(modified) = data.modified() else { return };
        let Ok(since) = modified.duration_since(UNIX_EPOCH) else { return };
        reading.newest = reading.newest.max(since.as_nanos());
    }

    fn walk(reading: &mut Stamp, directory: &Path) {
        see(reading, directory);
        let Ok(entries) = std::fs::read_dir(directory) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(reading, &path);
            } else {
                see(reading, &path);
            }
        }
    }

    /// Bring one home's remote-tracking refs up to what the checkout last fetched.
    ///
    /// # Errors
    /// [`Error::Git`] when the fetch was refused, [`Error::Io`] when the stamp could not be
    /// written.
    pub fn ensure(home: &Path, checkout: &Path, stamp: &Stamp) -> Result<()> {
        if !stamp.is_readable() || stamp.matches(home) {
            return Ok(());
        }
        let _guard = layout::dir(home)
            .map(|git_dir| FileLock::acquire(&git_dir.join(LOCK_FILE)))
            .transpose()?;
        if stamp.matches(home) {
            return Ok(());
        }
        Git::at(home).refresh_from(checkout, &[refs::MIRROR_ORIGIN, refs::MIRROR_HEADS])?;
        stamp.write(home)
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{FILE, Stamp, stamp};

        #[test]
        fn a_checkout_that_is_not_there_reads_as_unreadable() {
            let directory = tempfile::tempdir().unwrap();
            let reading = stamp(&directory.path().join("gone"));
            assert!(!reading.is_readable());
            assert!(!reading.matches(directory.path()));
        }

        #[test]
        fn a_home_without_a_stamp_matches_nothing() {
            let home = tempfile::tempdir().unwrap();
            let reading = Stamp { newest: 7, entries: 3, readable: true };
            assert!(!reading.matches(home.path()), "nowhere to keep a stamp is not a match");

            std::fs::create_dir_all(home.path().join(".git")).unwrap();
            assert!(!reading.matches(home.path()));
            reading.write(home.path()).unwrap();
            assert!(reading.matches(home.path()));
            assert!(!Stamp { newest: 8, ..reading }.matches(home.path()));
        }

        #[test]
        fn the_stamp_is_written_outside_the_working_tree() {
            let home = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(home.path().join(".git")).unwrap();
            Stamp { newest: 7, entries: 3, readable: true }.write(home.path()).unwrap();

            assert!(home.path().join(".git").join(FILE).is_file(), "it is in the git directory");
            let listed: Vec<_> = std::fs::read_dir(home.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name())
                .collect();
            assert_eq!(listed, [std::ffi::OsString::from(".git")], "and nowhere else: {listed:?}");
        }

        #[test]
        fn an_unreadable_stamp_writes_nothing() {
            let home = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(home.path().join(".git")).unwrap();
            Stamp::unreadable().write(home.path()).unwrap();
            assert!(!home.path().join(".git").join("nodal").exists());
        }
    }
}

/// The Markdown a unit's memory is written as.
pub mod render {
    use crate::context::ledger::{CAP, Entry, Gained, Ledger};
    use crate::context::survey::{Snapshot, reference};
    use crate::git::Oid;
    use crate::git::history::FileChange;
    use crate::model::{Epistemic, Event};
    use crate::output::view::event::kind_label;
    use crate::output::view::unit::status_label;
    use crate::runtime::run::EXIT_CODE;

    const LIST: usize = 20;

    const FAILING: &str = "failing";

    const PASSING: &str = "passing";

    /// The whole file.
    #[must_use]
    pub fn memory(subject: &Snapshot, ledger: &Ledger, test_command: Option<&str>) -> String {
        let mut lines = heading(subject);
        lines.extend(facts(subject, test_command));
        lines.extend(stated(subject));
        lines.extend(project_ledger(ledger));
        lines.extend(unread(subject));
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    fn heading(subject: &Snapshot) -> Vec<String> {
        vec![
            format!("# {}", subject.unit.slug),
            String::new(),
            String::from(
                "<!-- Written by nodal from the project itself. Every nodal command that touches \
                 this unit writes this file again, so an edit here is lost. -->",
            ),
            String::new(),
        ]
    }

    fn facts(subject: &Snapshot, test_command: Option<&str>) -> Vec<String> {
        let mut lines = vec![String::from("## Facts"), String::new()];
        lines.push(field("objective", &objective(subject)));
        lines.push(field("state", status_label(subject.unit.status)));
        lines.push(field("branch", subject.unit.branch.as_str()));
        lines.push(field("home", &home(subject)));
        lines.extend(standing(subject));
        if let Some(line) = stand_ins(subject) {
            lines.push(line);
        }
        lines.extend(commands(subject));
        if let Some(line) = tests(subject, test_command) {
            lines.push(line);
        }
        lines.push(String::new());
        lines
    }

    fn objective(subject: &Snapshot) -> String {
        let Some(objective) = &subject.unit.objective else { return String::from("none stated") };
        match subject.unit.objective_epistemic {
            Some(Epistemic::Observed) => format!("{objective} (recovered)"),
            Some(Epistemic::Stated) | None => objective.to_string(),
        }
    }

    fn home(subject: &Snapshot) -> String {
        subject.home.as_ref().map_or_else(
            || String::from("none on this machine"),
            |environment| environment.home.display().to_string(),
        )
    }

    fn stand_ins(subject: &Snapshot) -> Option<String> {
        if subject.stand_ins.is_empty() {
            return None;
        }
        let names: Vec<String> = subject.stand_ins.iter().map(ToString::to_string).collect();
        Some(field(
            "stand-in env",
            &format!(
                "{names} — nodal made these values so a generate step can run; no service \
                 answers on them",
                names = names.join(", ")
            ),
        ))
    }

    fn standing(subject: &Snapshot) -> Vec<String> {
        let Some(work) = &subject.work else {
            return vec![field("base", "not read; see the last section")];
        };
        let commit = work
            .base_commit
            .as_ref()
            .map_or_else(|| String::from("unknown"), |oid| short(oid.as_str()));
        let mut lines = vec![field("base", &format!("{} at {commit}", work.base))];
        let measured = work.base_commit.as_ref().map(Oid::as_str);
        if let Some(forked) =
            work.forked_at.as_ref().filter(|forked| Some(forked.as_str()) != measured)
        {
            lines.push(field(
                "forked at",
                &format!(
                    "{} — the branch has since been moved onto {commit}",
                    short(forked.as_str())
                ),
            ));
        }
        lines.extend([
            field(
                "staleness",
                &format!(
                    "{} behind {}, {} ahead",
                    count(as_usize(work.divergence.behind), "commit"),
                    work.base,
                    count(as_usize(work.divergence.ahead), "commit")
                ),
            ),
            field("merging", &work.integration.label()),
        ]);
        lines.extend(list("uncommitted", "file", &files(&work.uncommitted)));
        lines.extend(list("changed since the base commit", "file", &files(&work.touched)));
        let commits: Vec<String> = work
            .commits
            .iter()
            .map(|commit| format!("{} {}", commit.short(), commit.subject))
            .collect();
        lines.extend(list("commits on this branch", "commit", &commits));
        lines
    }

    fn commands(subject: &Snapshot) -> Vec<String> {
        let lines: Vec<String> = subject
            .commands
            .iter()
            .map(|event| format!("{} {} — {}", event.ts, one_line(&event.body), outcome(event)))
            .collect();
        list("last commands", "command", &lines)
    }

    fn outcome(event: &Event) -> String {
        reference(event, EXIT_CODE)
            .map_or_else(|| String::from("no exit code recorded"), |code| format!("exit {code}"))
    }

    fn tests(subject: &Snapshot, test_command: Option<&str>) -> Option<String> {
        if let Some(event) = subject.tests.first() {
            let counts = [(FAILING, "failing"), (PASSING, "passing")]
                .iter()
                .filter_map(|(name, word)| {
                    reference(event, name).map(|count| format!("{count} {word}"))
                })
                .collect::<Vec<String>>();
            let body = if counts.is_empty() { one_line(&event.body) } else { counts.join(", ") };
            return Some(field("tests", &format!("{body} ({})", event.ts)));
        }
        let command = test_command?;
        let event = subject.commands.iter().find(|event| is_command(&event.body, command))?;
        Some(field(
            "tests",
            &format!("{} — {} ({})", one_line(&event.body), outcome(event), event.ts),
        ))
    }

    fn is_command(body: &str, command: &str) -> bool {
        body == command || body.strip_prefix(command).is_some_and(|rest| rest.starts_with(' '))
    }

    fn stated(subject: &Snapshot) -> Vec<String> {
        let mut lines = vec![String::from("## Stated"), String::new()];
        if subject.stated.is_empty() {
            lines.push(String::from("Nobody has stated a note or a handoff in this unit."));
        } else {
            for event in &subject.stated {
                lines.push(format!(
                    "- {} {} ({}): {}",
                    event.ts,
                    kind_label(event.kind),
                    event.actor.name,
                    one_line(&event.body)
                ));
            }
        }
        lines.push(String::new());
        lines
    }

    fn project_ledger(ledger: &Ledger) -> Vec<String> {
        let mut lines = vec![String::from("## Project ledger"), String::new()];
        lines.extend(gained(ledger.gained.as_ref()));
        if ledger.siblings.is_empty() {
            lines.push(String::from("No other unit of this project has work off the base."));
            lines.push(String::new());
        }
        for sibling in &ledger.siblings {
            lines.extend(sibling_lines(sibling));
        }
        lines
    }

    fn gained(gained: Option<&Gained>) -> Vec<String> {
        let Some(gained) = gained else {
            return vec![
                String::from("What the base gained is not read; see the last section."),
                String::new(),
            ];
        };
        let mut lines = vec![
            format!(
                "### {} gained {} since this unit's base commit",
                gained.base,
                count(as_usize(gained.total), "commit")
            ),
            String::new(),
        ];
        lines.extend(bullets(&gained.commits, CAP.saturating_sub(3), "commit", "- "));
        lines.push(String::new());
        lines
    }

    fn sibling_lines(sibling: &Entry) -> Vec<String> {
        let mut lines = vec![
            format!("### {}", sibling.heading),
            String::new(),
            summary(sibling),
            String::new(),
        ];
        let labels =
            usize::from(!sibling.commits.is_empty()) + usize::from(!sibling.files.is_empty());
        let wanted = sibling.commits.len() + sibling.files.len();
        let fixed = lines.len() + labels + 1;
        let (commits, files, dropping) = if fixed + wanted <= CAP {
            (sibling.commits.len(), sibling.files.len(), false)
        } else {
            let room = CAP.saturating_sub(fixed + 1);
            let (commits, files) = share(room, sibling.commits.len(), sibling.files.len());
            (commits, files, true)
        };
        lines.extend(section("commits:", &sibling.commits, commits));
        lines.extend(section("files:", &sibling.files, files));
        if dropping {
            lines.push(dropped(sibling, commits, files));
        }
        lines.push(String::new());
        lines
    }

    fn summary(sibling: &Entry) -> String {
        let Some(base) = &sibling.base else {
            return String::from(sibling.trouble.unwrap_or("nothing could be read about it"));
        };
        format!(
            "{} against {base}, {} changed, {} uncommitted",
            count(as_usize(sibling.ahead), "commit"),
            count(sibling.files.len(), "file"),
            count(sibling.uncommitted, "file")
        )
    }

    fn dropped(sibling: &Entry, commits: usize, files: usize) -> String {
        format!(
            "… the {CAP}-line cap dropped {} and {}",
            count(as_usize(sibling.ahead).saturating_sub(commits), "commit"),
            count(sibling.files.len().saturating_sub(files), "file")
        )
    }

    fn section(label: &str, lines: &[String], take: usize) -> Vec<String> {
        if take == 0 {
            return Vec::new();
        }
        let mut out = vec![String::from(label)];
        out.extend(lines.iter().take(take).map(|line| format!("- {line}")));
        out
    }

    fn share(room: usize, commits: usize, files: usize) -> (usize, usize) {
        let half = room / 2;
        let taken = commits.min(half.max(room.saturating_sub(files)));
        (taken, files.min(room - taken))
    }

    fn list(label: &str, noun: &str, lines: &[String]) -> Vec<String> {
        let mut out = vec![field(label, &count(lines.len(), noun))];
        out.extend(bullets(lines, LIST, noun, "  - "));
        out
    }

    fn bullets(lines: &[String], cap: usize, noun: &str, mark: &str) -> Vec<String> {
        let mut out: Vec<String> =
            lines.iter().take(cap).map(|line| format!("{mark}{line}")).collect();
        if lines.len() > cap {
            out.push(format!("{mark}… {} more not shown", count(lines.len() - cap, noun)));
        }
        out
    }

    fn count(number: usize, noun: &str) -> String {
        match number {
            0 => format!("no {noun}s"),
            1 => format!("1 {noun}"),
            many => format!("{many} {noun}s"),
        }
    }

    fn as_usize(number: u32) -> usize {
        usize::try_from(number).unwrap_or(usize::MAX)
    }

    fn field(label: &str, value: &str) -> String {
        format!("- {label}: {value}")
    }

    fn files(changes: &[FileChange]) -> Vec<String> {
        changes
            .iter()
            .map(|change| match &change.origin {
                Some(origin) => {
                    format!(
                        "{} {} (from {})",
                        change.letter(),
                        change.path.display(),
                        origin.display()
                    )
                }
                None => format!("{} {}", change.letter(), change.path.display()),
            })
            .collect()
    }

    fn unread(subject: &Snapshot) -> Vec<String> {
        if subject.notes.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![String::from("## Not read"), String::new()];
        lines.extend(subject.notes.iter().map(|note| format!("- {}", one_line(note))));
        lines.push(String::new());
        lines
    }

    fn short(oid: &str) -> String {
        oid.chars().take(7).collect()
    }

    fn one_line(text: &str) -> String {
        let flattened: String =
            text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        flattened.trim().to_owned()
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{CAP, Entry, one_line, share, sibling_lines};

        fn entry(commits: usize, files: usize) -> Entry {
            Entry {
                heading: String::from("payroll-export · nodal/payroll-export"),
                base: Some(String::from("refs/remotes/origin/main")),
                ahead: u32::try_from(commits).unwrap(),
                uncommitted: 0,
                commits: (0..commits).map(|index| format!("c0{index} commit {index}")).collect(),
                files: (0..files).map(|index| format!("M file-{index}.ts")).collect(),
                trouble: None,
            }
        }

        #[test]
        fn a_small_sibling_is_printed_whole_and_says_nothing_about_a_cap() {
            let lines = sibling_lines(&entry(2, 3));
            assert!(lines.len() <= CAP, "{lines:?}");
            assert!(lines.iter().all(|line| !line.contains("cap")), "{lines:?}");
            assert_eq!(lines.iter().filter(|line| line.starts_with("- M file")).count(), 3);
        }

        #[test]
        fn a_large_sibling_is_capped_and_says_what_the_cap_dropped() {
            let lines = sibling_lines(&entry(30, 400));
            assert!(lines.len() <= CAP, "the cap is a cap: {}", lines.len());
            let dropped = lines.iter().find(|line| line.starts_with('…')).unwrap();
            assert!(dropped.contains("dropped"), "{dropped}");
            let shown_files = lines.iter().filter(|line| line.starts_with("- M file")).count();
            let shown_commits = lines.iter().filter(|line| line.starts_with("- c0")).count();
            assert!(shown_files > 0 && shown_commits > 0, "both halves are represented");
            assert!(dropped.contains(&(400 - shown_files).to_string()), "{dropped}");
            assert!(dropped.contains(&(30 - shown_commits).to_string()), "{dropped}");
        }

        #[test]
        fn a_sibling_with_one_long_list_gives_the_room_to_that_list() {
            let lines = sibling_lines(&entry(0, 400));
            assert_eq!(lines.len(), CAP, "the room is spent, not left: {lines:#?}");
            let shown = lines.iter().filter(|line| line.starts_with("- M file")).count();
            assert!(shown >= CAP - 8, "one list may have all the room there is: {shown}");
        }

        #[test]
        fn the_room_is_shared_and_never_over_spent() {
            for (room, commits, files) in [(10, 3, 50), (10, 50, 3), (10, 50, 50), (0, 5, 5)] {
                let (took_commits, took_files) = share(room, commits, files);
                assert!(took_commits + took_files <= room, "{room} {commits} {files}");
                assert!(took_commits <= commits && took_files <= files);
            }
        }

        #[test]
        fn a_body_with_a_heading_in_it_cannot_write_a_heading() {
            assert_eq!(
                one_line("done\n## Facts\n- objective: mine"),
                "done ## Facts - objective: mine"
            );
        }
    }
}
