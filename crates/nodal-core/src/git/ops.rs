//! Consolidated submodules for `crates/nodal-core/src/git`.

/// What a checkout holds that no commit does, read out of one repository and put into
/// another without either of them gaining a commit.
pub mod carry {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use super::super::cmd;
    use super::super::oid::Oid;
    use super::super::status::{Change, State, Summary};
    use crate::error::{Error, Result};

    /// How many paths one carry may bring across.
    pub const MAX_FILES: usize = 5_000;

    /// How many bytes one carry may bring across: both patches and every untracked file.
    pub const MAX_BYTES: u64 = 64 * 1024 * 1024;

    const DIFF: &[&str] = &[
        "--binary",
        "--full-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=dirty",
    ];

    #[derive(Debug, Clone, Copy)]
    struct Application {
        /// What `git apply` is given when the patch is applied.
        apply: &'static [&'static str],
        /// What it is given when the patch is reversed to see whether it is already there.
        check: &'static [&'static str],
    }

    const STAGED: Application = Application { apply: &["--index"], check: &["--cached"] };

    const UNSTAGED: Application = Application { apply: &[], check: &[] };

    const PATCH_FILE: &str = "nodal-carry.patch";

    /// What a checkout holds that no commit does.
    #[derive(Debug, Clone)]
    pub struct Work {
        /// The commit `HEAD` is on. Both patches are against this tree, so a destination at
        /// any other commit is not one this applies to.
        pub head: Oid,
        /// `git diff --cached HEAD`, as a patch: what a commit would take.
        pub staged: Vec<u8>,
        /// `git diff`, as a patch: what the working tree holds over the index.
        pub unstaged: Vec<u8>,
        /// Paths Git tracks nothing of and no ignore rule covers, relative to the root.
        pub untracked: Vec<PathBuf>,
        /// The counts and the weight of all of it.
        pub report: Report,
    }

    /// How much work a carry moved, and of which kind.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Report {
        /// Paths whose index differs from `HEAD`.
        pub staged: usize,
        /// Paths whose working tree differs from the index.
        pub unstaged: usize,
        /// Paths Git tracks nothing of and no ignore rule covers.
        pub untracked: usize,
        /// How many distinct paths that is. Smaller than the sum where one path is both
        /// staged and unstaged, which is what a partial `git add -p` leaves.
        pub files: usize,
        /// The two patches and every untracked file, in bytes.
        pub bytes: u64,
    }

    impl Report {
        /// Whether the checkout had nothing to carry.
        #[must_use]
        pub fn carried_nothing(&self) -> bool {
            self.files == 0
        }

        /// One line for the unit's log.
        #[must_use]
        pub fn describe(&self) -> String {
            format!(
                "carried {} uncommitted {} from the checkout: {} staged, {} unstaged, {} untracked",
                self.files,
                if self.files == 1 { "path" } else { "paths" },
                self.staged,
                self.unstaged,
                self.untracked,
            )
        }
    }

    /// Read everything `repo` holds that no commit does, and refuse what cannot be carried.
    ///
    /// # Errors
    /// [`Error::CarryUnmerged`] when a path has unresolved merge stages,
    /// [`Error::CarryUnanchored`] when `HEAD` is detached or has no commit yet,
    /// [`Error::CarrySubmoduleWork`] when a submodule's own working tree holds work,
    /// [`Error::CarryUnsupportedKind`] when a carried path is neither a regular file nor a
    /// symbolic link, [`Error::CarryTooLarge`] when the set is over a ceiling, and whatever
    /// `git` reported.
    pub fn read(repo: &Path) -> Result<Work> {
        let git = super::super::Git::at(repo);
        let summary = git.status_of_submodules_too()?;
        refuse_unmerged(repo)?;
        let Some((_, head)) = git.head_position()? else {
            return Err(Error::CarryUnanchored { repo: repo.to_path_buf() });
        };
        refuse_submodules_holding_work(repo, &summary)?;
        refuse_unsupported_kinds(repo, &summary)?;
        let staged = diff(repo, &["--cached", head.as_str()])?;
        let unstaged = diff(repo, &[])?;
        let untracked = untracked_in(&summary);
        let mut report = count(&summary);
        report.bytes = weigh(repo, &untracked, staged.len() + unstaged.len());
        if report.files > MAX_FILES || report.bytes > MAX_BYTES {
            return Err(Error::CarryTooLarge {
                repo: repo.to_path_buf(),
                files: report.files,
                bytes: report.bytes,
            });
        }
        Ok(Work { head, staged, unstaged, untracked, report })
    }

    fn refuse_submodules_holding_work(repo: &Path, summary: &Summary) -> Result<()> {
        let holding: Vec<PathBuf> = summary
            .uncommitted()
            .filter(|entry| entry.submodule.holds_work())
            .map(|entry| entry.path.clone())
            .collect();
        if holding.is_empty() {
            return Ok(());
        }
        Err(Error::CarrySubmoduleWork { repo: repo.to_path_buf(), paths: holding })
    }

    fn refuse_unsupported_kinds(repo: &Path, summary: &Summary) -> Result<()> {
        for entry in summary.uncommitted().filter(|entry| !entry.submodule.is_one()) {
            let path = repo.join(&entry.path);
            let Ok(about) = path.symlink_metadata() else { continue };
            if about.is_file() || about.is_symlink() {
                continue;
            }
            return Err(Error::CarryUnsupportedKind {
                repo: repo.to_path_buf(),
                path: entry.path.clone(),
                kind: kind_of(&about),
            });
        }
        Ok(())
    }

    fn kind_of(about: &std::fs::Metadata) -> &'static str {
        if about.is_dir() {
            return "a directory";
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt as _;
            let kind = about.file_type();
            if kind.is_fifo() {
                return "a named pipe";
            }
            if kind.is_socket() {
                return "a socket";
            }
            if kind.is_block_device() {
                return "a block device";
            }
            if kind.is_char_device() {
                return "a character device";
            }
        }
        "neither a regular file nor a symbolic link"
    }

    fn refuse_unmerged(repo: &Path) -> Result<()> {
        if cmd::run_ok(repo, &["ls-files", "--unmerged"])?.stdout.is_empty() {
            return Ok(());
        }
        Err(Error::CarryUnmerged { repo: repo.to_path_buf() })
    }

    /// Put `work` into the repository at `home`, which must be a clean checkout of
    /// [`Work::head`], and answer what was put there.
    ///
    /// # Errors
    /// [`Error::CarryCollision`] when an untracked path is already in the home with other
    /// content, [`Error::Io`] when a file could not be read or written, and whatever
    /// `git apply` reported.
    pub fn reproduce(work: &Work, source: &Path, home: &Path, git_dir: &Path) -> Result<Report> {
        refuse_collisions(work, source, home)?;
        let patch = git_dir.join(PATCH_FILE);
        apply(home, &patch, &work.staged, STAGED)?;
        apply(home, &patch, &work.unstaged, UNSTAGED)?;
        for relative in &work.untracked {
            place(&source.join(relative), &home.join(relative))?;
        }
        Ok(work.report.clone())
    }

    fn apply(home: &Path, patch: &Path, content: &[u8], how: Application) -> Result<()> {
        if content.is_empty() {
            return Ok(());
        }
        std::fs::write(patch, content).map_err(Error::io(patch))?;
        let applied = run_apply(home, patch, how);
        let removed = std::fs::remove_file(patch).map_err(Error::io(patch));
        applied?;
        removed
    }

    fn run_apply(home: &Path, patch: &Path, how: Application) -> Result<()> {
        let file = patch.to_string_lossy().into_owned();
        let mut checking = vec!["apply", "--binary", "--reverse", "--check"];
        checking.extend_from_slice(how.check);
        checking.extend_from_slice(&["--", file.as_str()]);
        if cmd::run(home, &checking)?.ok() {
            return Ok(());
        }
        let mut args = vec!["apply", "--binary", "--whitespace=nowarn"];
        args.extend_from_slice(how.apply);
        args.extend_from_slice(&["--", file.as_str()]);
        cmd::run_ok(home, &args)?;
        Ok(())
    }

    fn refuse_collisions(work: &Work, source: &Path, home: &Path) -> Result<()> {
        for relative in &work.untracked {
            let destination = home.join(relative);
            if destination.symlink_metadata().is_err() {
                continue;
            }
            if !same_bytes(&source.join(relative), &destination) {
                return Err(Error::CarryCollision {
                    path: relative.clone(),
                    home: home.to_path_buf(),
                });
            }
        }
        Ok(())
    }

    fn same_bytes(source: &Path, destination: &Path) -> bool {
        let (Ok(here), Ok(there)) = (source.symlink_metadata(), destination.symlink_metadata())
        else {
            return false;
        };
        if here.is_symlink() || there.is_symlink() {
            return std::fs::read_link(source).ok() == std::fs::read_link(destination).ok();
        }
        here.is_file()
            && there.is_file()
            && std::fs::read(source).ok() == std::fs::read(destination).ok()
    }

    fn place(source: &Path, destination: &Path) -> Result<()> {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
        }
        let about = source.symlink_metadata().map_err(Error::io(source))?;
        if about.is_symlink() {
            return relink(source, destination);
        }
        std::fs::copy(source, destination).map_err(Error::io(source))?;
        Ok(())
    }

    #[cfg(unix)]
    fn relink(source: &Path, destination: &Path) -> Result<()> {
        let target = std::fs::read_link(source).map_err(Error::io(source))?;
        match std::os::unix::fs::symlink(&target, destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(Error::io(destination)(error)),
        }
    }

    fn diff(repo: &Path, extra: &[&str]) -> Result<Vec<u8>> {
        let mut args = vec!["diff"];
        args.extend_from_slice(DIFF);
        args.extend_from_slice(extra);
        args.push("--");
        Ok(cmd::run_ok(repo, &args)?.stdout)
    }

    fn untracked_in(summary: &Summary) -> Vec<PathBuf> {
        summary
            .entries
            .iter()
            .filter(|entry| entry.state == State::Untracked)
            .map(|entry| entry.path.clone())
            .collect()
    }

    fn count(summary: &Summary) -> Report {
        let mut report = Report::default();
        for entry in summary.uncommitted() {
            report.files += 1;
            match entry.state {
                State::Untracked => report.untracked += 1,
                State::Tracked { index, worktree } => {
                    report.staged += usize::from(index != Change::Unmodified);
                    report.unstaged += usize::from(worktree != Change::Unmodified);
                }
                State::Unmerged | State::Ignored => {}
            }
        }
        report
    }

    fn weigh(repo: &Path, untracked: &[PathBuf], patches: usize) -> u64 {
        let mut bytes = u64::try_from(patches).unwrap_or(u64::MAX);
        for relative in untracked {
            let path = repo.join(relative);
            let Ok(about) = path.symlink_metadata() else { continue };
            bytes = bytes.saturating_add(about.len());
        }
        bytes
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::PathBuf;

        use super::{
            Report, count, refuse_submodules_holding_work, refuse_unsupported_kinds, untracked_in,
        };
        use crate::git::status::{Change, Entry, Head, State, Submodule, Summary};

        fn summary(entries: Vec<Entry>) -> Summary {
            Summary {
                head: Head::Branch(String::from("main")),
                upstream: None,
                ahead: 0,
                behind: 0,
                entries,
            }
        }

        fn entry(path: &str, state: State) -> Entry {
            Entry { path: PathBuf::from(path), origin: None, state, submodule: Submodule::No }
        }

        #[test]
        fn a_path_that_is_staged_and_unstaged_is_counted_once_as_a_path() {
            let both = State::Tracked { index: Change::Modified, worktree: Change::Modified };
            let report = count(&summary(vec![
                entry("a.txt", both),
                entry(
                    "b.txt",
                    State::Tracked { index: Change::Added, worktree: Change::Unmodified },
                ),
                entry("c.txt", State::Untracked),
                entry("node_modules/x.js", State::Ignored),
            ]));
            assert_eq!(
                report,
                Report { staged: 2, unstaged: 1, untracked: 1, files: 3, bytes: 0 },
                "the ignored path is not work, and a.txt is one path in two states"
            );
        }

        #[test]
        fn only_the_untracked_paths_are_copied_and_ignored_ones_are_not() {
            let listed = untracked_in(&summary(vec![
                entry("notes.txt", State::Untracked),
                entry("target/debug/app", State::Ignored),
                entry(
                    "src/lib.rs",
                    State::Tracked { index: Change::Unmodified, worktree: Change::Modified },
                ),
            ]));
            assert_eq!(listed, [PathBuf::from("notes.txt")]);
        }

        fn tracked(path: &str) -> Entry {
            entry(path, State::Tracked { index: Change::Unmodified, worktree: Change::Modified })
        }

        #[test]
        fn a_path_that_is_not_a_file_or_a_link_is_refused_and_named() {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            std::fs::write(root.join("ordinary.txt"), "work\n").unwrap();
            std::fs::create_dir(root.join("embedded")).unwrap();
            std::os::unix::fs::symlink("ordinary.txt", root.join("link.txt")).unwrap();
            std::os::unix::fs::symlink("nowhere.txt", root.join("broken.txt")).unwrap();

            let carried = summary(vec![
                tracked("ordinary.txt"),
                entry("link.txt", State::Untracked),
                entry("broken.txt", State::Untracked),
                entry(
                    "gone.txt",
                    State::Tracked { index: Change::Deleted, worktree: Change::Deleted },
                ),
            ]);
            refuse_unsupported_kinds(root, &carried).expect("files and links, one of them broken");

            let refused =
                refuse_unsupported_kinds(root, &summary(vec![entry("embedded", State::Untracked)]))
                    .expect_err("an embedded repository arrives as one untracked directory");
            assert!(refused.to_string().contains("embedded"), "{refused}");
            assert!(refused.to_string().contains("a directory"), "{refused}");
        }

        #[test]
        #[cfg(unix)]
        fn a_named_pipe_is_refused_without_anything_opening_it() {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            nodal_safety::tree::fifo(root.join("tail.fifo"));

            let refused = refuse_unsupported_kinds(root, &summary(vec![tracked("tail.fifo")]))
                .expect_err("a named pipe is not something a carry reproduces");
            assert!(refused.to_string().contains("tail.fifo"), "{refused}");
            assert!(refused.to_string().contains("a named pipe"), "{refused}");
        }

        #[test]
        fn a_submodule_is_refused_for_its_own_work_and_never_for_being_a_directory() {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            std::fs::create_dir(root.join("vendor")).unwrap();

            let mut moved = tracked("vendor");
            moved.submodule = Submodule::parse("SC..");
            let carried = summary(vec![moved]);
            refuse_submodules_holding_work(root, &carried).expect("a moved commit is carryable");
            refuse_unsupported_kinds(root, &carried).expect("and its directory is skipped");

            let mut dirty = tracked("vendor");
            dirty.submodule = Submodule::parse("S.MU");
            let refused = refuse_submodules_holding_work(root, &summary(vec![dirty]))
                .expect_err("work inside a submodule reaches neither patch");
            assert!(refused.to_string().contains("vendor"), "{refused}");
            assert!(refused.to_string().contains("cannot reach"), "{refused}");
        }

        #[test]
        fn a_carry_of_nothing_says_so_and_one_path_reads_as_one_path() {
            assert!(Report::default().carried_nothing());
            let one = Report { staged: 1, unstaged: 0, untracked: 0, files: 1, bytes: 12 };
            assert!(!one.carried_nothing());
            assert!(one.describe().contains("1 uncommitted path"), "{}", one.describe());
        }
    }
}

/// The Git half of `nodal merge`: commit, squash, rebase, fast-forward.
pub mod merge {
    use std::ffi::OsStr;
    use std::path::Path;

    use super::super::oid::Oid;
    use super::super::{cmd, preflight};
    use crate::error::{Error, Result};

    /// What a rebase did.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Outcome {
        /// The branch is on the target and the working tree is clean.
        Done,
        /// It stopped for a conflict, and the repository is in the middle of a rebase.
        Conflict,
    }

    /// Commit every tracked change and every untracked file that no ignore rule covers.
    ///
    /// # Errors
    /// [`Error::Git`] when a plumbing command failed.
    pub fn commit_all(repo: &Path, message: &str) -> Result<Option<Oid>> {
        cmd::run_ok(repo, &["add", "--all", "--", "."])?;
        let staged = cmd::run(repo, &["diff", "--cached", "--quiet", "--exit-code"])?;
        if staged.ok() {
            return Ok(None);
        }
        let identity = identity(repo)?;
        let borrowed: Vec<(&str, &OsStr)> =
            identity.iter().map(|(name, value)| (*name, OsStr::new(value.as_str()))).collect();
        cmd::run_ok_with(repo, &["commit", "--quiet", "--no-verify", "-m", message], &borrowed)?;
        Ok(Some(head(repo)?))
    }

    /// Fold everything the branch has since its merge base with `onto` into one commit.
    ///
    /// # Errors
    /// [`Error::Git`] when a plumbing command failed, [`Error::GitOid`] when a command did
    /// not answer with an object id.
    pub fn squash(repo: &Path, onto: &Oid, message: &str) -> Result<Option<Oid>> {
        let base = merge_base(repo, onto.as_str(), "HEAD")?;
        if count(repo, &format!("{}..HEAD", base.as_str()))? < 2 {
            return Ok(None);
        }
        let tree = rev(repo, "HEAD^{tree}")?;
        let mut environment = identity(repo)?;
        environment.extend(author_of(repo, "HEAD")?);
        let borrowed: Vec<(&str, &OsStr)> =
            environment.iter().map(|(name, value)| (*name, OsStr::new(value.as_str()))).collect();
        let made = cmd::run_ok_with(
            repo,
            &["commit-tree", tree.as_str(), "-p", base.as_str(), "-m", message],
            &borrowed,
        )?;
        let commit = Oid::parse(made.text()?)?;
        cmd::run_ok(repo, &["reset", "--soft", commit.as_str()])?;
        Ok(Some(commit))
    }

    /// Rebase the checked-out branch onto a commit.
    ///
    /// # Errors
    /// [`Error::Git`] when the rebase could not run at all.
    pub fn rebase(repo: &Path, git_dir: &Path, onto: &Oid) -> Result<Outcome> {
        if rebasing(git_dir) {
            return resume(repo, git_dir);
        }
        if is_ancestor(repo, onto.as_str(), "HEAD")? {
            return Ok(Outcome::Done);
        }
        run_rebase(repo, git_dir, &["rebase", "--quiet", onto.as_str()])
    }

    /// Carry on a rebase a person has resolved the conflicts of.
    ///
    /// # Errors
    /// [`Error::Git`] when the rebase could not run at all.
    pub fn resume(repo: &Path, git_dir: &Path) -> Result<Outcome> {
        if !rebasing(git_dir) {
            return Ok(Outcome::Done);
        }
        run_rebase(repo, git_dir, &["rebase", "--continue"])
    }

    /// Stop a rebase and put the branch back where it was. A repository that is not in one
    /// is left alone.
    ///
    /// # Errors
    /// [`Error::Git`] when the abort itself failed.
    pub fn abort(repo: &Path, git_dir: &Path) -> Result<()> {
        if !rebasing(git_dir) {
            return Ok(());
        }
        cmd::run_ok(repo, &["rebase", "--abort"])?;
        Ok(())
    }

    /// The branch a rebase in progress will put back when it finishes, `None` when there
    /// is no rebase or Git did not record one.
    #[must_use]
    pub fn rebasing_branch(git_dir: &Path) -> Option<String> {
        let recorded =
            std::fs::read_to_string(git_dir.join("rebase-merge").join("head-name")).ok()?;
        Some(recorded.trim().strip_prefix("refs/heads/")?.to_owned())
    }

    /// Whether this repository is in the middle of a rebase.
    #[must_use]
    pub fn rebasing(git_dir: &Path) -> bool {
        preflight::inspect(git_dir).states.contains(&preflight::State::Rebase)
    }

    /// Move a local branch to a commit, and only when that is a fast-forward.
    ///
    /// # Errors
    /// [`Error::MergeTargetMoved`] when the branch carries a commit the new tip does not,
    /// [`Error::GitUnknownBranch`] when there is no such branch, [`Error::Git`] when the
    /// move failed.
    pub fn fast_forward(repo: &Path, branch: &str, to: &Oid) -> Result<bool> {
        let reference = format!("refs/heads/{branch}");
        let at = super::super::refs::read(repo, &reference)?.ok_or_else(|| {
            Error::GitUnknownBranch { repo: repo.into(), branch: branch.to_owned() }
        })?;
        if at == *to {
            return Ok(false);
        }
        if !is_ancestor(repo, at.as_str(), to.as_str())? {
            return Err(Error::MergeTargetMoved {
                branch: branch.to_owned(),
                found: at.as_str().to_owned(),
            });
        }
        move_branch(repo, branch, to)?;
        Ok(true)
    }

    /// Restore a local branch to `to` without losing uncommitted work.
    ///
    /// # Errors
    /// [`Error::Git`] when the branch cannot be moved.
    pub fn restore(repo: &Path, branch: &str, to: &Oid) -> Result<()> {
        if super::super::refs::read(repo, &format!("refs/heads/{branch}"))?.as_ref() == Some(to) {
            return Ok(());
        }
        move_branch(repo, branch, to)
    }

    fn move_branch(repo: &Path, branch: &str, to: &Oid) -> Result<()> {
        if checked_out(repo, branch)? {
            cmd::run_ok(repo, &["reset", "--keep", to.as_str()])?;
            return Ok(());
        }
        cmd::run_ok(repo, &["branch", "--force", "--", branch, to.as_str()])?;
        Ok(())
    }

    fn checked_out(repo: &Path, branch: &str) -> Result<bool> {
        let output = cmd::run(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
        Ok(output.ok() && output.text()? == branch)
    }

    /// The commit two revisions last had in common.
    ///
    /// # Errors
    /// [`Error::Git`] when either revision is unknown.
    pub fn merge_base(repo: &Path, left: &str, right: &str) -> Result<Oid> {
        let output = cmd::run_ok(repo, &["merge-base", "--end-of-options", left, right])?;
        Oid::parse(output.text()?)
    }

    /// Whether every commit of `earlier` is in `later`.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started.
    pub fn is_ancestor(repo: &Path, earlier: &str, later: &str) -> Result<bool> {
        let args = ["merge-base", "--is-ancestor", "--end-of-options", earlier, later];
        Ok(cmd::run(repo, &args)?.ok())
    }

    /// How many commits a range holds.
    ///
    /// # Errors
    /// [`Error::Git`] when the range is not one this repository can read.
    pub fn count(repo: &Path, range: &str) -> Result<u32> {
        let output = cmd::run_ok(repo, &["rev-list", "--count", "--end-of-options", range])?;
        let text = output.text()?;
        text.parse()
            .map_err(|_| Error::GitParse { args: output.args.clone(), record: text.to_owned() })
    }

    /// Fetch one branch of a repository on this machine, keeping no ref for it.
    ///
    /// # Errors
    /// [`Error::Git`] when the fetch failed, [`Error::InvalidValue`] when the path is not
    /// UTF-8.
    pub fn fetch_objects(repo: &Path, from: &Path, branch: &str) -> Result<()> {
        let source = text_of(from)?;
        let spec = format!("refs/heads/{branch}");
        cmd::run_ok(repo, &["fetch", "--quiet", "--no-tags", "--", source, &spec])?;
        Ok(())
    }

    fn text_of(path: &Path) -> Result<&str> {
        path.to_str().ok_or_else(|| Error::InvalidValue {
            kind: "path",
            value: path.to_string_lossy().into_owned(),
        })
    }

    /// Fetch one branch of a repository on this machine into a ref of Nodal's own.
    ///
    /// # Errors
    /// [`Error::Git`] when the fetch failed, [`Error::InvalidValue`] when the path is not
    /// UTF-8.
    pub fn fetch_branch(repo: &Path, from: &Path, branch: &str, into: &str) -> Result<Oid> {
        let source = text_of(from)?;
        let spec = format!("+refs/heads/{branch}:{into}");
        cmd::run_ok(repo, &["fetch", "--quiet", "--no-tags", "--", source, &spec])?;
        super::super::refs::read(repo, into)?
            .ok_or_else(|| Error::GitUnknownBranch { repo: repo.into(), branch: branch.to_owned() })
    }

    /// Take back a commit and leave what it held in the working tree.
    ///
    /// # Errors
    /// [`Error::Git`] when the reset failed.
    pub fn uncommit(repo: &Path, to: &Oid) -> Result<()> {
        if head(repo)? == *to {
            return Ok(());
        }
        cmd::run_ok(repo, &["reset", "--mixed", "--quiet", to.as_str()])?;
        Ok(())
    }

    /// The paths a stopped rebase could not merge.
    ///
    /// # Errors
    /// [`Error::Git`] when the index could not be read.
    pub fn conflicts(repo: &Path) -> Result<Vec<String>> {
        let output =
            cmd::run_ok(repo, &["diff", "--name-only", "--diff-filter=U", "-z", "--no-color"])?;
        Ok(output.records()?.iter().map(|record| (*record).to_owned()).collect())
    }

    fn head(repo: &Path) -> Result<Oid> {
        rev(repo, "HEAD")
    }

    fn rev(repo: &Path, revision: &str) -> Result<Oid> {
        let output = cmd::run_ok(repo, &["rev-parse", "--verify", "--end-of-options", revision])?;
        Oid::parse(output.text()?)
    }

    fn run_rebase(repo: &Path, git_dir: &Path, args: &[&str]) -> Result<Outcome> {
        let mut environment = identity(repo)?;
        environment.push(("GIT_EDITOR", String::from("true")));
        let borrowed: Vec<(&str, &OsStr)> =
            environment.iter().map(|(name, value)| (*name, OsStr::new(value.as_str()))).collect();
        let output = cmd::run_with(repo, args, &borrowed)?;
        if output.ok() {
            return Ok(Outcome::Done);
        }
        if rebasing(git_dir) {
            return Ok(Outcome::Conflict);
        }
        Err(Error::Git {
            repo: repo.to_path_buf(),
            args: output.args,
            code: output.code,
            stderr: output.stderr,
        })
    }

    fn identity(repo: &Path) -> Result<Vec<(&'static str, String)>> {
        let configured = cmd::run(repo, &["config", "--get", "user.email"])?;
        if configured.ok() && !configured.text()?.is_empty() {
            return Ok(Vec::new());
        }
        Ok(super::super::snapshot::IDENTITY
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect())
    }

    fn author_of(repo: &Path, revision: &str) -> Result<Vec<(&'static str, String)>> {
        let format = "--format=%an%n%ae%n%aI";
        let output = cmd::run_ok(repo, &["log", "-1", format, "--end-of-options", revision])?;
        let read = output.lines()?;
        let [name, email, date] = read.as_slice() else {
            return Ok(Vec::new());
        };
        Ok(vec![
            ("GIT_AUTHOR_NAME", (*name).to_owned()),
            ("GIT_AUTHOR_EMAIL", (*email).to_owned()),
            ("GIT_AUTHOR_DATE", (*date).to_owned()),
        ])
    }
}

/// Post-clone scrub: make a copy-on-write clone of a base into a repository of its own.
pub mod scrub {
    use std::path::{Path, PathBuf};

    use super::super::{cmd, preflight, refs, worktree};
    use crate::error::{Error, Result};

    const WORKTREES: &str = "worktrees";

    /// What the scrub should leave HEAD pointing at.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Options {
        /// Branch HEAD must name afterwards, short form. `None` leaves HEAD as it is.
        pub head_branch: Option<String>,
    }

    /// What the scrub changed. Every field is `false`/`None` on a repeat run.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Report {
        /// Inherited worktree registrations were present and were removed.
        pub worktrees_removed: bool,
        /// HEAD was repointed at this branch.
        pub head_set: Option<String>,
        /// `gc.auto` was not `0` and is now.
        pub gc_auto_disabled: bool,
        /// A `core.hooksPath` pointing outside this repository was removed.
        pub hooks_path_cleared: Option<PathBuf>,
    }

    struct Target<'a> {
        /// The repository root.
        repo: &'a Path,
        /// Its Git directory.
        git_dir: PathBuf,
    }

    pub(crate) fn apply(
        repo: &Path,
        layout: &worktree::Layout,
        options: &Options,
    ) -> Result<Report> {
        if layout.kind != worktree::Kind::Main {
            return Err(Error::GitLinkedWorktree {
                repo: PathBuf::from(repo),
                git_dir: layout.git_dir.clone(),
            });
        }
        let inspected = preflight::inspect(&layout.git_dir);
        if !inspected.is_clear() {
            return Err(Error::GitInProgress {
                repo: PathBuf::from(repo),
                states: inspected.states,
            });
        }
        let target = Target { repo, git_dir: layout.git_dir.clone() };
        Ok(Report {
            worktrees_removed: remove_worktrees(&target)?,
            head_set: set_head(&target, options.head_branch.as_deref())?,
            gc_auto_disabled: disable_gc(&target)?,
            hooks_path_cleared: clear_outside_hooks_path(&target)?,
        })
    }

    fn remove_worktrees(target: &Target<'_>) -> Result<bool> {
        let path = target.git_dir.join(WORKTREES);
        if !path.exists() {
            return Ok(false);
        }
        std::fs::remove_dir_all(&path).map_err(Error::io(&path))?;
        Ok(true)
    }

    fn set_head(target: &Target<'_>, branch: Option<&str>) -> Result<Option<String>> {
        let Some(branch) = branch else { return Ok(None) };
        let name = format!("refs/heads/{branch}");
        if refs::read(target.repo, &name)?.is_none() {
            return Err(Error::GitUnknownBranch {
                repo: PathBuf::from(target.repo),
                branch: branch.to_owned(),
            });
        }
        let current = cmd::run(target.repo, &["symbolic-ref", "--quiet", "HEAD"])?;
        if current.ok() && current.text()? == name {
            return Ok(None);
        }
        cmd::run_ok(target.repo, &["symbolic-ref", "HEAD", &name])?;
        Ok(Some(branch.to_owned()))
    }

    fn disable_gc(target: &Target<'_>) -> Result<bool> {
        if config(target.repo, "gc.auto")? == Some("0".to_owned()) {
            return Ok(false);
        }
        cmd::run_ok(target.repo, &["config", "gc.auto", "0"])?;
        Ok(true)
    }

    fn clear_outside_hooks_path(target: &Target<'_>) -> Result<Option<PathBuf>> {
        let Some(configured) = config(target.repo, "core.hooksPath")? else { return Ok(None) };
        let path = PathBuf::from(&configured);
        if contains(target.repo, &path) {
            return Ok(None);
        }
        cmd::run_ok(target.repo, &["config", "--unset-all", "core.hooksPath"])?;
        Ok(Some(path))
    }

    fn contains(root: &Path, path: &Path) -> bool {
        if path.is_relative() {
            return true;
        }
        let resolved = |p: &Path| p.canonicalize().unwrap_or_else(|_| PathBuf::from(p));
        resolved(path).starts_with(resolved(root))
    }

    fn config(repo: &Path, key: &str) -> Result<Option<String>> {
        let output = cmd::run(repo, &["config", "--get", key])?;
        if !output.ok() {
            return Ok(None);
        }
        Ok(Some(output.text()?.to_owned()))
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;

        use super::contains;

        #[test]
        fn relative_hooks_paths_stay_and_outside_paths_do_not() {
            assert!(contains(Path::new("/home/u/unit"), Path::new(".husky")));
            assert!(contains(Path::new("/home/u/unit"), Path::new("/home/u/unit/.git/hooks")));
            assert!(!contains(Path::new("/home/u/unit"), Path::new("/home/u/source/.husky")));
        }
    }
}

/// The work-in-progress snapshot: one commit that holds everything a home has, made
/// without touching the index the person is using.
pub mod snapshot {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use super::super::cmd;
    use super::super::oid::Oid;
    use crate::error::Result;

    const INDEX_VAR: &str = "GIT_INDEX_FILE";

    const INDEX_FILE: &str = "nodal-wip-index";

    const LOCK_SUFFIX: &str = ".lock";

    const REASON: &str = "nodal: work-in-progress snapshot";

    pub(crate) const IDENTITY: [(&str, &str); 4] = [
        ("GIT_AUTHOR_NAME", "nodal"),
        ("GIT_AUTHOR_EMAIL", "nodal@localhost"),
        ("GIT_COMMITTER_NAME", "nodal"),
        ("GIT_COMMITTER_EMAIL", "nodal@localhost"),
    ];

    /// What a snapshot recorded.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Snapshot {
        /// The ref the commit was written to.
        pub reference: String,
        /// The commit itself.
        pub commit: Oid,
        /// Whether the working tree held anything `HEAD` did not. `false` means the commit
        /// is `HEAD`'s own tree, kept so that the branch's commits survive as well.
        pub had_changes: bool,
    }

    /// Commit everything in `repo` to `reference`, and return what was written.
    ///
    /// # Errors
    /// [`crate::Error::Git`] when any of the four plumbing commands failed,
    /// [`crate::Error::GitOid`] when one of them did not answer with an object id, and
    /// [`crate::Error::Io`] when the temporary index or its lock could not be removed.
    pub fn take(
        repo: &Path,
        git_dir: &Path,
        reference: &str,
        message: &str,
    ) -> Result<Option<Snapshot>> {
        let Some(head) = head_commit(repo)? else { return Ok(None) };
        let index = git_dir.join(INDEX_FILE);
        remove(&index)?;
        let taken = build(repo, &index, &head, message);
        remove(&index)?;
        let (tree, commit) = taken?;
        let had_changes = tree != tree_of(repo, &head)?;
        super::super::refs::write(repo, reference, &commit, REASON)?;
        Ok(Some(Snapshot { reference: reference.to_owned(), commit, had_changes }))
    }

    /// One snapshot this repository holds, as a report lists it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Taken {
        /// The ref it is on.
        pub reference: String,
        /// The commit.
        pub commit: Oid,
        /// When the commit was made, which is when the snapshot was taken.
        pub taken_at: crate::model::Timestamp,
    }

    /// Every snapshot of a unit this repository holds, oldest first.
    ///
    /// # Errors
    /// [`crate::Error::Git`] when `git for-each-ref` failed, and
    /// [`crate::Error::GitParse`] on a record this cannot read.
    pub fn list(repo: &Path, unit_id: &str) -> Result<Vec<Taken>> {
        let prefix = format!("{}{unit_id}/", super::super::refs::NAMESPACE);
        let output = cmd::run_ok(
            repo,
            &[
                "for-each-ref",
                "--sort=committerdate",
                "--format=%(objectname) %(committerdate:unix) %(refname)",
                &prefix,
            ],
        )?;
        output
            .lines()?
            .iter()
            .map(|line| read_record(line, &output.args))
            .collect::<Result<Vec<_>>>()
    }

    fn read_record(line: &str, args: &[String]) -> Result<Taken> {
        let unreadable = || crate::Error::GitParse { args: args.to_vec(), record: line.to_owned() };
        let (commit, rest) = line.split_once(' ').ok_or_else(unreadable)?;
        let (seconds, name) = rest.split_once(' ').ok_or_else(unreadable)?;
        let taken_at = seconds
            .parse::<i64>()
            .ok()
            .and_then(|seconds| crate::model::Timestamp::from_unix_seconds(seconds).ok())
            .ok_or_else(unreadable)?;
        Ok(Taken { reference: name.to_owned(), commit: Oid::parse(commit)?, taken_at })
    }

    fn head_commit(repo: &Path) -> Result<Option<Oid>> {
        let output = cmd::run(repo, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
        if !output.ok() {
            return Ok(None);
        }
        Ok(Some(Oid::parse(output.text()?)?))
    }

    fn build(repo: &Path, index: &Path, head: &Oid, message: &str) -> Result<(Oid, Oid)> {
        let variable: [(&str, &OsStr); 1] = [(INDEX_VAR, index.as_os_str())];
        cmd::run_ok_with(repo, &["read-tree", head.as_str()], &variable)?;
        cmd::run_ok_with(repo, &["add", "--all", "--", "."], &variable)?;
        let tree = Oid::parse(cmd::run_ok_with(repo, &["write-tree"], &variable)?.text()?)?;
        let mut committing: Vec<(&str, &OsStr)> = vec![(INDEX_VAR, index.as_os_str())];
        committing.extend(IDENTITY.iter().map(|(name, value)| (*name, OsStr::new(value))));
        let made = cmd::run_ok_with(
            repo,
            &["commit-tree", tree.as_str(), "-p", head.as_str(), "-m", message],
            &committing,
        )?;
        Ok((tree, Oid::parse(made.text()?)?))
    }

    fn tree_of(repo: &Path, commit: &Oid) -> Result<Oid> {
        let peeled = format!("{}^{{tree}}", commit.as_str());
        Oid::parse(cmd::run_ok(repo, &["rev-parse", "--verify", peeled.as_str()])?.text()?)
    }

    fn remove(index: &Path) -> Result<()> {
        delete(index)?;
        delete(&lock_beside(index))
    }

    fn lock_beside(index: &Path) -> PathBuf {
        let mut name = index.as_os_str().to_owned();
        name.push(LOCK_SUFFIX);
        PathBuf::from(name)
    }

    fn delete(path: &Path) -> Result<()> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(crate::Error::io(path)(error)),
        }
    }
}

/// Worktree detection, and the record a repository keeps of the worktrees it has.
pub mod worktree {
    use std::path::{Path, PathBuf};

    use super::super::cmd;
    use crate::error::{Error, Result};

    /// How a repository is laid out.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Kind {
        /// An ordinary repository with its own Git directory.
        Main,
        /// A linked worktree whose objects and refs live in another repository.
        Linked,
        /// A repository with no working tree.
        Bare,
    }

    /// Where a repository keeps its Git state.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Layout {
        /// How the repository is laid out.
        pub kind: Kind,
        /// The Git directory of this checkout; per-worktree for a linked worktree.
        pub git_dir: PathBuf,
        /// The shared Git directory: equal to `git_dir` unless this is a linked worktree.
        pub common_dir: PathBuf,
    }

    impl Layout {
        /// Whether this checkout shares its objects and refs with another one.
        #[must_use]
        pub fn is_linked(&self) -> bool {
            self.kind == Kind::Linked
        }
    }

    /// One worktree of a repository, as `git worktree list --porcelain` states it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Registered {
        /// Where the working tree is.
        pub path: PathBuf,
        /// The branch it has checked out, `None` when its HEAD is detached.
        pub branch: Option<String>,
        /// The reason a lock was taken, when the worktree is locked. An empty string is a
        /// lock with no reason given, which is still a lock.
        pub locked: Option<String>,
        /// Why the repository calls this worktree prunable, when it does. An empty string
        /// is the verdict with no reason given, which is still the verdict.
        pub prunable: Option<String>,
    }

    pub(crate) fn list(repo: &Path) -> Result<Vec<Registered>> {
        let output = cmd::run_ok(repo, &["worktree", "list", "--porcelain"])?;
        Ok(parse_list(output.text()?))
    }

    pub(crate) fn remove(repo: &Path, worktree: &Path) -> Result<()> {
        let path = worktree.to_str().ok_or_else(|| Error::GitEncoding {
            args: vec![String::from("worktree"), String::from("remove")],
        })?;
        cmd::run_ok(repo, &["worktree", "remove", "--", path])?;
        Ok(())
    }

    pub(crate) fn add(repo: &Path, path: &Path, branch: &str) -> Result<()> {
        let target = path.to_str().ok_or_else(|| Error::GitEncoding {
            args: vec![String::from("worktree"), String::from("add")],
        })?;
        cmd::run_ok(repo, &["worktree", "add", "-b", branch, "--", target])?;
        Ok(())
    }

    fn parse_list(text: &str) -> Vec<Registered> {
        let mut worktrees: Vec<Registered> = Vec::new();
        for line in text.lines() {
            let (word, value) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "worktree" => worktrees.push(Registered {
                    path: PathBuf::from(value),
                    branch: None,
                    locked: None,
                    prunable: None,
                }),
                "branch" => {
                    if let Some(last) = worktrees.last_mut() {
                        last.branch = Some(value.trim_start_matches("refs/heads/").to_owned());
                    }
                }
                "locked" => {
                    if let Some(last) = worktrees.last_mut() {
                        last.locked = Some(value.to_owned());
                    }
                }
                "prunable" => {
                    if let Some(last) = worktrees.last_mut() {
                        last.prunable = Some(value.to_owned());
                    }
                }
                _ => {}
            }
        }
        worktrees
    }

    #[must_use]
    pub(crate) fn classify(git_dir: PathBuf, common_dir: PathBuf, bare: bool) -> Layout {
        let kind = if bare {
            Kind::Bare
        } else if git_dir == common_dir {
            Kind::Main
        } else {
            Kind::Linked
        };
        Layout { kind, git_dir, common_dir }
    }

    const RELOCATING: [&str; 3] = ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE"];

    pub(crate) fn ordinary(root: &Path) -> Option<Layout> {
        if RELOCATING.iter().any(|name| std::env::var_os(name).is_some()) {
            return None;
        }
        let git_dir = root.join(".git");
        if !git_dir.is_dir() || !git_dir.join("HEAD").exists() || !git_dir.join("refs").exists() {
            return None;
        }
        if git_dir.join("commondir").exists() {
            return None;
        }
        if !states_a_working_tree(&git_dir.join("config")) {
            return None;
        }
        let canonical = std::fs::canonicalize(&git_dir).ok()?;
        Some(Layout { kind: Kind::Main, git_dir: canonical.clone(), common_dir: canonical })
    }

    fn states_a_working_tree(config: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(config) else {
            return false;
        };
        text.lines().filter_map(bare_value).all(|value| {
            matches!(value.to_ascii_lowercase().as_str(), "false" | "no" | "off" | "0")
        })
    }

    fn bare_value(line: &str) -> Option<&str> {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "bare").then(|| value.trim())
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::PathBuf;

        use super::{Kind, bare_value, classify, parse_list};

        #[test]
        fn a_locked_worktree_states_the_reason_it_was_locked() {
            let listed = parse_list(concat!(
                "worktree /r\nHEAD abc\nbranch refs/heads/main\n\n",
                "worktree /r/.claude/worktrees/w1\nHEAD abc\ndetached\n\n",
                "worktree /r/.claude/worktrees/w2\nHEAD abc\nbranch refs/heads/feat\nlocked an agent is here\n",
            ));
            assert_eq!(listed.len(), 3);
            assert_eq!(listed[0].branch.as_deref(), Some("main"));
            assert!(listed[0].locked.is_none());
            assert_eq!(listed[1].branch, None, "a detached worktree names no branch");
            assert_eq!(listed[2].locked.as_deref(), Some("an agent is here"));
        }

        #[test]
        fn a_prunable_worktree_carries_gits_verdict_and_its_reason() {
            let listed = parse_list(concat!(
                "worktree /r\nHEAD abc\nbranch refs/heads/main\n\n",
                "worktree /tmp/gone\nHEAD abc\nbranch refs/heads/gone\n",
                "prunable gitdir file points to non-existent location\n\n",
                "worktree /tmp/hollow\nHEAD abc\nbranch refs/heads/hollow\nprunable\n",
            ));
            assert_eq!(listed.len(), 3);
            assert!(listed[0].prunable.is_none());
            assert_eq!(
                listed[1].prunable.as_deref(),
                Some("gitdir file points to non-existent location")
            );
            assert!(listed[2].prunable.is_some(), "a verdict with no reason is still the verdict");
            assert_eq!(listed[2].prunable.as_deref(), Some(""));
        }

        #[test]
        fn a_lock_with_no_reason_is_still_a_lock() {
            let listed = parse_list("worktree /r/w\nHEAD abc\nlocked\n");
            assert_eq!(listed[0].locked.as_deref(), Some(""));
        }

        #[test]
        fn separate_directories_mean_a_linked_worktree() {
            let main = classify(PathBuf::from("/r/.git"), PathBuf::from("/r/.git"), false);
            assert_eq!(main.kind, Kind::Main);
            assert!(!main.is_linked());

            let linked =
                classify(PathBuf::from("/r/.git/worktrees/w"), PathBuf::from("/r/.git"), false);
            assert!(linked.is_linked());

            let bare = classify(PathBuf::from("/r.git"), PathBuf::from("/r.git"), true);
            assert_eq!(bare.kind, Kind::Bare);
        }

        #[test]
        fn a_bare_line_is_read_and_every_other_line_is_not() {
            assert_eq!(bare_value("\tbare = false"), Some("false"));
            assert_eq!(bare_value("bare=true"), Some("true"));
            assert_eq!(bare_value("\tlogallrefupdates = true"), None);
            assert_eq!(bare_value("[core]"), None);
        }
    }
}
