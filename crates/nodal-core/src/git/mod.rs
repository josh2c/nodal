//! The Git facade: every `git` invocation Nodal makes goes through this type.

mod ops;
mod plumbing;
pub mod status;

pub use crate::git::ops::{carry, merge, scrub, snapshot, worktree};
pub use crate::git::plumbing::{
    branches, cmd, fetched, history, host, ignored, integration, layout, oid, outside, preflight,
    push, refs, remote, tree,
};

use std::path::{Path, PathBuf};

pub use self::history::{Commit, FileChange};
pub use self::integration::{Divergence, Integration, Standing};
pub use self::oid::{Oid, union};
pub use self::outside::Reaches;
use crate::error::{Error, Result};

/// A branch and the commit it points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// Short name, without `refs/heads/`.
    pub name: String,
    /// The commit at its tip.
    pub oid: Oid,
}

/// A repository Nodal reads and writes: a unit's home, a base, or a user's checkout.
#[derive(Debug, Clone)]
pub struct Git {
    /// The directory `git` is run in.
    root: PathBuf,
}

impl Git {
    /// Open a repository at `root`.
    ///
    /// # Errors
    /// [`Error::NotARepository`] when `root` is not inside a Git repository,
    /// [`Error::GitSpawn`] when `git` could not be started.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let git = Self { root: root.into() };
        if cmd::run(&git.root, &["rev-parse", "--git-dir"])?.ok() {
            Ok(git)
        } else {
            Err(Error::NotARepository { path: git.root })
        }
    }

    /// Open a repository at `root` without asking Git whether it is one.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The directory every invocation runs in.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where this checkout keeps its Git state, and whether it shares it with another.
    ///
    /// # Errors
    /// [`Error::Git`] when `git rev-parse` failed.
    pub fn layout(&self) -> Result<worktree::Layout> {
        if let Some(layout) = worktree::ordinary(&self.root) {
            return Ok(layout);
        }
        let paths = cmd::run_ok(
            &self.root,
            &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"],
        )?;
        let lines = paths.lines()?;
        let [git_dir, common_dir] = lines.as_slice() else {
            return Err(Error::GitParse {
                args: paths.args.clone(),
                record: paths.text()?.to_owned(),
            });
        };
        let bare = cmd::run_ok(&self.root, &["rev-parse", "--is-bare-repository"])?;
        Ok(worktree::classify(
            PathBuf::from(git_dir),
            PathBuf::from(common_dir),
            bare.text()? == "true",
        ))
    }

    /// The root of this checkout's working tree.
    ///
    /// # Errors
    /// [`Error::Git`] when the checkout is bare and has no working tree.
    pub fn top_level(&self) -> Result<PathBuf> {
        let output = cmd::run_ok(&self.root, &["rev-parse", "--show-toplevel"])?;
        Ok(PathBuf::from(output.text()?))
    }

    /// The Git directory of this checkout.
    ///
    /// # Errors
    /// As [`Git::layout`].
    pub fn git_dir(&self) -> Result<PathBuf> {
        Ok(self.layout()?.git_dir)
    }

    /// Resolve a revision to a full object id.
    ///
    /// # Errors
    /// [`Error::Git`] when the revision is unknown, [`Error::GitOid`] on unreadable output.
    pub fn rev_parse(&self, rev: &str) -> Result<Oid> {
        let output = cmd::run_ok(&self.root, &["rev-parse", "--verify", "--end-of-options", rev])?;
        Oid::parse(output.text()?)
    }

    /// Resolve a revision, `None` when it does not exist.
    ///
    /// # Errors
    /// [`Error::GitOid`] when a resolved id could not be read.
    pub fn rev_parse_opt(&self, rev: &str) -> Result<Option<Oid>> {
        let output =
            cmd::run(&self.root, &["rev-parse", "--verify", "--quiet", "--end-of-options", rev])?;
        if !output.ok() {
            return Ok(None);
        }
        Ok(Some(Oid::parse(output.text()?)?))
    }

    /// The tree object each of these commits names, in the order they were given.
    ///
    /// # Errors
    /// [`Error::Git`] when a commit could not be resolved, [`Error::GitOid`] on
    /// unreadable output.
    pub fn trees_of(&self, commits: &[Oid]) -> Result<Vec<Oid>> {
        tree::of(&self.root, commits)
    }

    /// List the tree at a revision. `recursive` walks subtrees; `paths` limits the walk.
    ///
    /// # Errors
    /// [`Error::Git`] when the revision is unknown, [`Error::GitParse`] on an unreadable
    /// record.
    pub fn ls_tree(&self, rev: &str, recursive: bool, paths: &[&str]) -> Result<Vec<tree::Entry>> {
        let mut args = vec!["ls-tree", "-z", "--full-tree"];
        if recursive {
            args.push("-r");
        }
        args.push(rev);
        args.push("--");
        args.extend_from_slice(paths);
        let output = cmd::run_ok(&self.root, &args)?;
        tree::parse(&output.args, &output.records()?)
    }

    /// Read the working tree's status, untracked files included, ignored files excluded.
    ///
    /// # Errors
    /// [`Error::Git`] when `git status` failed, [`Error::GitParse`] on an unreadable record.
    pub fn status(&self) -> Result<status::Summary> {
        self.status_reading(&[])
    }

    /// The same, with every submodule reported whatever the configuration says to ignore
    /// about it.
    ///
    /// # Errors
    /// As [`Git::status`].
    pub fn status_of_submodules_too(&self) -> Result<status::Summary> {
        self.status_reading(&["--ignore-submodules=none"])
    }

    fn status_reading(&self, extra: &[&str]) -> Result<status::Summary> {
        let mut args = vec!["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"];
        args.extend_from_slice(extra);
        let output = cmd::run_ok(&self.root, &args)?;
        status::parse(&output.args, &output.records()?)
    }

    /// Where the checked-out branch stands against `base`: how far it has moved, and
    /// what merging it into `base` would do.
    ///
    /// # Errors
    /// [`Error::Git`] when `base` is not a revision this repository has,
    /// [`Error::GitParse`] when a count or a tree identifier could not be read.
    pub fn standing(&self, base: &str) -> Result<integration::Standing> {
        integration::standing(&self.root, base)
    }

    /// The commits in `range`, newest first, at most `limit` of them.
    ///
    /// # Errors
    /// [`Error::Git`] when the range is not one this repository has,
    /// [`Error::GitParse`] on a record that is not a commit.
    pub fn log(&self, range: &str, limit: u32) -> Result<Vec<history::Commit>> {
        let count = limit.to_string();
        let args = [
            "log",
            "-z",
            "--no-decorate",
            "--format=%H %s",
            "--max-count",
            count.as_str(),
            "--end-of-options",
            range,
        ];
        history::commits(&cmd::run_ok(&self.root, &args)?)
    }

    /// Which files differ across `range`, and how each one differs.
    ///
    /// # Errors
    /// [`Error::Git`] when the range is not one this repository has,
    /// [`Error::GitParse`] on a status with no path after it.
    pub fn changed_files(&self, range: &str) -> Result<Vec<history::FileChange>> {
        let args =
            ["diff", "--name-status", "-z", "--find-renames", "--end-of-options", range, "--"];
        history::changes(&cmd::run_ok(&self.root, &args)?)
    }

    /// Which of `paths` this repository tracks, asked once for the whole set.
    ///
    /// # Errors
    /// [`Error::Git`] when `git ls-files` failed, [`Error::GitEncoding`] when a path is
    /// not UTF-8.
    pub fn tracked(&self, paths: &[&str]) -> Result<Vec<PathBuf>> {
        let mut args = vec!["ls-files", "-z", "--"];
        args.extend_from_slice(paths);
        let output = cmd::run_ok(&self.root, &args)?;
        Ok(output.records()?.into_iter().map(PathBuf::from).collect())
    }

    /// The branch HEAD names, `None` when HEAD is detached.
    ///
    /// # Errors
    /// [`Error::GitEncoding`] when the name is not UTF-8.
    pub fn current_branch(&self) -> Result<Option<String>> {
        let output = cmd::run(&self.root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
        if !output.ok() {
            return Ok(None);
        }
        Ok(Some(output.text()?.to_owned()))
    }

    /// Every local branch, sorted by name.
    ///
    /// # Errors
    /// [`Error::Git`] when `git for-each-ref` failed.
    pub fn branches(&self) -> Result<Vec<Branch>> {
        let listed = refs::list(&self.root, "refs/heads/")?;
        Ok(listed
            .into_iter()
            .map(|reference| Branch {
                name: reference.name.trim_start_matches("refs/heads/").to_owned(),
                oid: reference.oid,
            })
            .collect())
    }

    /// Every local branch, with what one `git for-each-ref` states about each: when
    /// its tip was committed, what upstream it names, and whether that upstream is
    /// gone.
    ///
    /// # Errors
    /// [`Error::Git`] when `git for-each-ref` failed, [`Error::GitParse`] on a record
    /// that could not be read.
    pub fn local_branches(&self) -> Result<Vec<branches::Local>> {
        branches::locals(&self.root)
    }

    /// The names of every local branch `base` already holds.
    ///
    /// # Errors
    /// [`Error::GitEncoding`] when a name is not UTF-8.
    pub fn merged_into(&self, base: &str) -> Result<std::collections::BTreeSet<String>> {
        branches::merged_into(&self.root, base)
    }

    /// Whether a local branch exists.
    ///
    /// # Errors
    /// [`Error::Git`] when `git` failed for a reason other than a missing ref.
    pub fn branch_exists(&self, name: &str) -> Result<bool> {
        Ok(refs::read(&self.root, &format!("refs/heads/{name}"))?.is_some())
    }

    /// Create a branch at `start`, or at HEAD when `start` is `None`. Not idempotent:
    /// Git refuses a branch that already exists, which is how unit branches stay unique
    /// inside a repository.
    ///
    /// # Errors
    /// [`Error::Git`] when the branch exists or the start point is unknown.
    pub fn create_branch(&self, name: &str, start: Option<&str>) -> Result<()> {
        let mut args = vec!["branch", "--", name];
        args.extend(start);
        cmd::run_ok(&self.root, &args)?;
        Ok(())
    }

    /// Create a branch and check it out, the `nodal new` step after a clone is scrubbed.
    ///
    /// # Errors
    /// [`Error::Git`] when the branch exists or the working tree would be overwritten.
    pub fn switch_new(&self, name: &str, start: Option<&str>) -> Result<()> {
        let mut args = vec!["switch", "--create", name];
        args.extend(start);
        cmd::run_ok(&self.root, &args)?;
        Ok(())
    }

    /// Check out an existing branch.
    ///
    /// # Errors
    /// [`Error::Git`] when the branch is unknown or the working tree would be overwritten.
    pub fn switch(&self, name: &str) -> Result<()> {
        cmd::run_ok(&self.root, &["switch", "--", name])?;
        Ok(())
    }

    /// Delete a local branch. `force` deletes one whose commits are not merged.
    ///
    /// # Errors
    /// [`Error::Git`] when the branch is checked out, unknown, or unmerged without `force`.
    pub fn delete_branch(&self, name: &str, force: bool) -> Result<()> {
        let flag = if force { "-D" } else { "-d" };
        cmd::run_ok(&self.root, &["branch", flag, "--", name])?;
        Ok(())
    }

    /// Read a full ref name, `None` when it does not exist.
    ///
    /// # Errors
    /// [`Error::Git`] when `git` failed for a reason other than a missing ref.
    pub fn read_ref(&self, name: &str) -> Result<Option<Oid>> {
        refs::read(&self.root, name)
    }

    /// Point a ref at an object, creating it if needed. `reason` goes in the reflog.
    ///
    /// # Errors
    /// [`Error::Git`] when `git update-ref` refused the name or the object.
    pub fn write_ref(&self, name: &str, oid: &Oid, reason: &str) -> Result<()> {
        refs::write(&self.root, name, oid, reason)
    }

    /// Delete a ref; deleting one that does not exist succeeds.
    ///
    /// # Errors
    /// [`Error::Git`] when `git update-ref -d` failed.
    pub fn delete_ref(&self, name: &str) -> Result<()> {
        refs::delete(&self.root, name)
    }

    /// Every ref under a prefix, sorted by name.
    ///
    /// # Errors
    /// [`Error::Git`] when `git for-each-ref` failed.
    pub fn list_refs(&self, prefix: &str) -> Result<Vec<refs::Ref>> {
        refs::list(&self.root, prefix)
    }

    /// The commits this repository last saw on any remote, as the tips of its own
    /// remote-tracking refs.
    ///
    /// # Errors
    /// [`Error::Git`] when `git for-each-ref` failed.
    pub fn seen_on_remotes(&self) -> Result<Vec<Oid>> {
        Ok(refs::list(&self.root, "refs/remotes/")?.into_iter().map(|one| one.oid).collect())
    }

    /// The names of the refs of this repository that reach any of `commits`.
    #[must_use]
    pub fn reaching(&self, commits: &[Oid], limit: usize) -> Vec<String> {
        refs::reaching(&self.root, commits, limit)
    }

    /// Every ref this repository has, sorted by name.
    ///
    /// # Errors
    /// [`Error::Git`] when `git for-each-ref` failed.
    pub fn all_refs(&self) -> Result<Vec<refs::Ref>> {
        refs::all(&self.root)
    }

    /// Which of `wanted` a ref of this repository reaches.
    ///
    /// # Errors
    /// [`Error::Git`] when `rev-list` failed.
    pub fn held(&self, wanted: &[Oid]) -> Result<Vec<Oid>> {
        outside::held(&self.root, wanted)
    }

    /// Which of `wanted` this repository reaches from a ref it keeps of its own accord.
    ///
    /// # Errors
    /// [`Error::Git`] when `rev-list` failed.
    pub fn owned(&self, wanted: &[Oid]) -> Result<Reaches> {
        outside::owned(&self.root, wanted)
    }

    /// How many objects behind `commits` this repository has not got, walking only what
    /// those commits add over `boundary`.
    ///
    /// # Errors
    /// [`Error::Git`] when `rev-list` failed.
    pub fn missing_objects(&self, commits: &[Oid], boundary: &[Oid]) -> Result<usize> {
        outside::missing_objects(&self.root, commits, boundary)
    }

    /// The parents of `commits` that none of `commits` is, which bounds an object walk.
    ///
    /// # Errors
    /// [`Error::Git`] when `rev-list` failed.
    pub fn boundary_of(&self, commits: &[Oid]) -> Result<Vec<Oid>> {
        outside::boundary_of(&self.root, commits)
    }

    /// Whether this repository fetches the objects it has not got rather than holding
    /// them, which is what a partial clone does.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started.
    pub fn partial(&self) -> Result<bool> {
        outside::partial(&self.root)
    }

    /// Which of `wanted` this repository's object store has, at no traversal cost.
    ///
    /// # Errors
    /// [`Error::Git`] when `rev-list` failed.
    pub fn stores(&self, wanted: &[Oid]) -> Result<Vec<Oid>> {
        outside::stores(&self.root, wanted)
    }

    /// Which of `revs` none of `held` reaches. One process for all of them.
    ///
    /// # Errors
    /// [`Error::Git`] when a revision is unknown.
    pub fn among_outside(&self, revs: &[Oid], held: &[Oid]) -> Result<Vec<Oid>> {
        outside::among(&self.root, revs, held)
    }

    /// How many commits of `rev` none of `held` reaches.
    ///
    /// # Errors
    /// [`Error::Git`] when `rev` is unknown.
    pub fn count_outside(&self, rev: &str, held: &[Oid]) -> Result<usize> {
        outside::count(&self.root, rev, held)
    }

    /// The refspecs a remote fetches with, in the order the config lists them.
    ///
    /// # Errors
    /// [`Error::GitEncoding`] when a refspec is not UTF-8.
    pub fn fetch_refspecs(&self, remote: &str) -> Result<Vec<String>> {
        let key = format!("remote.{remote}.fetch");
        let output = cmd::run(&self.root, &["config", "--get-all", "--", &key])?;
        if !output.ok() {
            return Ok(Vec::new());
        }
        Ok(output.lines()?.iter().map(|line| (*line).to_owned()).collect())
    }

    /// The URL a remote fetches from, `None` when there is no such remote.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started, [`Error::GitEncoding`]
    /// when the URL is not UTF-8.
    pub fn remote_url(&self, name: &str) -> Result<Option<String>> {
        remote::url(&self.root, name)
    }

    /// Directories Git's ignore rules cover, relative to this checkout.
    ///
    /// # Errors
    /// [`Error::Git`] when `git ls-files` failed, [`Error::GitEncoding`] when a path is
    /// not UTF-8.
    pub fn ignored_directories(&self) -> Result<Vec<PathBuf>> {
        ignored::directories(&self.root)
    }

    /// Everything Git's ignore rules cover, relative to this checkout, files as well as
    /// directories.
    ///
    /// # Errors
    /// [`Error::Git`] when `git ls-files` failed, [`Error::GitEncoding`] when a path is
    /// not UTF-8.
    pub fn ignored_entries(&self) -> Result<Vec<ignored::Entry>> {
        ignored::entries(&self.root)
    }

    /// When HEAD was committed, as seconds since the epoch. `None` when there is no
    /// commit.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started, [`Error::GitEncoding`] when
    /// the output is not UTF-8, [`Error::GitParse`] when the timestamp could not be read.
    pub fn head_committed(&self) -> Result<Option<i64>> {
        history::head_committed(&self.root)
    }

    /// Every remote this repository names, in the order `git remote` lists them.
    ///
    /// # Errors
    /// [`Error::Git`] when `git remote` failed.
    pub fn remotes(&self) -> Result<Vec<String>> {
        remote::names(&self.root)
    }

    /// Send refs to a remote. The call `nodal done` reaches a network with.
    ///
    /// # Errors
    /// [`Error::Git`] when the push was refused or the remote could not be reached.
    pub fn push(&self, remote: &str, refspecs: &[String]) -> Result<()> {
        push::push(&self.root, remote, refspecs)
    }

    /// Which refs a remote holds under a prefix, in full.
    ///
    /// # Errors
    /// [`Error::Git`] when the remote refused or could not be reached.
    pub fn remote_refs(&self, remote: &str, prefix: &str) -> Result<Vec<String>> {
        push::list(&self.root, remote, prefix)
    }

    /// Delete refs on a remote, and answer with the ones that were Nodal's to delete.
    ///
    /// # Errors
    /// [`Error::Git`] when the remote refused the deletion.
    pub fn delete_remote_refs(&self, remote: &str, names: &[String]) -> Result<Vec<String>> {
        push::delete(&self.root, remote, names)
    }

    /// Fetch every branch and tag a remote has.
    ///
    /// # Errors
    /// [`Error::Git`] when the remote could not be reached or does not exist.
    pub fn fetch(&self, remote: &str) -> Result<()> {
        cmd::run_ok(&self.root, &["fetch", "--quiet", "--", remote])?;
        Ok(())
    }

    /// Fetch one revision out of a repository on this machine, by path.
    ///
    /// # Errors
    /// [`Error::Git`] when the path is not a repository or does not have the revision,
    /// [`Error::InvalidValue`] when the path is not UTF-8.
    pub fn fetch_from(&self, source: &Path, rev: &str) -> Result<()> {
        cmd::run_ok(&self.root, &["fetch", "--quiet", "--no-tags", "--", text_of(source)?, rev])?;
        Ok(())
    }

    /// Copy refs out of a repository on this machine, by path.
    ///
    /// # Errors
    /// [`Error::Git`] when the path is not a repository or a refspec was refused,
    /// [`Error::InvalidValue`] when the path is not UTF-8.
    pub fn refresh_from(&self, source: &Path, refspecs: &[&str]) -> Result<()> {
        let mut args = vec!["fetch", "--quiet", "--no-tags", "--prune", "--", text_of(source)?];
        args.extend_from_slice(refspecs);
        cmd::run_ok(&self.root, &args)?;
        Ok(())
    }

    /// The branch HEAD is on and the commit it is at, in one invocation.
    ///
    /// # Errors
    /// [`Error::GitOid`] when the resolved id could not be read.
    pub fn head_position(&self) -> Result<Option<(String, Oid)>> {
        let args = ["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"];
        let output = cmd::run(&self.root, &args)?;
        if !output.ok() {
            return Ok(None);
        }
        let lines = output.lines()?;
        let (Some(oid), Some(name)) = (lines.first(), lines.get(1)) else { return Ok(None) };
        let Some(branch) = name.strip_prefix("refs/heads/") else { return Ok(None) };
        Ok(Some((branch.to_owned(), Oid::parse(oid)?)))
    }

    /// The tracked paths that differ from HEAD, in the index or the tree, by name.
    ///
    /// # Errors
    /// As [`Git::status`].
    pub fn changed_tracked(&self) -> Result<Vec<PathBuf>> {
        let summary = self.status_reading(&["--untracked-files=no"])?;
        Ok(summary
            .entries
            .into_iter()
            .filter(|entry| {
                matches!(entry.state, status::State::Tracked { .. } | status::State::Unmerged)
            })
            .map(|entry| entry.path)
            .collect())
    }

    /// Put every tracked path back as HEAD has it: a changed file to its content, a
    /// staged addition and the new name of a rename removed. Untracked paths stay.
    ///
    /// # Errors
    /// [`Error::Git`] when Git refused.
    pub fn reset_to_head(&self) -> Result<()> {
        cmd::run_ok(&self.root, &["reset", "-q", "--hard", "HEAD"])?;
        Ok(())
    }

    /// Put the working tree at a revision, with HEAD detached at it.
    ///
    /// # Errors
    /// [`Error::Git`] when the revision is unknown or the checkout failed.
    pub fn checkout_detached(&self, rev: &str) -> Result<()> {
        cmd::run_ok(&self.root, &["checkout", "--force", "--detach", "--end-of-options", rev])?;
        Ok(())
    }

    /// How many commits separate two revisions: the size of their symmetric
    /// difference, which is the distance a neighbour is chosen by.
    ///
    /// # Errors
    /// [`Error::Git`] when either revision is unknown, [`Error::GitParse`] when the
    /// count could not be read.
    pub fn distance(&self, from: &str, to: &str) -> Result<u32> {
        let range = format!("{from}...{to}");
        let output = cmd::run_ok(&self.root, &["rev-list", "--count", &range])?;
        let text = output.text()?;
        text.parse()
            .map_err(|_| Error::GitParse { args: output.args.clone(), record: text.to_owned() })
    }

    /// Whether a commit is really in this repository's object database.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started.
    pub fn has_commit(&self, rev: &str) -> Result<bool> {
        let peeled = format!("{rev}^{{commit}}");
        let args = ["rev-parse", "--verify", "--quiet", "--end-of-options", peeled.as_str()];
        Ok(cmd::run(&self.root, &args)?.ok())
    }

    /// The top of the working tree this repository is a checkout of.
    ///
    /// # Errors
    /// [`Error::Git`] when `git rev-parse` failed, [`Error::GitEncoding`] when the path
    /// is not UTF-8.
    pub fn toplevel(&self) -> Result<PathBuf> {
        let output =
            cmd::run_ok(&self.root, &["rev-parse", "--path-format=absolute", "--show-toplevel"])?;
        Ok(PathBuf::from(output.text()?))
    }

    /// Every worktree this repository has, the main one included.
    ///
    /// # Errors
    /// [`Error::Git`] when `git worktree list` failed, [`Error::GitEncoding`] when its
    /// output is not UTF-8.
    pub fn worktrees(&self) -> Result<Vec<worktree::Registered>> {
        worktree::list(&self.root)
    }

    /// Remove a linked worktree of this repository.
    ///
    /// # Errors
    /// [`Error::Git`] when Git refused, [`Error::GitEncoding`] when the path is not UTF-8.
    pub fn remove_worktree(&self, path: &Path) -> Result<()> {
        worktree::remove(&self.root, path)
    }

    /// Make a linked worktree of this repository at `path`, on a new branch.
    ///
    /// # Errors
    /// [`Error::Git`] when Git refused, [`Error::GitEncoding`] when the path is not
    /// UTF-8.
    pub fn add_worktree(&self, path: &Path, branch: &str) -> Result<()> {
        worktree::add(&self.root, path, branch)
    }

    /// Which Git operations, if any, are in progress here.
    ///
    /// # Errors
    /// As [`Git::layout`].
    pub fn preflight(&self) -> Result<preflight::Report> {
        Ok(preflight::inspect(&self.git_dir()?))
    }

    /// Refuse to go on when a Git operation is in progress.
    ///
    /// # Errors
    /// [`Error::GitInProgress`] listing every state found; otherwise as [`Git::layout`].
    pub fn ensure_no_operation_in_progress(&self) -> Result<()> {
        let report = self.preflight()?;
        if report.is_clear() {
            return Ok(());
        }
        Err(Error::GitInProgress { repo: self.root.clone(), states: report.states })
    }

    /// Commit everything this repository holds to a ref, without touching its index.
    ///
    /// # Errors
    /// [`Error::Git`] when a plumbing command failed, [`Error::Io`] when the temporary
    /// index could not be removed.
    pub fn snapshot(&self, reference: &str, message: &str) -> Result<Option<snapshot::Snapshot>> {
        snapshot::take(&self.root, &self.git_dir()?, reference, message)
    }

    /// Scrub the Git state a copy-on-write clone inherited from its base.
    ///
    /// # Errors
    /// [`Error::GitLinkedWorktree`] on a linked or bare checkout, [`Error::GitInProgress`]
    /// when the clone inherited a half-finished operation, [`Error::GitUnknownBranch`] when
    /// the head branch does not exist, [`Error::Io`] when a removal failed.
    pub fn scrub(&self, options: &scrub::Options) -> Result<scrub::Report> {
        scrub::apply(&self.root, &self.layout()?, options)
    }

    /// Commit everything the working tree holds, untracked files included.
    ///
    /// # Errors
    /// As [`merge::commit_all`].
    pub fn commit_all(&self, message: &str) -> Result<Option<Oid>> {
        merge::commit_all(&self.root, message)
    }

    /// Fold what the branch has since its merge base with `onto` into one commit.
    ///
    /// # Errors
    /// As [`merge::squash`].
    pub fn squash(&self, onto: &Oid, message: &str) -> Result<Option<Oid>> {
        merge::squash(&self.root, onto, message)
    }

    /// Rebase the checked-out branch onto a commit, or carry on a rebase in progress.
    ///
    /// # Errors
    /// As [`merge::rebase`].
    pub fn rebase(&self, onto: &Oid) -> Result<merge::Outcome> {
        merge::rebase(&self.root, &self.git_dir()?, onto)
    }

    /// Stop a rebase and put the branch back where it was.
    ///
    /// # Errors
    /// As [`merge::abort`].
    pub fn abort_rebase(&self) -> Result<()> {
        merge::abort(&self.root, &self.git_dir()?)
    }

    /// Whether this repository is in the middle of a rebase.
    ///
    /// # Errors
    /// As [`Git::layout`].
    pub fn is_rebasing(&self) -> Result<bool> {
        Ok(merge::rebasing(&self.git_dir()?))
    }

    /// The branch a rebase in progress will put back when it finishes.
    ///
    /// # Errors
    /// As [`Git::layout`].
    pub fn rebasing_branch(&self) -> Result<Option<String>> {
        Ok(merge::rebasing_branch(&self.git_dir()?))
    }

    /// The commit two revisions last had in common.
    ///
    /// # Errors
    /// As [`merge::merge_base`].
    pub fn merge_base(&self, left: &str, right: &str) -> Result<Oid> {
        merge::merge_base(&self.root, left, right)
    }

    /// Whether every commit of `earlier` is in `later`.
    ///
    /// # Errors
    /// As [`merge::is_ancestor`].
    pub fn is_ancestor(&self, earlier: &str, later: &str) -> Result<bool> {
        merge::is_ancestor(&self.root, earlier, later)
    }

    /// How many commits a range holds.
    ///
    /// # Errors
    /// As [`merge::count`].
    pub fn count(&self, range: &str) -> Result<u32> {
        merge::count(&self.root, range)
    }

    /// Move a local branch to a commit, and only when that is a fast-forward.
    ///
    /// # Errors
    /// As [`merge::fast_forward`].
    pub fn fast_forward(&self, branch: &str, to: &Oid) -> Result<bool> {
        merge::fast_forward(&self.root, branch, to)
    }

    /// Fetch one branch of a repository on this machine onto a ref of Nodal's own.
    ///
    /// # Errors
    /// As [`merge::fetch_branch`].
    pub fn fetch_branch(&self, from: &Path, branch: &str, into: &str) -> Result<Oid> {
        merge::fetch_branch(&self.root, from, branch, into)
    }

    /// What a symbolic ref points at, `None` when there is no such ref.
    ///
    /// # Errors
    /// [`Error::GitEncoding`] when the answer is not UTF-8.
    pub fn symbolic_ref(&self, name: &str) -> Result<Option<String>> {
        refs::symbolic(&self.root, name)
    }
}

/// Clone a remote into `destination`, which must not exist.
///
/// # Errors
/// [`Error::Io`] when the parent directory could not be made, [`Error::InvalidValue`]
/// when `destination` is not UTF-8, [`Error::Git`] when the clone failed.
pub fn clone(url: &str, destination: &Path) -> Result<Git> {
    let parent = destination.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
    cmd::run_ok(parent, &["clone", "--", url, text_of(destination)?])?;
    Git::open(destination)
}

fn text_of(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| Error::InvalidValue {
        kind: "path",
        value: path.to_string_lossy().into_owned(),
    })
}
