//! Consolidated submodules for `crates/nodal-core/src/git`.

/// What a repository's own refs say about its local branches.
pub mod branches {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::super::cmd;
    use crate::error::{Error, Result};

    const FORMAT: &str =
        "%(refname:short)%00%(committerdate:unix)%00%(upstream:short)%00%(upstream:track)";

    const GONE: &str = "gone";

    /// One local branch, as the repository's refs state it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Local {
        /// The short name, without `refs/heads/`.
        pub name: String,
        /// When the commit at its tip was made, in whole seconds since the epoch.
        pub committed: i64,
        /// The remote-tracking branch it is set to follow, `None` when it follows none.
        pub upstream: Option<String>,
        /// Whether the upstream it names is not there any more.
        pub upstream_gone: bool,
    }

    pub(crate) fn locals(repo: &Path) -> Result<Vec<Local>> {
        let format = format!("--format={FORMAT}");
        let output =
            cmd::run_ok(repo, &["for-each-ref", "--sort=refname", &format, "refs/heads/"])?;
        output.lines()?.iter().map(|line| one(&output.args, line)).collect()
    }

    fn one(args: &[String], line: &str) -> Result<Local> {
        let fields: Vec<&str> = line.split('\0').collect();
        let [name, committed, upstream, track] = fields.as_slice() else {
            return Err(Error::GitParse { args: args.to_vec(), record: line.to_owned() });
        };
        Ok(Local {
            name: (*name).to_owned(),
            committed: committed.parse().unwrap_or_default(),
            upstream: (!upstream.is_empty()).then(|| (*upstream).to_owned()),
            upstream_gone: track.contains(GONE),
        })
    }

    pub(crate) fn merged_into(repo: &Path, base: &str) -> Result<BTreeSet<String>> {
        let output = cmd::run(
            repo,
            &["for-each-ref", "--format=%(refname:short)", "--merged", base, "refs/heads/"],
        )?;
        if !output.ok() {
            return Ok(BTreeSet::new());
        }
        Ok(output.lines()?.iter().map(|name| (*name).to_owned()).collect())
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::one;

        fn args() -> Vec<String> {
            vec![String::from("for-each-ref")]
        }

        #[test]
        fn a_branch_states_its_name_its_age_and_its_upstream() {
            let branch =
                one(&args(), "importer/retry\u{0}1756900000\u{0}origin/importer/retry\u{0}")
                    .unwrap();
            assert_eq!(branch.name, "importer/retry");
            assert_eq!(branch.committed, 1_756_900_000);
            assert_eq!(branch.upstream.as_deref(), Some("origin/importer/retry"));
            assert!(!branch.upstream_gone);
        }

        #[test]
        fn a_branch_that_follows_nothing_names_no_upstream() {
            let branch = one(&args(), "local-only\u{0}1756900000\u{0}\u{0}").unwrap();
            assert_eq!(branch.upstream, None);
            assert!(!branch.upstream_gone);
        }

        #[test]
        fn a_branch_whose_upstream_was_deleted_says_so() {
            let branch = one(&args(), "old\u{0}1756900000\u{0}origin/old\u{0}[gone]").unwrap();
            assert_eq!(branch.upstream.as_deref(), Some("origin/old"));
            assert!(branch.upstream_gone);
        }

        #[test]
        fn a_record_with_the_wrong_shape_is_a_parse_error() {
            assert!(one(&args(), "only-a-name").is_err());
        }
    }
}

/// The one place in `nodal-core` that spawns `git`.
pub mod cmd {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use crate::error::{Error, Result};

    const ENV: &[(&str, &str)] =
        &[("GIT_TERMINAL_PROMPT", "0"), ("GIT_OPTIONAL_LOCKS", "0"), ("GIT_NO_LAZY_FETCH", "1")];

    /// What one `git` invocation produced.
    #[derive(Debug, Clone)]
    pub struct Output {
        /// The arguments the invocation was given, without the leading `git`.
        pub args: Vec<String>,
        /// Raw standard output; Git emits paths as bytes, so decoding is the caller's step.
        pub stdout: Vec<u8>,
        /// Standard error, lossily decoded, trailing whitespace removed.
        pub stderr: String,
        /// Exit code, or `None` when a signal ended the process.
        pub code: Option<i32>,
    }

    impl Output {
        /// Whether the invocation exited zero.
        #[must_use]
        pub fn ok(&self) -> bool {
            self.code == Some(0)
        }

        /// Standard output decoded as UTF-8, with the trailing newline removed.
        ///
        /// # Errors
        /// [`Error::GitEncoding`] when the output is not valid UTF-8.
        pub fn text(&self) -> Result<&str> {
            let text = std::str::from_utf8(&self.stdout)
                .map_err(|_| Error::GitEncoding { args: self.args.clone() })?;
            Ok(text.strip_suffix('\n').unwrap_or(text))
        }

        /// Standard output split on NUL, empty records dropped.
        ///
        /// # Errors
        /// [`Error::GitEncoding`] when the output is not valid UTF-8.
        pub fn records(&self) -> Result<Vec<&str>> {
            Ok(self.text()?.split('\0').filter(|record| !record.is_empty()).collect())
        }

        /// Standard output split into non-empty lines.
        ///
        /// # Errors
        /// [`Error::GitEncoding`] when the output is not valid UTF-8.
        pub fn lines(&self) -> Result<Vec<&str>> {
            Ok(self.text()?.lines().filter(|line| !line.is_empty()).collect())
        }
    }

    /// Run `git` in `repo` and return its output whatever the exit code.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when the `git` binary could not be started.
    pub fn run(repo: &Path, args: &[&str]) -> Result<Output> {
        run_with(repo, args, &[])
    }

    /// The same, with extra variables set for this invocation only.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when the `git` binary could not be started.
    pub fn run_with(repo: &Path, args: &[&str], extra: &[(&str, &OsStr)]) -> Result<Output> {
        let mut command = Command::new("git");
        command.arg("-C").arg(repo).arg("--no-pager").args(args);
        for (key, value) in ENV {
            command.env(key, value);
        }
        for (key, value) in extra {
            command.env(key, value);
        }
        let output = command.output().map_err(|source| Error::GitSpawn { source })?;
        Ok(Output {
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).trim_end().to_owned(),
            code: output.status.code(),
        })
    }

    /// Run `git` in `repo` and fail on a non-zero exit.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started, [`Error::Git`] when it exited
    /// non-zero.
    pub fn run_ok(repo: &Path, args: &[&str]) -> Result<Output> {
        run_ok_with(repo, args, &[])
    }

    /// [`run_ok`], with extra variables set for this invocation only.
    ///
    /// # Errors
    /// [`Error::GitSpawn`] when `git` could not be started, [`Error::Git`] when it exited
    /// non-zero.
    pub fn run_ok_with(repo: &Path, args: &[&str], extra: &[(&str, &OsStr)]) -> Result<Output> {
        let output = run_with(repo, args, extra)?;
        if output.ok() {
            return Ok(output);
        }
        Err(Error::Git {
            repo: PathBuf::from(repo),
            args: output.args,
            code: output.code,
            stderr: output.stderr,
        })
    }
}

/// What the last fetch in a repository saw, read from the record Git writes for it.
///
/// ```text
/// 874c61bb…\t\tbranch 'main' of /srv/git/app
/// 9491bc5f…\tnot-for-merge\tbranch 'topic' of /srv/git/app
/// ```
pub mod fetched {
    use std::path::Path;

    use super::super::oid::Oid;
    use super::super::{layout, remote};
    use crate::model::Timestamp;

    const FETCH_HEAD: &str = "FETCH_HEAD";

    const BRANCH: &str = "branch ";

    const OF: &str = "' of ";

    /// One ref the last fetch saw: the branch, and the commit the remote had it at.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Seen {
        /// The branch name, without the remote, as the remote spells it.
        pub branch: String,
        /// The commit the fetch saw it at.
        pub oid: Oid,
    }

    /// What the last fetch in one repository saw of one remote, and when it saw it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Observation {
        /// Every branch of that remote the fetch saw. A branch not in this was not seen.
        pub seen: Vec<Seen>,
        /// When the fetch was made, from the file Git wrote.
        pub at: Timestamp,
    }

    impl Observation {
        /// Where this observation found one branch, and `None` for a branch it did not see.
        #[must_use]
        pub fn branch(&self, name: &str) -> Option<&Oid> {
            self.seen.iter().find(|seen| seen.branch == name).map(|seen| &seen.oid)
        }
    }

    /// The last fetch this repository made of the remote at `url`, and `None` when there is
    /// no record of one.
    #[must_use]
    pub fn last(repo: &Path, url: &str) -> Option<Observation> {
        let path = layout::common_dir(repo)?.join(FETCH_HEAD);
        let at = written(&path)?;
        let text = std::fs::read_to_string(&path).ok()?;
        let wanted = remote::identity(url)?;
        let seen = text.lines().filter_map(|line| one(line, &wanted)).collect();
        Some(Observation { seen, at })
    }

    fn one(line: &str, wanted: &str) -> Option<Seen> {
        let mut fields = line.split('\t');
        let oid = Oid::parse(fields.next()?).ok()?;
        let _merge = fields.next()?;
        let what = fields.next()?;
        let named = what.strip_prefix(BRANCH)?.strip_prefix('\'')?;
        let (branch, url) = named.split_once(OF)?;
        (remote::identity(url).as_deref() == Some(wanted))
            .then(|| Seen { branch: branch.to_owned(), oid })
    }

    fn written(path: &Path) -> Option<Timestamp> {
        let modified = std::fs::metadata(path).ok()?.modified().ok()?;
        let seconds = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        Timestamp::from_unix_seconds(i64::try_from(seconds).ok()?).ok()
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::one;

        #[test]
        fn both_shapes_of_a_branch_line_are_read() {
            let merged =
                "874c61bb7f159c37afe25250e67b036ef4f7cd67\t\tbranch 'main' of /srv/git/app";
            let other = "9491bc5f30392aded4182a8601d22a0574abadb2\tnot-for-merge\tbranch 'topic' of \
                         /srv/git/app.git";
            assert_eq!(one(merged, "/srv/git/app").unwrap().branch, "main");
            assert_eq!(one(other, "/srv/git/app").unwrap().branch, "topic");
        }

        #[test]
        fn a_line_of_another_remote_is_not_read() {
            let line =
                "874c61bb7f159c37afe25250e67b036ef4f7cd67\t\tbranch 'main' of /srv/git/other";
            assert_eq!(one(line, "/srv/git/app"), None);
        }

        #[test]
        fn only_a_branch_answers() {
            for kind in ["tag 'v1' of /srv/git/app", "HEAD of /srv/git/app"] {
                let line = format!("874c61bb7f159c37afe25250e67b036ef4f7cd67\t\t{kind}");
                assert_eq!(one(&line, "/srv/git/app"), None, "{kind}");
            }
        }

        #[test]
        fn a_line_that_is_not_a_record_says_nothing() {
            assert_eq!(one("", "/srv/git/app"), None);
            assert_eq!(one("not-an-id\t\tbranch 'main' of /srv/git/app", "/srv/git/app"), None);
        }
    }
}

/// What a branch did: the commits it added, and the files those commits changed.
pub mod history {
    use std::path::{Path, PathBuf};

    use super::super::cmd::{self, Output};
    use super::super::oid::Oid;
    use super::super::status::Change;
    use crate::error::{Error, Result};

    pub(crate) fn head_committed(repo: &Path) -> Result<Option<i64>> {
        let output = cmd::run(repo, &["log", "-1", "--format=%ct"])?;
        if !output.ok() {
            return Ok(None);
        }
        let text = output.text()?;
        if text.is_empty() {
            return Ok(None);
        }
        text.parse()
            .map(Some)
            .map_err(|_| Error::GitParse { args: output.args.clone(), record: text.to_owned() })
    }

    /// One commit of a range, as a ledger names it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Commit {
        /// The commit itself.
        pub oid: Oid,
        /// Its subject line, which is what a person reads to know what it was.
        pub subject: String,
    }

    impl Commit {
        /// The short form of the identifier, as Git prints it.
        #[must_use]
        pub fn short(&self) -> &str {
            let text = self.oid.as_str();
            text.get(..SHORT).unwrap_or(text)
        }
    }

    const SHORT: usize = 7;

    /// One file a range of commits changed.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct FileChange {
        /// What happened to it.
        pub change: Change,
        /// Its path, relative to the repository root. For a rename or a copy, where it
        /// ended up.
        pub path: PathBuf,
        /// Where it came from, for a rename or a copy.
        pub origin: Option<PathBuf>,
    }

    impl FileChange {
        /// The single letter Git uses for this change, which is what a ledger line carries.
        #[must_use]
        pub const fn letter(&self) -> char {
            match self.change {
                Change::Added => 'A',
                Change::Modified | Change::Unmodified => 'M',
                Change::Deleted => 'D',
                Change::Renamed => 'R',
                Change::Copied => 'C',
                Change::TypeChanged => 'T',
                Change::Other(code) => code,
            }
        }
    }

    /// Read `git log -z --format=%H %s` output.
    ///
    /// # Errors
    /// [`Error::GitEncoding`] when the output is not UTF-8, [`Error::GitParse`] when a
    /// record is not an identifier followed by a subject.
    pub fn commits(output: &Output) -> Result<Vec<Commit>> {
        let mut commits = Vec::new();
        for record in output.records()? {
            let (id, subject) = record.trim_start().split_once(' ').unwrap_or((record.trim(), ""));
            let oid = Oid::parse(id).map_err(|_| Error::GitParse {
                args: output.args.clone(),
                record: record.to_owned(),
            })?;
            commits.push(Commit { oid, subject: subject.trim().to_owned() });
        }
        Ok(commits)
    }

    /// Read `git diff --name-status -z` output.
    ///
    /// # Errors
    /// [`Error::GitEncoding`] when the output is not UTF-8, [`Error::GitParse`] when a
    /// status has no path after it.
    pub fn changes(output: &Output) -> Result<Vec<FileChange>> {
        let records = output.records()?;
        let mut reader = records.into_iter();
        let mut changes = Vec::new();
        while let Some(status) = reader.next() {
            let change = Change::parse(first_character(status));
            let missing =
                || Error::GitParse { args: output.args.clone(), record: status.to_owned() };
            let first = reader.next().ok_or_else(missing)?;
            let (origin, path) = match change {
                Change::Renamed | Change::Copied => {
                    (Some(PathBuf::from(first)), PathBuf::from(reader.next().ok_or_else(missing)?))
                }
                _ => (None, PathBuf::from(first)),
            };
            changes.push(FileChange { change, path, origin });
        }
        Ok(changes)
    }

    fn first_character(record: &str) -> char {
        record.chars().next().unwrap_or('?')
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use super::{Change, changes, commits};
        use crate::git::cmd::Output;

        fn output(text: &str) -> Output {
            Output {
                args: vec![String::from("log")],
                stdout: text.as_bytes().to_vec(),
                stderr: String::new(),
                code: Some(0),
            }
        }

        #[test]
        fn a_subject_with_spaces_in_it_stays_one_subject() {
            let text = format!("{0} fix the two-digit year parser\0{0} second\0", "a".repeat(40));
            let read = commits(&output(&text)).unwrap();
            assert_eq!(read.len(), 2);
            assert_eq!(read[0].subject, "fix the two-digit year parser");
            assert_eq!(read[0].short(), "aaaaaaa");
        }

        #[test]
        fn a_commit_with_an_empty_subject_is_still_a_commit() {
            let read = commits(&output(&format!("{}\0", "b".repeat(40)))).unwrap();
            assert_eq!(read.len(), 1);
            assert_eq!(read[0].subject, "");
        }

        #[test]
        fn a_path_with_a_space_in_it_is_one_path() {
            let read = changes(&output("M\0src/two words.ts\0")).unwrap();
            assert_eq!(read.len(), 1);
            assert_eq!(read[0].path, Path::new("src/two words.ts"));
            assert_eq!(read[0].change, Change::Modified);
        }

        #[test]
        fn a_rename_reads_both_of_its_paths() {
            let read = changes(&output("R100\0old.ts\0new.ts\0A\0added.ts\0")).unwrap();
            assert_eq!(read.len(), 2, "{read:?}");
            assert_eq!(read[0].origin.as_deref(), Some(Path::new("old.ts")));
            assert_eq!(read[0].path, Path::new("new.ts"));
            assert_eq!(read[0].letter(), 'R');
            assert_eq!(read[1].path, Path::new("added.ts"));
            assert_eq!(read[1].letter(), 'A');
        }

        #[test]
        fn a_status_with_no_path_after_it_is_a_parse_failure() {
            assert!(changes(&output("M\0")).is_err());
        }
    }
}

/// The web host a remote names, and the page it serves for opening a change.
pub mod host {
    use std::fmt::Write as _;

    const PAGES: [(&str, &str); 3] = [
        ("github.com", "{base}/compare/{branch}?expand=1"),
        ("gitlab.com", "{base}/-/compare/{branch}"),
        ("bitbucket.org", "{base}/branch/{branch}"),
    ];

    const UNRESERVED: &[u8] = b"-._~/";

    /// Where a remote points, as a browser would reach it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Web {
        /// The host the remote names, for example `github.com`.
        pub host: String,
        /// The repository's web address, with no credentials and no `.git`.
        pub base: String,
    }

    /// The web address a remote URL names, `None` for a path or a host with no name.
    #[must_use]
    pub fn web(remote: &str) -> Option<Web> {
        let location = parse(remote)?;
        let path = location.path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if location.host.is_empty() || path.is_empty() {
            return None;
        }
        Some(Web { host: location.host.clone(), base: format!("https://{}/{path}", location.host) })
    }

    /// The page a person opens the change on, `None` when the host is not one this build
    /// knows a compare page for.
    #[must_use]
    pub fn compare(remote: &str, branch: &str) -> Option<String> {
        let web = web(remote)?;
        let (_, template) = PAGES.iter().find(|(host, _)| *host == web.host)?;
        Some(template.replace("{base}", &web.base).replace("{branch}", &encoded(branch)))
    }

    struct Location {
        /// The host, without credentials or port.
        host: String,
        /// Everything after the host.
        path: String,
    }

    fn parse(remote: &str) -> Option<Location> {
        match remote.split_once("://") {
            Some((scheme, rest)) => authority(scheme, rest),
            None => scp(remote),
        }
    }

    fn authority(scheme: &str, rest: &str) -> Option<Location> {
        if scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        Some(Location { host: hostname(authority)?, path: path.to_owned() })
    }

    fn scp(remote: &str) -> Option<Location> {
        let (authority, path) = remote.split_once(':')?;
        if authority.contains('/') || authority.len() < 2 {
            return None;
        }
        Some(Location { host: hostname(authority)?, path: path.to_owned() })
    }

    fn hostname(authority: &str) -> Option<String> {
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let host = host.split_once(':').map_or(host, |(host, _)| host);
        if host.is_empty() { None } else { Some(host.to_ascii_lowercase()) }
    }

    fn encoded(branch: &str) -> String {
        let mut out = String::with_capacity(branch.len());
        for byte in branch.bytes() {
            if byte.is_ascii_alphanumeric() || UNRESERVED.contains(&byte) {
                out.push(char::from(byte));
            } else {
                let _ = write!(out, "%{byte:02X}");
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::expect_used, reason = "tests fail by panicking")]

        use super::{compare, encoded, web};

        #[test]
        fn both_forms_of_a_github_remote_name_one_repository() {
            let expected = "https://github.com/team/project";
            for remote in [
                "https://github.com/team/project.git",
                "git@github.com:team/project.git",
                "ssh://git@github.com/team/project",
                "https://github.com/team/project/",
            ] {
                assert_eq!(
                    web(remote).map(|found| found.base),
                    Some(expected.to_owned()),
                    "{remote}"
                );
            }
        }

        #[test]
        fn a_token_in_a_remote_url_never_reaches_the_page_that_is_printed() {
            let remote = "https://someone:a-token-nobody-should-see@github.com/team/project.git";
            let page = compare(remote, "nodal/fix").expect("github is a host with a compare page");
            assert!(!page.contains("a-token-nobody-should-see"), "{page}");
            assert_eq!(page, "https://github.com/team/project/compare/nodal/fix?expand=1");
        }

        #[test]
        fn each_host_serves_its_own_page_and_an_unknown_one_serves_none() {
            assert_eq!(
                compare("git@gitlab.com:team/app.git", "topic"),
                Some(String::from("https://gitlab.com/team/app/-/compare/topic"))
            );
            assert_eq!(
                compare("git@bitbucket.org:team/app.git", "topic"),
                Some(String::from("https://bitbucket.org/team/app/branch/topic"))
            );
            assert_eq!(compare("git@git.example.invalid:team/app.git", "topic"), None);
        }

        #[test]
        fn a_remote_that_is_a_path_on_this_machine_has_no_web_address() {
            for remote in
                ["/srv/git/app.git", "../mirror", "file:///srv/git/app.git", "C:/repos/app"]
            {
                assert_eq!(web(remote), None, "{remote}");
            }
        }

        #[test]
        fn what_a_branch_may_hold_and_a_url_may_not_is_encoded() {
            assert_eq!(encoded("nodal/fix-worker-import"), "nodal/fix-worker-import");
            assert_eq!(encoded("fix#42"), "fix%2342");
        }
    }
}

/// What an ignore rule covers, as `git ls-files` lists it.
pub mod ignored {
    use std::path::{Path, PathBuf};

    use super::super::cmd;
    use crate::error::Result;

    /// One path an ignore rule covers.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Entry {
        /// Where it is, relative to the checkout.
        pub relative: PathBuf,
        /// Whether it is a directory. A symbolic link is not one: the metadata is read
        /// without following links, so a link to a directory elsewhere reads as a file and
        /// nothing removes what it points at.
        pub directory: bool,
    }

    pub(crate) fn entries(repo: &Path) -> Result<Vec<Entry>> {
        let output = cmd::run_ok(
            repo,
            &["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"],
        )?;
        let mut entries = Vec::new();
        for record in output.records()? {
            let relative = PathBuf::from(record.trim_end_matches('/'));
            if relative.as_os_str().is_empty() {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(repo.join(&relative)) else {
                continue;
            };
            entries.push(Entry { relative, directory: metadata.is_dir() });
        }
        Ok(entries)
    }

    pub(crate) fn directories(repo: &Path) -> Result<Vec<PathBuf>> {
        Ok(entries(repo)?
            .into_iter()
            .filter(|entry| entry.directory)
            .map(|entry| entry.relative)
            .collect())
    }
}

/// Where a branch stands against the branch it merges into.
pub mod integration {
    use std::path::Path;

    use serde::{Deserialize, Serialize};

    use super::super::cmd;
    use super::super::oid::Oid;
    use crate::error::{Error, Result};

    const CONFLICT_CODE: i32 = 1;

    /// How far a branch has moved from the branch it merges into, in commits.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Divergence {
        /// Commits the branch has that the base does not.
        pub ahead: u32,
        /// Commits the base has that the branch does not.
        pub behind: u32,
    }

    impl Divergence {
        /// Whether the base has moved under the branch.
        #[must_use]
        pub const fn is_behind(&self) -> bool {
            self.behind > 0
        }
    }

    /// Why a branch counts as integrated.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Reason {
        /// The branch tip is in the base's history already: an ordinary merge, or a branch
        /// that never left the base.
        Ancestor,
        /// The base carries the branch's changes without carrying its commits: a squash
        /// merge, or a rebase. Merging the branch again would change no file.
        Absorbed,
    }

    impl Reason {
        /// The word this reason carries in output.
        #[must_use]
        pub const fn label(self) -> &'static str {
            match self {
                Self::Ancestor => "ancestor",
                Self::Absorbed => "absorbed",
            }
        }
    }

    /// What merging a branch into its base would do.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", tag = "state", content = "reason")]
    pub enum Integration {
        /// Not computed for this answer, or Git could not answer it.
        #[default]
        Unknown,
        /// The base carries every change of the branch. The work is done.
        Integrated(Reason),
        /// The branch carries changes the base does not, and the merge is clean.
        Open,
        /// The merge would leave conflicts.
        Conflict,
    }

    impl Integration {
        /// Whether the base carries every change of the branch.
        #[must_use]
        pub const fn is_integrated(&self) -> bool {
            matches!(self, Self::Integrated(_))
        }

        /// Whether merging the branch into its base would leave conflicts.
        #[must_use]
        pub const fn would_conflict(&self) -> bool {
            matches!(self, Self::Conflict)
        }

        /// The words this verdict carries in output.
        #[must_use]
        pub fn label(&self) -> String {
            match self {
                Self::Unknown => String::from("unknown"),
                Self::Integrated(reason) => format!("done ({})", reason.label()),
                Self::Open => String::from("open"),
                Self::Conflict => String::from("conflict"),
            }
        }
    }

    /// Where the checked-out branch stands against one base.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Standing {
        /// The revision the branch was measured against, as it was named.
        pub base: String,
        /// How far the branch has moved from it.
        pub divergence: Divergence,
        /// What merging the branch into it would do.
        pub integration: Integration,
    }

    pub(crate) fn standing(repo: &Path, base: &str) -> Result<Standing> {
        let divergence = counts(repo, base)?;
        let integration = if divergence.ahead == 0 {
            Integration::Integrated(Reason::Ancestor)
        } else {
            verdict(repo, base)?
        };
        Ok(Standing { base: base.to_owned(), divergence, integration })
    }

    fn counts(repo: &Path, base: &str) -> Result<Divergence> {
        let range = format!("{base}...HEAD");
        let output = cmd::run_ok(
            repo,
            &["rev-list", "--left-right", "--count", "--end-of-options", &range],
        )?;
        let text = output.text()?;
        let malformed = || Error::GitParse { args: output.args.clone(), record: text.to_owned() };
        let (left, right) = text.split_once('\t').ok_or_else(malformed)?;
        Ok(Divergence {
            behind: left.trim().parse().map_err(|_| malformed())?,
            ahead: right.trim().parse().map_err(|_| malformed())?,
        })
    }

    fn verdict(repo: &Path, base: &str) -> Result<Integration> {
        let merged = cmd::run(
            repo,
            &["merge-tree", "--write-tree", "--no-messages", "--end-of-options", base, "HEAD"],
        )?;
        if merged.code == Some(CONFLICT_CODE) {
            return Ok(Integration::Conflict);
        }
        if !merged.ok() {
            tracing::debug!(code = ?merged.code, stderr = %merged.stderr, "git merge-tree did not run");
            return Ok(Integration::Unknown);
        }
        let produced = Oid::parse(first_line(merged.text()?))?;
        if produced == tree_of(repo, base)? {
            return Ok(Integration::Integrated(Reason::Absorbed));
        }
        Ok(Integration::Open)
    }

    fn tree_of(repo: &Path, revision: &str) -> Result<Oid> {
        let peeled = format!("{revision}^{{tree}}");
        let output =
            cmd::run_ok(repo, &["rev-parse", "--verify", "--end-of-options", peeled.as_str()])?;
        Oid::parse(output.text()?)
    }

    fn first_line(text: &str) -> &str {
        text.lines().next().unwrap_or(text)
    }

    #[cfg(test)]
    mod tests {
        use super::{Integration, Reason};

        #[test]
        fn a_verdict_says_whether_the_work_is_done_and_whether_it_would_conflict() {
            let done = Integration::Integrated(Reason::Absorbed);
            assert!(done.is_integrated());
            assert!(!done.would_conflict());
            assert_eq!(done.label(), "done (absorbed)");
            assert!(Integration::Conflict.would_conflict());
            assert!(!Integration::Unknown.is_integrated());
            assert_eq!(Integration::Open.label(), "open");
        }
    }
}

/// Where a repository keeps its own files, read without starting a process.
pub mod layout {
    use std::path::{Path, PathBuf};

    const COMMON: &str = "commondir";

    const GITDIR: &str = "gitdir:";

    /// Where a repository keeps the files of the checkout at `path`.
    #[must_use]
    pub fn dir(path: &Path) -> Option<PathBuf> {
        let dot = path.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let pointed = text.strip_prefix(GITDIR)?.trim();
            return Some(path.join(pointed));
        }
        path.join("HEAD").is_file().then(|| path.to_path_buf())
    }

    /// The directory a checkout shares with every worktree of its repository.
    #[must_use]
    pub fn common_dir(path: &Path) -> Option<PathBuf> {
        let git_dir = dir(path)?;
        let Ok(named) = std::fs::read_to_string(git_dir.join(COMMON)) else {
            return Some(git_dir);
        };
        let pointed = Path::new(named.trim());
        if pointed.as_os_str().is_empty() {
            return Some(git_dir);
        }
        Some(if pointed.is_absolute() { pointed.to_path_buf() } else { git_dir.join(pointed) })
    }
}

/// Object ids, validated once at the boundary where `git` output is parsed.
pub mod oid {
    use std::fmt;
    use std::str::FromStr;

    use serde::{Deserialize, Serialize};

    use crate::error::{Error, Result};

    const LENGTHS: [usize; 2] = [40, 64];

    /// Two sets of object ids as one sorted set with no repeats.
    #[must_use]
    pub fn union(left: &[Oid], right: &[Oid]) -> Vec<Oid> {
        let mut all: Vec<Oid> = left.iter().chain(right).cloned().collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// A full Git object id, lower-case hexadecimal.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(try_from = "String", into = "String")]
    pub struct Oid(String);

    impl Oid {
        /// Parse a full object id.
        ///
        /// # Errors
        /// [`Error::GitOid`] when the text is not 40 or 64 lower-case hex digits.
        pub fn parse(text: &str) -> Result<Self> {
            let shaped = LENGTHS.contains(&text.len())
                && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
            if shaped {
                Ok(Self(text.to_owned()))
            } else {
                Err(Error::GitOid { text: text.to_owned() })
            }
        }

        /// The id as it came from `git`.
        #[must_use]
        pub fn as_str(&self) -> &str {
            &self.0
        }
    }

    impl fmt::Display for Oid {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(&self.0)
        }
    }

    impl FromStr for Oid {
        type Err = Error;

        fn from_str(text: &str) -> Result<Self> {
            Self::parse(text)
        }
    }

    impl TryFrom<String> for Oid {
        type Error = Error;

        fn try_from(text: String) -> Result<Self> {
            Self::parse(&text)
        }
    }

    impl From<Oid> for String {
        fn from(oid: Oid) -> Self {
            oid.0
        }
    }

    impl AsRef<str> for Oid {
        fn as_ref(&self) -> &str {
            &self.0
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::Oid;

        const SHA1: &str = "1e2f3a4b5c6d7e8f90112233445566778899aabb";

        #[test]
        fn accepts_sha1_and_sha256() {
            assert_eq!(Oid::parse(SHA1).unwrap().as_str(), SHA1);
            assert!(Oid::parse(&"a".repeat(64)).is_ok());
        }

        #[test]
        fn rejects_short_upper_case_and_non_hex() {
            assert!(Oid::parse("1e2f3a4b").is_err());
            assert!(Oid::parse(&SHA1.to_uppercase()).is_err());
            assert!(Oid::parse(&"z".repeat(40)).is_err());
        }
    }
}

/// How much of a revision no named commit already holds, and what a repository holds.
pub mod outside {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::super::cmd;
    use super::super::oid::Oid;
    use crate::error::{Error, Result};

    pub(crate) fn held(repo: &Path, wanted: &[Oid]) -> Result<Vec<Oid>> {
        Ok(reaching(repo, wanted, None)?.reached)
    }

    /// What this repository has of `wanted`, and which of those a ref of it reaches.
    #[derive(Debug)]
    pub struct Reaches {
        /// Which of `wanted` the object store has at all.
        pub stored: Vec<Oid>,
        /// Which of those a ref this repository keeps reaches.
        pub reached: Vec<Oid>,
    }

    fn reaching(repo: &Path, wanted: &[Oid], exclude: Option<&str>) -> Result<Reaches> {
        let stored = stores(repo, wanted)?;
        if stored.is_empty() {
            return Ok(Reaches { reached: Vec::new(), stored });
        }
        let away: BTreeSet<Oid> = read(repo, &not_reached(&stored, exclude))?.into_iter().collect();
        let reached = stored.iter().filter(|oid| !away.contains(oid)).cloned().collect();
        Ok(Reaches { stored, reached })
    }

    pub(crate) fn stores(repo: &Path, wanted: &[Oid]) -> Result<Vec<Oid>> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        read(repo, &stores_args(wanted))
    }

    pub(crate) fn owned(repo: &Path, wanted: &[Oid]) -> Result<Reaches> {
        reaching(repo, wanted, Some(NOT_TRACKING))
    }

    const NOT_TRACKING: &str = "--exclude=refs/remotes/*";

    pub(crate) fn missing_objects(repo: &Path, commits: &[Oid], boundary: &[Oid]) -> Result<usize> {
        if commits.is_empty() {
            return Ok(0);
        }
        let output = cmd::run_ok(repo, &missing_args(commits, boundary))?;
        Ok(output.lines()?.iter().filter(|line| line.starts_with(MISSING)).count())
    }

    const MISSING: char = '?';

    pub(crate) fn partial(repo: &Path) -> Result<bool> {
        Ok(cmd::run(repo, &["config", "--get-regexp", "--", PARTIAL])?.ok())
    }

    const PARTIAL: &str = "^(remote\\..*\\.promisor|extensions\\.partialclone)$";

    pub(crate) fn boundary_of(repo: &Path, commits: &[Oid]) -> Result<Vec<Oid>> {
        if commits.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["rev-list", "--ignore-missing", "--parents", "--no-walk"];
        args.extend(commits.iter().map(Oid::as_str));
        let output = cmd::run_ok(repo, &args)?;
        let inside: BTreeSet<&Oid> = commits.iter().collect();
        let mut found: Vec<Oid> = Vec::new();
        for line in output.lines()? {
            for field in line.split_whitespace().skip(1) {
                let parent = Oid::parse(field)?;
                if !inside.contains(&parent) {
                    found.push(parent);
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    pub(crate) fn among(repo: &Path, revs: &[Oid], held: &[Oid]) -> Result<Vec<Oid>> {
        if revs.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["rev-list", "--ignore-missing"];
        args.extend(revs.iter().map(Oid::as_str));
        if !held.is_empty() {
            args.push("--not");
            args.extend(held.iter().map(Oid::as_str));
        }
        read(repo, &args)
    }

    pub(crate) fn count(repo: &Path, rev: &str, held: &[Oid]) -> Result<usize> {
        let mut list = args(rev, held);
        list.insert(1, "--count");
        let output = cmd::run_ok(repo, &list)?;
        let text = output.text()?;
        text.trim()
            .parse()
            .map_err(|_| Error::GitParse { args: output.args.clone(), record: text.to_owned() })
    }

    fn read(repo: &Path, args: &[&str]) -> Result<Vec<Oid>> {
        let output = cmd::run_ok(repo, args)?;
        output.lines()?.iter().map(|line| Oid::parse(line)).collect()
    }

    fn args<'a>(rev: &'a str, held: &'a [Oid]) -> Vec<&'a str> {
        let mut args = vec!["rev-list", "--ignore-missing", rev];
        if !held.is_empty() {
            args.push("--not");
            args.extend(held.iter().map(Oid::as_str));
        }
        args
    }

    fn stores_args(wanted: &[Oid]) -> Vec<&str> {
        let mut args = vec!["rev-list", "--ignore-missing", "--no-walk"];
        args.extend(wanted.iter().map(Oid::as_str));
        args
    }

    fn missing_args<'a>(commits: &'a [Oid], boundary: &'a [Oid]) -> Vec<&'a str> {
        let mut args = vec!["rev-list", "--ignore-missing", "--objects", "--missing=print"];
        args.extend(commits.iter().map(Oid::as_str));
        if !boundary.is_empty() {
            args.push("--not");
            args.extend(boundary.iter().map(Oid::as_str));
        }
        args
    }

    fn not_reached<'a>(stored: &'a [Oid], exclude: Option<&'a str>) -> Vec<&'a str> {
        let mut args = vec!["rev-list", "--ignore-missing", "--no-walk"];
        args.extend(stored.iter().map(Oid::as_str));
        args.push("--not");
        args.extend(exclude);
        args.push("--all");
        args
    }

    #[cfg(test)]
    #[allow(clippy::expect_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{NOT_TRACKING, args, missing_args, not_reached, stores_args};
        use crate::git::oid::Oid;

        const ONE: &str = "1e2f3a4b5c6d7e8f90112233445566778899aabb";

        fn one() -> Oid {
            Oid::parse(ONE).expect("a well formed id")
        }

        #[test]
        fn nothing_held_asks_for_the_whole_revision() {
            assert_eq!(args("HEAD", &[]), ["rev-list", "--ignore-missing", "HEAD"]);
        }

        #[test]
        fn held_commits_follow_a_single_not() {
            let held = [one()];
            assert_eq!(args("HEAD", &held), ["rev-list", "--ignore-missing", "HEAD", "--not", ONE]);
        }

        #[test]
        fn a_store_reading_walks_nothing_and_drops_what_is_missing() {
            let wanted = [one()];
            assert_eq!(stores_args(&wanted), ["rev-list", "--ignore-missing", "--no-walk", ONE]);
        }

        #[test]
        fn a_durable_copy_excludes_the_stores_reading_of_a_remote() {
            let stored = [one()];
            let asked = [
                "rev-list",
                "--ignore-missing",
                "--no-walk",
                ONE,
                "--not",
                "--exclude=refs/remotes/*",
                "--all",
            ];
            assert_eq!(not_reached(&stored, Some(NOT_TRACKING)), asked);
        }

        #[test]
        fn an_object_walk_stops_at_the_boundary_it_is_given() {
            let commits = [one()];
            let bounded = missing_args(&commits, &commits);
            assert_eq!(
                bounded[..4],
                ["rev-list", "--ignore-missing", "--objects", "--missing=print"]
            );
            assert_eq!(bounded[4..], [ONE, "--not", ONE]);
            assert_eq!(missing_args(&commits, &[]).len(), 5, "no boundary asks for no exclusion");
        }

        #[test]
        fn reachability_excludes_every_ref_of_the_repository() {
            let stored = [one()];
            let asked = ["rev-list", "--ignore-missing", "--no-walk", ONE, "--not", "--all"];
            assert_eq!(not_reached(&stored, None), asked);
        }
    }
}

/// Refuse repositories with Git operations in progress.
pub mod preflight {
    use std::path::{Path, PathBuf};

    /// A Git operation that is under way.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum State {
        /// A merge stopped for conflict resolution.
        Merge,
        /// A rebase is in progress.
        Rebase,
        /// A cherry-pick stopped for conflict resolution.
        CherryPick,
        /// A revert stopped for conflict resolution.
        Revert,
        /// A bisect session is open.
        Bisect,
        /// `git am` is applying a patch series.
        ApplyPatch,
        /// Another process holds the index lock.
        IndexLock,
    }

    impl State {
        /// The marker whose presence under the Git directory means this state.
        #[must_use]
        pub fn marker(self) -> &'static str {
            MARKERS.iter().find(|(state, _)| *state == self).map_or("", |(_, marker)| *marker)
        }
    }

    const MARKERS: &[(State, &str)] = &[
        (State::Merge, "MERGE_HEAD"),
        (State::Rebase, "rebase-merge"),
        (State::Rebase, "rebase-apply/rebasing"),
        (State::ApplyPatch, "rebase-apply/applying"),
        (State::CherryPick, "CHERRY_PICK_HEAD"),
        (State::Revert, "REVERT_HEAD"),
        (State::Bisect, "BISECT_LOG"),
        (State::IndexLock, "index.lock"),
    ];

    /// What a preflight found.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Report {
        /// The Git directory that was inspected.
        pub git_dir: PathBuf,
        /// Every state whose marker is present, in table order and without repeats.
        pub states: Vec<State>,
    }

    impl Report {
        /// Whether the repository is safe to clone, scrub or adopt.
        #[must_use]
        pub fn is_clear(&self) -> bool {
            self.states.is_empty()
        }
    }

    #[must_use]
    pub(crate) fn inspect(git_dir: &Path) -> Report {
        let mut states = Vec::new();
        for (state, marker) in MARKERS {
            if git_dir.join(marker).exists() && !states.contains(state) {
                states.push(*state);
            }
        }
        Report { git_dir: PathBuf::from(git_dir), states }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{MARKERS, State};

        #[test]
        fn every_state_has_a_marker_and_no_marker_repeats() {
            for (state, marker) in MARKERS {
                assert_ne!(*marker, "");
                assert_ne!(state.marker(), "");
            }
            assert_eq!(State::Merge.marker(), "MERGE_HEAD");
            let mut paths: Vec<&str> = MARKERS.iter().map(|(_, marker)| *marker).collect();
            paths.sort_unstable();
            let count = paths.len();
            paths.dedup();
            assert_eq!(paths.len(), count);
        }
    }
}

/// The one thing Nodal does that leaves this machine.
pub mod push {
    use std::path::Path;

    use super::super::cmd;
    use crate::error::Result;

    pub(crate) fn push(repo: &Path, remote: &str, refspecs: &[String]) -> Result<()> {
        let mut args = vec!["push", "--porcelain", "--set-upstream", "--", remote];
        args.extend(refspecs.iter().map(String::as_str));
        cmd::run_ok(repo, &args)?;
        Ok(())
    }

    pub(crate) fn list(repo: &Path, remote: &str, prefix: &str) -> Result<Vec<String>> {
        let pattern = format!("{prefix}*");
        let output = cmd::run_ok(repo, &["ls-remote", "--refs", "--", remote, &pattern])?;
        Ok(output
            .lines()?
            .iter()
            .filter_map(|line| line.split_once('\t').map(|(_, name)| name.trim().to_owned()))
            .filter(|name| name.starts_with(prefix))
            .collect())
    }

    pub(crate) fn delete(repo: &Path, remote: &str, names: &[String]) -> Result<Vec<String>> {
        let ours = owned(names);
        if ours.is_empty() {
            return Ok(ours);
        }
        let mut args = vec!["push", "--porcelain", "--delete", "--", remote];
        args.extend(ours.iter().map(String::as_str));
        cmd::run_ok(repo, &args)?;
        Ok(ours)
    }

    fn owned(names: &[String]) -> Vec<String> {
        names
            .iter()
            .filter(|name| name.starts_with(super::super::refs::NAMESPACE))
            .cloned()
            .collect()
    }

    /// The refspec that sends a local ref to the same name on the remote.
    #[must_use]
    pub fn same_name(reference: &str) -> String {
        format!("{reference}:{reference}")
    }

    /// The same, for a ref Nodal owns and may move backwards.
    #[must_use]
    pub fn forced(reference: &str) -> String {
        format!("+{reference}:{reference}")
    }

    #[cfg(test)]
    mod tests {
        use super::{forced, owned, same_name};

        #[test]
        fn a_deletion_drops_every_name_that_is_not_nodals_own() {
            let asked = [
                String::from("refs/nodal/01J/wip"),
                String::from("refs/heads/main"),
                String::from("refs/heads/nodal/topic"),
                String::from("refs/tags/v1"),
            ];
            assert_eq!(owned(&asked), [String::from("refs/nodal/01J/wip")]);
        }

        #[test]
        fn a_refspec_keeps_the_name_the_ref_already_has() {
            assert_eq!(same_name("refs/heads/topic"), "refs/heads/topic:refs/heads/topic");
            assert_eq!(forced("refs/nodal/01J/wip"), "+refs/nodal/01J/wip:refs/nodal/01J/wip");
        }
    }
}

/// Reading and writing refs, including the ref a unit's WIP snapshot lives on.
pub mod refs {
    use std::path::Path;

    use super::super::oid::Oid;
    use super::super::{cmd, layout};
    use crate::error::{Error, Result};

    const LOGS: &str = "logs";

    /// Where Nodal keeps its own refs inside a unit's repository.
    pub const NAMESPACE: &str = "refs/nodal/";

    /// Where a repository keeps its own branches.
    pub const HEADS: &str = "refs/heads/";

    /// Where a repository keeps its reading of a remote.
    pub const TRACKING: &str = "refs/remotes/";

    /// The ref under `refs/remotes/<remote>/` that names a default branch rather than one.
    pub const DEFAULT: &str = "HEAD";

    /// The remote every question about "the" remote is about.
    pub const REMOTE: &str = "origin";

    /// Where a home keeps the copy it took of the person's own checkout's branches.
    pub const CHECKOUT: &str = "refs/nodal/checkout/";

    /// Where a home keeps the copy it took of what the person's checkout knows of `origin`.
    pub const ORIGIN: &str = "refs/nodal/origin/";

    /// The refspec that brings a checkout's reading of `origin` in, under [`ORIGIN`].
    pub const MIRROR_ORIGIN: &str = "+refs/remotes/origin/*:refs/nodal/origin/*";

    /// The refspec that brings a checkout's own branches in, under [`CHECKOUT`].
    pub const MIRROR_HEADS: &str = "+refs/heads/*:refs/nodal/checkout/*";

    /// A ref and what it points at.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Ref {
        /// Full ref name, for example `refs/nodal/01J.../wip`.
        pub name: String,
        /// The object the ref points at.
        pub oid: Oid,
    }

    /// The ref a unit's work-in-progress snapshot is written to.
    #[must_use]
    pub fn wip(unit_id: &str) -> String {
        format!("{NAMESPACE}{unit_id}/wip")
    }

    /// Where a unit's pre-operation snapshots live, under its own namespace.
    pub const PRE: &str = "pre/";

    /// The ref one operation's pre-operation snapshot is written to.
    #[must_use]
    pub fn pre(unit_id: &str, operation: &str) -> String {
        format!("{NAMESPACE}{unit_id}/{PRE}{operation}")
    }

    /// The run a pre-operation record is named after, `None` for any other ref.
    #[must_use]
    pub fn operation_in<'a>(reference: &'a str, unit_id: &str) -> Option<&'a str> {
        reference.strip_prefix(&format!("{NAMESPACE}{unit_id}/{PRE}"))
    }

    /// The ref that holds a unit's branch as it was before a merge squashed it.
    #[must_use]
    pub fn premerge(unit_id: &str) -> String {
        format!("{NAMESPACE}{unit_id}/premerge")
    }

    /// The ref a merge fetches the branch it merges into onto.
    #[must_use]
    pub fn target(unit_id: &str) -> String {
        format!("{NAMESPACE}{unit_id}/target")
    }

    /// When a ref last moved in this checkout, `None` when nothing on disk says.
    #[must_use]
    pub fn last_moved(checkout: &Path, reference: &str) -> Option<crate::model::Timestamp> {
        let common = layout::common_dir(checkout)?;
        candidates(reference)
            .into_iter()
            .find_map(|name| logged(&common, &name).or_else(|| written(&common.join(&name))))
    }

    fn candidates(reference: &str) -> Vec<String> {
        if reference.starts_with("refs/") {
            return vec![reference.to_owned()];
        }
        ["refs/heads/", "refs/remotes/", "refs/tags/"]
            .iter()
            .map(|prefix| format!("{prefix}{reference}"))
            .collect()
    }

    fn logged(common: &Path, name: &str) -> Option<crate::model::Timestamp> {
        let text = std::fs::read_to_string(common.join(LOGS).join(name)).ok()?;
        let last = text.lines().rev().find(|line| !line.trim().is_empty())?;
        moment(last)
    }

    fn moment(line: &str) -> Option<crate::model::Timestamp> {
        let head = line.split('\t').next().unwrap_or(line);
        let mut fields = head.split_whitespace().rev();
        let _zone = fields.next()?;
        let seconds: i64 = fields.next()?.parse().ok()?;
        crate::model::Timestamp::from_unix_seconds(seconds).ok()
    }

    fn written(path: &Path) -> Option<crate::model::Timestamp> {
        let modified = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
        let seconds = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        crate::model::Timestamp::from_unix_seconds(i64::try_from(seconds).ok()?).ok()
    }

    pub(crate) fn read(repo: &Path, name: &str) -> Result<Option<Oid>> {
        let output = cmd::run(repo, &["show-ref", "--verify", "--", name])?;
        if !output.ok() {
            return Ok(None);
        }
        let text = output.text()?;
        let (oid, _) = text.split_once(' ').ok_or_else(|| Error::GitParse {
            args: output.args.clone(),
            record: text.to_owned(),
        })?;
        Ok(Some(Oid::parse(oid)?))
    }

    pub(crate) fn write(repo: &Path, name: &str, oid: &Oid, reason: &str) -> Result<()> {
        cmd::run_ok(repo, &["update-ref", "-m", reason, name, oid.as_str()])?;
        Ok(())
    }

    pub(crate) fn symbolic(repo: &Path, name: &str) -> Result<Option<String>> {
        let output = cmd::run(repo, &["symbolic-ref", "--quiet", "--", name])?;
        if !output.ok() {
            return Ok(None);
        }
        Ok(Some(output.text()?.to_owned()))
    }

    pub(crate) fn delete(repo: &Path, name: &str) -> Result<()> {
        cmd::run_ok(repo, &["update-ref", "-d", name])?;
        Ok(())
    }

    pub(crate) fn list(repo: &Path, prefix: &str) -> Result<Vec<Ref>> {
        for_each_ref(repo, Some(prefix))
    }

    pub(crate) fn all(repo: &Path) -> Result<Vec<Ref>> {
        for_each_ref(repo, None)
    }

    pub(crate) fn reaching(repo: &Path, commits: &[Oid], limit: usize) -> Vec<String> {
        if commits.is_empty() || limit == 0 {
            return Vec::new();
        }
        let contains: Vec<String> =
            commits.iter().map(|oid| format!("--contains={}", oid.as_str())).collect();
        let mut args = vec!["for-each-ref", "--sort=refname", "--format=%(refname)"];
        args.extend(contains.iter().map(String::as_str));
        let Ok(output) = cmd::run_ok(repo, &args) else { return Vec::new() };
        let Ok(lines) = output.lines() else { return Vec::new() };
        lines.iter().take(limit).map(|line| (*line).to_owned()).collect()
    }

    fn for_each_ref(repo: &Path, prefix: Option<&str>) -> Result<Vec<Ref>> {
        let mut args = vec!["for-each-ref", "--sort=refname", "--format=%(objectname) %(refname)"];
        args.extend(prefix);
        let output = cmd::run_ok(repo, &args)?;
        output
            .lines()?
            .iter()
            .map(|line| {
                let (oid, name) = line.split_once(' ').ok_or_else(|| Error::GitParse {
                    args: output.args.clone(),
                    record: (*line).to_owned(),
                })?;
                Ok(Ref { name: name.to_owned(), oid: Oid::parse(oid)? })
            })
            .collect()
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;

        use super::{last_moved, moment, operation_in, pre, wip};

        const LINE: &str =
            "dc3f89c fab8002 A Person With Spaces <a@b.invalid> 1787208926 -0700\tupdate by push";

        fn repository(at: &Path, name: &str, log: &str) {
            let logs = at.join(".git/logs").join(name);
            std::fs::create_dir_all(logs.parent().unwrap()).unwrap();
            std::fs::write(logs, log).unwrap();
        }

        #[test]
        fn wip_refs_live_in_the_nodal_namespace() {
            assert_eq!(wip("01JABC"), "refs/nodal/01JABC/wip");
        }

        #[test]
        fn a_record_names_the_run_that_wrote_it_and_nothing_else_does() {
            assert_eq!(operation_in(&pre("01JABC", "01JRUN"), "01JABC"), Some("01JRUN"));
            assert_eq!(operation_in(&wip("01JABC"), "01JABC"), None);
            assert_eq!(operation_in(&pre("01JABC", "01JRUN"), "01JOTHER"), None);
            assert_eq!(operation_in("refs/heads/main", "01JABC"), None);
        }

        #[test]
        fn the_instant_is_taken_from_the_end_of_a_reflog_line() {
            assert_eq!(moment(LINE).unwrap().unix_seconds(), 1_787_208_926);
        }

        #[test]
        fn a_line_that_is_not_a_reflog_line_dates_nothing() {
            assert_eq!(moment(""), None);
            assert_eq!(moment("dc3f89c fab8002 someone <a@b.invalid> not-a-time -0700"), None);
        }

        #[test]
        fn a_ref_is_dated_by_the_last_line_of_its_log() {
            let at = tempfile::tempdir().unwrap();
            let old = LINE.replace("1787208926", "1700000000");
            repository(at.path(), "refs/remotes/origin/main", &format!("{old}\n{LINE}\n"));
            let moved = last_moved(at.path(), "origin/main").unwrap();
            assert_eq!(moved.unix_seconds(), 1_787_208_926);
        }

        #[test]
        fn a_short_name_finds_the_ref_it_names() {
            let at = tempfile::tempdir().unwrap();
            repository(at.path(), "refs/heads/main", &format!("{LINE}\n"));
            assert!(last_moved(at.path(), "main").is_some());
            assert_eq!(last_moved(at.path(), "origin/main"), None);
        }

        #[test]
        fn a_ref_with_nothing_on_disk_to_date_it_dates_nothing() {
            let at = tempfile::tempdir().unwrap();
            assert_eq!(last_moved(at.path(), "origin/main"), None);
            std::fs::create_dir_all(at.path().join(".git")).unwrap();
            assert_eq!(last_moved(at.path(), "origin/main"), None);
        }

        #[test]
        fn a_repository_with_no_logs_is_dated_by_the_ref_file() {
            let at = tempfile::tempdir().unwrap();
            let ref_path = at.path().join(".git/refs/remotes/origin/main");
            std::fs::create_dir_all(ref_path.parent().unwrap()).unwrap();
            std::fs::write(&ref_path, "fab8002737b38fcb08da4da731a80a0a3c370b43\n").unwrap();
            assert!(last_moved(at.path(), "origin/main").is_some());
        }

        #[test]
        fn a_linked_worktree_is_dated_by_the_refs_it_shares() {
            let at = tempfile::tempdir().unwrap();
            let checkout = at.path().join("checkout");
            repository(&checkout, "refs/remotes/origin/main", &format!("{LINE}\n"));
            let linked = checkout.join(".git/worktrees/w1");
            std::fs::create_dir_all(&linked).unwrap();
            std::fs::write(linked.join("commondir"), "../..\n").unwrap();
            let worktree = at.path().join("w1");
            std::fs::create_dir_all(&worktree).unwrap();
            std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", linked.display()))
                .unwrap();
            assert_eq!(last_moved(&worktree, "origin/main"), last_moved(&checkout, "origin/main"));
            assert!(last_moved(&worktree, "origin/main").is_some());
        }
    }
}

/// Which remotes a repository names, and which repository a checkout is a clone of.
pub mod remote {
    use std::path::Path;

    use super::super::cmd;
    use crate::error::Result;

    pub(crate) fn names(repo: &Path) -> Result<Vec<String>> {
        Ok(cmd::run_ok(repo, &["remote"])?.lines()?.iter().map(|name| (*name).to_owned()).collect())
    }

    pub(crate) fn url(repo: &Path, name: &str) -> Result<Option<String>> {
        let output = cmd::run(repo, &["remote", "get-url", "--", name])?;
        if !output.ok() {
            return Ok(None);
        }
        Ok(Some(output.text()?.to_owned()))
    }

    const PORT: char = ':';

    /// What repository a remote URL names, in the spelling every clone of it shares.
    #[must_use]
    pub fn identity(url: &str) -> Option<String> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (host, path) = split(trimmed);
        let path = tidy(path);
        if host.is_empty() {
            return (!path.is_empty()).then(|| format!("/{path}"));
        }
        Some(if path.is_empty() { host } else { format!("{host}/{path}") })
    }

    fn split(url: &str) -> (String, &str) {
        if let Some(rest) = url.split_once("://").map(|(_, rest)| rest) {
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            return (host_of(authority), path);
        }
        if let Some((authority, path)) = scp_like(url) {
            return (host_of(authority), path);
        }
        (String::new(), url)
    }

    fn scp_like(url: &str) -> Option<(&str, &str)> {
        let colon = url.find(PORT)?;
        let slash = url.find('/');
        if slash.is_some_and(|slash| slash < colon) {
            return None;
        }
        Some((&url[..colon], &url[colon + 1..]))
    }

    fn host_of(authority: &str) -> String {
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        host.to_lowercase()
    }

    fn tidy(path: &str) -> String {
        let path = path.trim_matches('/');
        path.strip_suffix(".git").unwrap_or(path).trim_end_matches('/').to_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::identity;

        #[test]
        fn ssh_and_https_spellings_of_one_repository_reduce_to_one() {
            let over_ssh = identity("git@github.com:josh2c/nodal.git");
            let over_https = identity("https://github.com/josh2c/nodal");
            assert_eq!(over_ssh.as_deref(), Some("github.com/josh2c/nodal"));
            assert_eq!(over_ssh, over_https);
        }

        #[test]
        fn the_user_before_the_host_is_not_part_of_the_identity() {
            assert_eq!(identity("ssh://git@example.com/a/b"), identity("ssh://jo@example.com/a/b"));
            assert_eq!(identity("git@example.com:a/b"), identity("jo@example.com:a/b"));
        }

        #[test]
        fn a_port_is_kept() {
            assert_eq!(
                identity("ssh://git@example.com:2222/a/b").as_deref(),
                Some("example.com:2222/a/b")
            );
            assert_ne!(identity("ssh://example.com:2222/a/b"), identity("ssh://example.com/a/b"));
        }

        #[test]
        fn the_host_folds_and_the_path_does_not() {
            assert_eq!(
                identity("https://GitHub.COM/josh2c/nodal").as_deref(),
                Some("github.com/josh2c/nodal")
            );
            assert_ne!(
                identity("https://github.com/Josh2c/Nodal"),
                identity("https://github.com/josh2c/nodal")
            );
        }

        #[test]
        fn a_local_directory_is_its_own_identity() {
            assert_eq!(identity("/srv/git/nodal.git").as_deref(), Some("/srv/git/nodal"));
            assert_eq!(identity("file:///srv/git/nodal.git").as_deref(), Some("/srv/git/nodal"));
        }

        #[test]
        fn a_path_with_a_colon_in_it_is_still_a_path() {
            assert_eq!(identity("/srv/git/odd:name.git").as_deref(), Some("/srv/git/odd:name"));
        }

        #[test]
        fn an_empty_remote_has_no_identity() {
            assert_eq!(identity(""), None);
            assert_eq!(identity("   "), None);
        }
    }
}

/// `git ls-tree` records: the one view of a commit's tree the rest of Nodal reads, and
/// the tree object each of a list of commits names.
pub mod tree {
    use std::path::{Path, PathBuf};

    use super::super::{cmd, oid::Oid};
    use crate::error::{Error, Result};

    pub(crate) fn of(repo: &Path, commits: &[Oid]) -> Result<Vec<Oid>> {
        if commits.is_empty() {
            return Ok(Vec::new());
        }
        let asked: Vec<String> =
            commits.iter().map(|oid| format!("{}^{{tree}}", oid.as_str())).collect();
        let mut args = vec!["rev-parse"];
        args.extend(asked.iter().map(String::as_str));
        let output = cmd::run_ok(repo, &args)?;
        let lines = output.lines()?;
        if lines.len() != commits.len() {
            return Err(Error::GitParse { args: output.args.clone(), record: lines.join(" ") });
        }
        lines.iter().map(|line| Oid::parse(line)).collect()
    }

    /// What a tree entry points at.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        /// A file.
        Blob,
        /// A subdirectory.
        Tree,
        /// A submodule (gitlink).
        Commit,
        /// An annotated tag object.
        Tag,
    }

    impl Kind {
        fn parse(word: &str) -> Option<Self> {
            match word {
                "blob" => Some(Self::Blob),
                "tree" => Some(Self::Tree),
                "commit" => Some(Self::Commit),
                "tag" => Some(Self::Tag),
                _ => None,
            }
        }
    }

    /// One entry of a tree at a commit.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Entry {
        /// The six-digit octal mode, as printed.
        pub mode: String,
        /// What the entry points at.
        pub kind: Kind,
        /// The object id of the entry, which is what fingerprints are built from.
        pub oid: Oid,
        /// Path relative to the repository root.
        pub path: PathBuf,
    }

    pub(crate) fn parse(args: &[String], records: &[&str]) -> Result<Vec<Entry>> {
        records.iter().map(|record| parse_entry(args, record)).collect()
    }

    fn parse_entry(args: &[String], record: &str) -> Result<Entry> {
        let malformed = || Error::GitParse { args: args.to_vec(), record: record.to_owned() };
        let (head, path) = record.split_once('\t').ok_or_else(malformed)?;
        let mut words = head.split(' ');
        let (Some(mode), Some(kind), Some(oid), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return Err(malformed());
        };
        Ok(Entry {
            mode: mode.to_owned(),
            kind: Kind::parse(kind).ok_or_else(malformed)?,
            oid: Oid::parse(oid)?,
            path: PathBuf::from(path),
        })
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;

        use super::{Kind, parse};

        const OID: &str = "1e2f3a4b5c6d7e8f90112233445566778899aabb";

        #[test]
        fn parses_a_blob_and_a_gitlink() {
            let blob = format!("100644 blob {OID}\tpkg/a b.json");
            let link = format!("160000 commit {OID}\tvendor/dep");
            let entries = parse(&[], &[blob.as_str(), link.as_str()]).unwrap();
            assert_eq!(entries[0].kind, Kind::Blob);
            assert_eq!(entries[0].mode, "100644");
            assert_eq!(entries[0].path, Path::new("pkg/a b.json"));
            assert_eq!(entries[1].kind, Kind::Commit);
        }

        #[test]
        fn rejects_records_without_a_tab_or_with_an_unknown_type() {
            assert!(parse(&[], &[&format!("100644 blob {OID} nope")]).is_err());
            assert!(parse(&[], &[&format!("100644 thing {OID}\tp")]).is_err());
        }
    }
}
