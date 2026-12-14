//! Consolidated submodules for `crates/nodal-core/src/doctor`.

/// Whose a thing is, when its name is the only evidence there is.
pub mod attribution {
    use std::path::Path;

    use crate::doctor::{Scope, Section};

    /// The project names doctor can know, and the section each of them stands for.
    #[derive(Debug, Clone, Default)]
    pub struct Names {
        /// One candidate per name: the name split into tokens, and whose name it is.
        candidates: Vec<(Vec<String>, Section)>,
    }

    impl Names {
        /// The names of every project doctor knows about, from what it has already read.
        #[must_use]
        pub fn of(scope: &Scope) -> Self {
            let mut names = Self::default();
            if let Some(root) = &scope.root {
                names.add(directory_of(root), Section::Here);
            }
            for known in &scope.projects {
                let section = if scope.root.as_ref() == Some(&known.root) {
                    Section::Here
                } else {
                    Section::Elsewhere
                };
                names.add(Some(known.project.name.to_string()), section);
                names.add(directory_of(&known.root), section);
            }
            names
        }

        /// Which section a resource's name is evidence for, `None` when it is evidence for
        /// nothing.
        #[must_use]
        pub fn section(&self, resource: &str) -> Option<Section> {
            let tokens = tokens(resource);
            let mut best: Option<(usize, Section)> = None;
            for (name, section) in &self.candidates {
                if !runs_through(&tokens, name) {
                    continue;
                }
                best = Some(match best {
                    Some((length, held)) if length > name.len() => (length, held),
                    Some((length, Section::Here)) if length == name.len() => {
                        (length, Section::Here)
                    }
                    _ => (name.len(), *section),
                });
            }
            best.map(|(_, section)| section)
        }

        fn add(&mut self, name: Option<String>, section: Section) {
            let Some(name) = name else { return };
            let tokens = tokens(&name);
            if tokens.is_empty() {
                return;
            }
            self.candidates.push((tokens, section));
        }
    }

    fn directory_of(root: &Path) -> Option<String> {
        root.file_name().and_then(std::ffi::OsStr::to_str).map(ToOwned::to_owned)
    }

    fn tokens(text: &str) -> Vec<String> {
        text.split(|character: char| !character.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .map(str::to_lowercase)
            .collect()
    }

    fn runs_through(tokens: &[String], name: &[String]) -> bool {
        if name.is_empty() || name.len() > tokens.len() {
            return false;
        }
        tokens.windows(name.len()).any(|window| window == name)
    }

    #[cfg(test)]
    #[allow(clippy::expect_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::PathBuf;

        use super::{Names, Section, runs_through, tokens};
        use crate::doctor::{Known, Scope};
        use crate::model::{Digest, Project, ProjectId, ProjectName};

        fn project(name: &str, root: &str) -> Known {
            Known {
                project: Project {
                    id: ProjectId::from_ulid(ulid::Ulid::new()),
                    root: PathBuf::from(root),
                    name: ProjectName::parse(name).expect("a name"),
                    recipe_hash: Digest::parse("0".repeat(64)).expect("a digest"),
                    created_at: crate::model::Timestamp::now(),
                    remote_url: None,
                },
                root: PathBuf::from(root),
            }
        }

        fn scope() -> Scope {
            Scope {
                root: Some(PathBuf::from("/home/dev/code/acme")),
                projects: vec![
                    project("acme", "/home/dev/code/acme"),
                    project("storefront", "/home/dev/code/storefront"),
                ],
                ..Scope::default()
            }
        }

        #[test]
        fn a_name_that_holds_another_projects_name_is_that_projects() {
            let names = Names::of(&scope());
            for resource in ["storefront_db", "supabase_db_storefront", "/storefront-web-1"] {
                assert_eq!(
                    names.section(resource),
                    Some(Section::Elsewhere),
                    "{resource} names another project"
                );
            }
        }

        #[test]
        fn a_name_that_holds_this_projects_name_is_this_projects() {
            let names = Names::of(&scope());
            assert_eq!(names.section("acme_db"), Some(Section::Here));
            assert_eq!(names.section("supabase_db_acme"), Some(Section::Here));
        }

        #[test]
        fn a_name_that_matches_nothing_is_evidence_for_nothing() {
            let names = Names::of(&scope());
            for resource in ["redis", "postgres-16", "storefrontweb_db", "app_db"] {
                assert_eq!(
                    names.section(resource),
                    None,
                    "{resource} names no project doctor knows"
                );
            }
        }

        #[test]
        fn the_longest_name_wins() {
            let mut scope = scope();
            scope.projects.push(project("acme-web", "/home/dev/code/acme-web"));
            let names = Names::of(&scope);
            assert_eq!(names.section("supabase_db_acme-web"), Some(Section::Elsewhere));
            assert_eq!(names.section("acme_db"), Some(Section::Here), "this project is still here");
        }

        #[test]
        fn a_tie_goes_to_this_project() {
            let mut scope = scope();
            scope.projects.push(project("db", "/home/dev/code/db"));
            let names = Names::of(&scope);
            assert_eq!(names.section("acme_db"), Some(Section::Here));
        }

        #[test]
        fn a_machine_with_no_registry_still_knows_the_name_of_the_checkout_it_is_in() {
            let scope =
                Scope { root: Some(PathBuf::from("/home/dev/code/acme")), ..Scope::default() };
            let names = Names::of(&scope);
            assert_eq!(names.section("acme_db"), Some(Section::Here));
            assert_eq!(names.section("other_db"), None, "it knows no other project to name");
        }

        #[test]
        fn a_name_is_split_at_every_character_that_is_not_a_letter_or_a_digit() {
            assert_eq!(tokens("supabase_db_acme-web.1"), ["supabase", "db", "acme", "web", "1"]);
            assert_eq!(tokens("///"), [] as [String; 0]);
        }

        #[test]
        fn half_a_token_is_not_a_name() {
            let acme = [String::from("acme")];
            assert!(runs_through(&tokens("supabase_db_acme"), &acme));
            assert!(!runs_through(&tokens("supabase_db_acmeweb"), &acme));
            assert!(!runs_through(&tokens("db"), &acme));
        }
    }
}

/// Local branches with no worktree: the work a path-anchored report cannot see.
pub mod branches {
    use std::collections::BTreeSet;
    use std::path::Path;

    use crate::doctor::unique;
    use crate::git::Git;
    use crate::model::Timestamp;
    use crate::output::view::doctor::{BranchRow, Branches, Standing};
    use crate::{Result, git};

    const ORIGIN_HEAD: &str = "refs/remotes/origin/HEAD";

    const FALLBACK: [&str; 2] = ["main", "master"];

    /// Audit the local branches of the repository at `root`.
    ///
    /// # Errors
    /// [`crate::Error::Git`] when `git for-each-ref` failed, [`crate::Error::GitParse`] on
    /// a record that could not be read.
    pub fn find(root: &Path, seen: &unique::Read, now: Timestamp) -> Result<Branches> {
        let Ok(git) = Git::open(root) else {
            return Ok(Branches::default());
        };
        let held = checked_out(&git)?;
        let base = base_of(&git)?;
        let merged = match &base {
            Some(base) => git.merged_into(base)?,
            None => BTreeSet::new(),
        };
        let locals = git.local_branches()?;
        let mut rows = Vec::new();
        for local in locals {
            if held.contains(&local.name) {
                continue;
            }
            rows.push(row(&git, &local, &merged, seen, now)?);
        }
        loudest_first(&mut rows);
        Ok(Branches { base, rows, expand: false, checked: seen.checked })
    }

    fn row(
        git: &Git,
        local: &git::branches::Local,
        merged: &BTreeSet<String>,
        seen: &unique::Read,
        now: Timestamp,
    ) -> Result<BranchRow> {
        let unpushed = git.count_outside(&format!("refs/heads/{}", local.name), &seen.tips)?;
        let standing = match (unpushed > 0, seen.checked) {
            (true, true) => Standing::OnlyHere,
            (true, false) => Standing::Unpushed,
            (false, _) if merged.contains(&local.name) => Standing::Merged,
            (false, true) => Standing::OnRemote,
            (false, false) => Standing::SeenOnRemote,
        };
        Ok(BranchRow {
            name: local.name.clone(),
            standing,
            unpushed,
            upstream: local.upstream.clone(),
            committed: Timestamp::from_unix_seconds(local.committed).unwrap_or(now),
            upstream_gone: local.upstream_gone,
        })
    }

    fn checked_out(git: &Git) -> Result<BTreeSet<String>> {
        Ok(git.worktrees()?.into_iter().filter_map(|registered| registered.branch).collect())
    }

    /// The branch this checkout treats as its default, `None` when it has none.
    ///
    /// # Errors
    /// [`crate::Error::Git`] when a ref of this repository could not be read.
    pub fn base_of(git: &Git) -> Result<Option<String>> {
        if let Some(short) =
            git.symbolic_ref(ORIGIN_HEAD)?.and_then(|reference| short_name(&reference))
        {
            return Ok(Some(short));
        }
        for name in FALLBACK {
            if git.branch_exists(name)? {
                return Ok(Some(name.to_owned()));
            }
        }
        Ok(None)
    }

    fn short_name(reference: &str) -> Option<String> {
        reference.strip_prefix("refs/remotes/").map(ToOwned::to_owned)
    }

    fn loudest_first(rows: &mut [BranchRow]) {
        rows.sort_by(|left, right| {
            right
                .unpushed
                .cmp(&left.unpushed)
                .then_with(|| left.committed.unix_seconds().cmp(&right.committed.unix_seconds()))
                .then_with(|| left.name.cmp(&right.name))
        });
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{BranchRow, Standing, loudest_first};
        use crate::model::Timestamp;

        fn row(name: &str, unpushed: usize, committed: i64) -> BranchRow {
            BranchRow {
                name: String::from(name),
                standing: if unpushed > 0 { Standing::Unpushed } else { Standing::SeenOnRemote },
                unpushed,
                upstream: None,
                committed: Timestamp::from_unix_seconds(committed).unwrap(),
                upstream_gone: false,
            }
        }

        #[test]
        fn the_branch_holding_the_most_commits_nobody_else_has_is_first() {
            let mut rows = vec![
                row("quiet", 0, 1_756_000_000),
                row("small", 3, 1_756_000_000),
                row("importer", 33, 1_756_000_000),
            ];
            loudest_first(&mut rows);
            let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
            assert_eq!(names, ["importer", "small", "quiet"]);
        }

        #[test]
        fn branches_holding_the_same_count_are_ordered_oldest_first_then_by_name() {
            let mut rows = vec![
                row("new", 2, 1_756_900_000),
                row("old", 2, 1_750_000_000),
                row("also-old", 2, 1_750_000_000),
            ];
            loudest_first(&mut rows);
            let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
            assert_eq!(names, ["also-old", "old", "new"]);
        }
    }
}

/// Build caches nothing has written to for a long time.
pub mod caches {
    use std::path::Path;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::doctor::size;
    use crate::model::Timestamp;
    use crate::output::human;
    use crate::output::view::doctor::{Finding, Kind};

    /// How long a build cache goes unwritten before doctor calls it stale.
    pub const STALE_AFTER: Duration = Duration::from_secs(14 * 24 * 60 * 60);

    const DEPTH: usize = 6;

    const NEVER: &[&str] = &[".git", "node_modules"];

    /// One kind of build cache: the directory a tool writes, and which tool writes it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Cache {
        /// The directory's name, matched exactly.
        pub name: &'static str,
        /// What writes it, in the words a report uses.
        pub tool: &'static str,
    }

    /// Every build cache doctor knows by name.
    pub const CACHES: &[Cache] = &[
        Cache { name: "target", tool: "a Cargo build" },
        Cache { name: ".next", tool: "a Next.js build" },
        Cache { name: ".nuxt", tool: "a Nuxt build" },
        Cache { name: ".svelte-kit", tool: "a SvelteKit build" },
        Cache { name: ".turbo", tool: "a Turborepo task cache" },
        Cache { name: ".parcel-cache", tool: "a Parcel task cache" },
        Cache { name: ".vite", tool: "a Vite task cache" },
        Cache { name: "__pycache__", tool: "compiled Python modules" },
    ];

    /// Every stale build cache under `root`, measured and dated from `now`.
    #[must_use]
    pub fn find(root: &Path, now: Timestamp) -> Vec<Finding> {
        let mut findings = Vec::new();
        let mut queue = vec![(root.to_path_buf(), 0_usize)];
        while let Some((directory, depth)) = queue.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
                    continue;
                };
                if NEVER.contains(&name) {
                    continue;
                }
                match CACHES.iter().find(|cache| cache.name == name) {
                    Some(cache) => findings.extend(stale(root, &path, cache, now)),
                    None if depth + 1 < DEPTH => queue.push((path, depth + 1)),
                    None => {}
                }
            }
        }
        findings.sort_by(|left, right| left.what.cmp(&right.what));
        findings
    }

    fn stale(root: &Path, path: &Path, cache: &Cache, now: Timestamp) -> Option<Finding> {
        let measured = size::measure(path);
        let written = seconds_of(measured.newest?)?;
        let age = now.unix_seconds().checked_sub(written)?;
        if age < i64::try_from(STALE_AFTER.as_secs()).unwrap_or(i64::MAX) {
            return None;
        }
        let name = path.strip_prefix(root).unwrap_or(path);
        let finding = Finding::new(Kind::StaleCache, name.display().to_string())
            .sized(measured.bytes, measured.complete)
            .says(cache.tool.to_owned());
        Some(match Timestamp::from_unix_seconds(written) {
            Ok(then) => finding.says(format!("written {}", human::since(now, then))),
            Err(_) => finding,
        })
    }

    fn seconds_of(time: SystemTime) -> Option<i64> {
        i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;
        use std::time::{Duration, SystemTime};

        use super::{STALE_AFTER, find};
        use crate::model::Timestamp;
        use crate::output::view::doctor::Kind;

        fn checkout(age: Duration) -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            write(root.path(), "apps/web/.next/build.json", age);
            write(root.path(), ".turbo/log", Duration::ZERO);
            write(root.path(), "src/main.rs", age);
            root
        }

        fn write(root: &Path, relative: &str, age: Duration) {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            let when = SystemTime::now() - age;
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(when).unwrap();
        }

        fn now() -> Timestamp {
            Timestamp::now()
        }

        #[test]
        fn a_cache_nothing_has_written_to_for_a_fortnight_is_stale() {
            let root = checkout(STALE_AFTER + Duration::from_secs(60 * 60 * 24));
            let found = find(root.path(), now());
            let names: Vec<&str> = found.iter().map(|finding| finding.what.as_str()).collect();
            assert_eq!(names, ["apps/web/.next"], "only the one nothing has written to");
            assert_eq!(found[0].kind, Kind::StaleCache);
            assert_eq!(found[0].bytes, Some(1));
            assert!(
                found[0].state.iter().any(|word| word.contains("Next.js")),
                "{:?}",
                found[0].state
            );
        }

        #[test]
        fn a_cache_written_to_this_week_is_not_reported() {
            let root = checkout(Duration::from_secs(60 * 60 * 24));
            assert_eq!(find(root.path(), now()), []);
        }

        #[test]
        fn a_directory_that_holds_no_cache_reports_nothing() {
            let root = tempfile::tempdir().unwrap();
            assert_eq!(find(root.path(), now()), []);
        }
    }
}

/// Containers that stopped and stayed, and volumes nothing refers to.
pub mod containers {
    use rusqlite::Connection;

    use crate::doctor::attribution::Names;
    use crate::doctor::{Scope, Section, note};
    use crate::output::view::doctor::{Finding, Kind, Note};
    use crate::services::docker::{self, Docker, ENV_LABEL, Exited, Sweep};
    use crate::store::environments;
    use crate::{Result, model::EnvId};

    const SOURCE: &str = "docker";

    /// What a look at this machine's containers produced: the rows, each with the section
    /// it belongs to, and the note that stands in for them when Docker could not answer.
    pub type Found = (Vec<(Section, Finding)>, Option<Note>);

    /// Every exited container and unreferenced volume, with the section each belongs to.
    ///
    /// # Errors
    /// [`crate::Error::Store`] when an environment row could not be read, [`crate::Error::Tool`]
    /// when the daemon answered and then wrote a document that could not be read.
    pub fn find(conn: &Connection, docker: &dyn Docker, scope: &Scope) -> Result<Found> {
        let leftovers = match docker::leftovers(docker)? {
            Sweep::Ran(leftovers) => leftovers,
            Sweep::Unavailable { why } => return Ok((Vec::new(), Some(note(SOURCE, why)))),
        };
        let names = Names::of(scope);
        let mut rows = Vec::new();
        for container in &leftovers.exited {
            rows.push((section_of(conn, scope, &names, container)?, row_of(container)));
        }
        for volume in leftovers.dangling {
            let section = names.section(&volume.name).unwrap_or(Section::Here);
            let finding = Finding::new(Kind::DanglingVolume, volume.name);
            rows.push((
                section,
                match volume.bytes {
                    Some(bytes) => finding.sized(bytes, true),
                    None => finding,
                },
            ));
        }
        Ok((rows, None))
    }

    fn row_of(container: &Exited) -> Finding {
        let finding = Finding::new(Kind::ExitedContainer, container.name.clone())
            .sized(container.bytes, true)
            .says(container.image.clone());
        if container.finished_at.trim().is_empty() {
            return finding;
        }
        finding.says(format!("stopped {}", container.finished_at))
    }

    fn section_of(
        conn: &Connection,
        scope: &Scope,
        names: &Names,
        container: &Exited,
    ) -> Result<Section> {
        if let Some(home) = home_of(conn, container)? {
            return Ok(scope.section(&home));
        }
        let mounts = &container.mounts;
        if mounts.iter().any(|mount| scope.section(mount) == Section::Elsewhere) {
            return Ok(Section::Elsewhere);
        }
        if mounts.iter().any(|mount| scope.owns(mount)) {
            return Ok(Section::Here);
        }
        Ok(names.section(&container.name).unwrap_or(Section::Here))
    }

    fn home_of(conn: &Connection, container: &Exited) -> Result<Option<std::path::PathBuf>> {
        let Some(id) = container.label(ENV_LABEL).and_then(|text| EnvId::parse(text).ok()) else {
            return Ok(None);
        };
        Ok(environments::get(conn, id)?.map(|environment| environment.home))
    }
}

/// Directories named like a Nodal database that no registry row knows.
pub mod databases {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;

    use crate::doctor::{Scope, Section, size};
    use crate::model::DbName;
    use crate::output::view::doctor::{Finding, Kind};
    use crate::store::{environments, templates};

    /// The first characters of every database name Nodal makes.
    pub const PREFIX: &str = "nodal_";

    const DEPTH: usize = 3;

    /// Every database directory under the state directory that the registry does not name.
    ///
    /// # Errors
    /// [`crate::Error::Store`] when the registry could not be read.
    pub fn find(conn: &Connection, scope: &Scope) -> crate::Result<Vec<(Section, Finding)>> {
        let known = named(conn, scope)?;
        let mut rows = Vec::new();
        for path in directories(&scope.state_dir) {
            let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else { continue };
            if known.contains(name) {
                continue;
            }
            let measured = size::measure(&path);
            let under = path.strip_prefix(&scope.state_dir).unwrap_or(&path);
            rows.push((
                scope.section(&path),
                Finding::new(Kind::OrphanDatabase, under.display().to_string())
                    .sized(measured.bytes, measured.complete)
                    .says(format!("{name}, which no registry row names")),
            ));
        }
        Ok(rows)
    }

    fn named(conn: &Connection, scope: &Scope) -> crate::Result<BTreeSet<String>> {
        let mut known: BTreeSet<String> = environments::list_all(conn)?
            .into_iter()
            .filter_map(|environment| environment.db_name)
            .map(|name| name.to_string())
            .collect();
        for project in &scope.projects {
            for template in templates::list_for_project(conn, project.project.id)? {
                known.insert(template.db_name.to_string());
            }
        }
        Ok(known)
    }

    fn directories(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut queue = vec![(root.to_path_buf(), 0_usize)];
        while let Some((directory, depth)) = queue.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
                    continue;
                };
                if is_database_name(name) {
                    found.push(path);
                } else if depth + 1 < DEPTH {
                    queue.push((path, depth + 1));
                }
            }
        }
        found.sort();
        found
    }

    /// Whether a directory name is a name Nodal gives a database.
    #[must_use]
    pub fn is_database_name(name: &str) -> bool {
        name.starts_with(PREFIX) && DbName::parse(name).is_ok()
    }

    #[cfg(test)]
    mod tests {
        use super::is_database_name;

        #[test]
        fn only_a_name_nodal_gives_a_database_counts() {
            assert!(is_database_name("nodal_storefront_01j8z6h0"));
            assert!(is_database_name("nodal_storefront_tpl_bb02"));
            assert!(!is_database_name("nodal"), "the prefix alone is not a name");
            assert!(!is_database_name("postgres"), "another tool's database is not Nodal's");
            assert!(!is_database_name("nodal_Storefront"), "an identifier holds no capital");
            assert!(!is_database_name("nodal_store-front"), "an identifier holds no dash");
        }
    }
}

/// One clone: branch, what it is the only copy of, dirty paths, size, ignored, age.
pub mod inspect {
    use std::fs;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::{Path, PathBuf};

    use crate::doctor::unique::CloneReading;
    use crate::engine::ShardedTable;
    use crate::git::refs::{DEFAULT as HEAD, TRACKING};
    use crate::git::{Git, Oid};
    use crate::model::Timestamp;
    use crate::output::view::machine::{CloneRow, IgnoredDir};
    use crate::{Error, Result};

    const TOP: usize = 3;

    /// Sharded concurrent seen-set of `(dev, ino)` pairs for cross-clone hardlink deduplication.
    #[derive(Debug, Default)]
    pub struct Links(ShardedTable<(u64, u64), (), 64>);

    /// What inspecting one clone produced.
    #[derive(Debug)]
    pub struct Inspected {
        /// The row.
        pub row: CloneRow,
        /// What the clone can say about what else holds its commits.
        pub reading: CloneReading,
        /// Directory entries the size walk looked at.
        pub entries: u64,
    }

    /// Read one clone. A failure is the clone, not the rest of the survey.
    ///
    /// # Errors
    /// [`Error::NotARepository`] when `path` is not a checkout, and whatever Git reported
    /// that is not a missing HEAD.
    pub fn one(path: &Path, links: &Links) -> Result<Inspected> {
        let git = Git::open(path)?;
        let branch = git.current_branch()?;
        let origin = git.remote_url("origin").ok().flatten();
        let reading = reading_of(&git, path, branch.as_deref());
        let dirty = dirty_of(&git)?;
        let ignored = git.ignored_directories().unwrap_or_default();
        let measured = measure(path, &ignored, links);
        let committed = committed_of(&git)?;
        Ok(Inspected {
            row: CloneRow {
                path: path.to_path_buf(),
                branch: branch.unwrap_or_else(|| String::from("detached")),
                origin,
                unpushed: None,
                witnesses: Vec::new(),
                only_copy: None,
                unchecked: None,
                dirty,
                bytes: measured.bytes,
                repeated: measured.repeated,
                partial: !measured.complete,
                ignored: top_ignored(&ignored, &measured.buckets, &measured.shared),
                committed,
            },
            reading,
            entries: measured.entries,
        })
    }

    /// Everything one repository at `path` can say about where its commits also live.
    #[must_use]
    pub fn reading(path: &Path) -> CloneReading {
        let git = match Git::open(path) {
            Ok(git) => git,
            Err(error) => {
                return CloneReading {
                    unreadable: Some(error.to_string()),
                    ..CloneReading::default()
                };
            }
        };
        let branch = git.current_branch().unwrap_or_default();
        reading_of(&git, path, branch.as_deref())
    }

    fn reading_of(git: &Git, path: &Path, branch: Option<&str>) -> CloneReading {
        let tips = match git.all_refs() {
            Ok(refs) => refs,
            Err(error) => {
                return CloneReading {
                    unreadable: Some(error.to_string()),
                    ..CloneReading::default()
                };
            }
        };
        let head = match head_of(git, branch, &tips) {
            Ok(head) => head,
            Err(error) => {
                return CloneReading {
                    unreadable: Some(error.to_string()),
                    ..CloneReading::default()
                };
            }
        };
        let refspecs = git.fetch_refspecs("origin").unwrap_or_default();
        CloneReading {
            head,
            remotes: super::super::unique::tracked_in(&tips),
            own: own_tips(&tips),
            tips: tips.into_iter().map(|reference| reference.oid).collect(),
            heard: super::super::unique::heard(path),
            complete: super::super::unique::complete(&refspecs),
            shallow: path.join(".git/shallow").exists(),
            unreadable: None,
        }
    }

    fn own_tips(tips: &[crate::git::refs::Ref]) -> Vec<Oid> {
        tips.iter()
            .filter(|tip| !tip.name.starts_with(TRACKING))
            .map(|tip| tip.oid.clone())
            .collect()
    }

    fn head_of(
        git: &Git,
        branch: Option<&str>,
        tips: &[crate::git::refs::Ref],
    ) -> Result<Option<Oid>> {
        if let Some(branch) = branch {
            let full = format!("refs/heads/{branch}");
            return Ok(tips.iter().find(|tip| tip.name == full).map(|tip| tip.oid.clone()));
        }
        match git.rev_parse(HEAD) {
            Ok(oid) => Ok(Some(oid)),
            Err(Error::Git { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn dirty_of(git: &Git) -> Result<usize> {
        match git.status() {
            Ok(status) => Ok(status.uncommitted().count()),
            Err(Error::Git { .. }) => Ok(0),
            Err(error) => Err(error),
        }
    }

    fn committed_of(git: &Git) -> Result<Option<Timestamp>> {
        match git.head_committed() {
            Ok(Some(seconds)) => Timestamp::from_unix_seconds(seconds).map(Some),
            Ok(None) | Err(Error::Git { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    struct Measured {
        bytes: u64,
        repeated: u64,
        entries: u64,
        complete: bool,
        buckets: Vec<u64>,
        shared: Vec<u64>,
    }

    fn measure(root: &Path, prefixes: &[PathBuf], links: &Links) -> Measured {
        let mut measured = Measured {
            bytes: 0,
            repeated: 0,
            entries: 0,
            complete: true,
            buckets: vec![0; prefixes.len()],
            shared: vec![0; prefixes.len()],
        };
        let mut queue = vec![root.to_path_buf()];
        while let Some(directory) = queue.pop() {
            let Ok(entries) = fs::read_dir(&directory) else {
                measured.complete = false;
                continue;
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    measured.complete = false;
                    continue;
                };
                measured.entries += 1;
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    measured.complete = false;
                    continue;
                };
                if !metadata.is_dir() {
                    measured.bytes += metadata.len();
                    let repeat = links.repeat(&metadata);
                    if repeat {
                        measured.repeated += metadata.len();
                    }
                    if let Some(index) = prefix_of(&path, root, prefixes) {
                        measured.buckets[index] += metadata.len();
                        if repeat {
                            measured.shared[index] += metadata.len();
                        }
                    }
                }
                if metadata.is_dir() && !metadata.file_type().is_symlink() {
                    queue.push(path);
                }
            }
        }
        measured
    }

    impl Links {
        fn repeat(&self, metadata: &fs::Metadata) -> bool {
            metadata.nlink() > 1 && self.0.insert((metadata.dev(), metadata.ino()), ()).is_some()
        }
    }

    fn prefix_of(path: &Path, root: &Path, prefixes: &[PathBuf]) -> Option<usize> {
        let relative = path.strip_prefix(root).ok()?;
        prefixes.iter().position(|prefix| relative == prefix || relative.starts_with(prefix))
    }

    fn top_ignored(prefixes: &[PathBuf], buckets: &[u64], shared: &[u64]) -> Vec<IgnoredDir> {
        let mut dirs: Vec<IgnoredDir> = prefixes
            .iter()
            .zip(buckets)
            .zip(shared)
            .filter(|((_, bytes), _)| **bytes > 0)
            .map(|((path, bytes), repeated)| {
                IgnoredDir::shared(path.display().to_string(), *bytes, *repeated)
            })
            .collect();
        dirs.sort_by(|left, right| {
            right.bytes.cmp(&left.bytes).then_with(|| left.path.cmp(&right.path))
        });
        dirs.truncate(TOP);
        dirs
    }
}

/// Why a worktree was made, recovered from the records Claude Code keeps.
pub mod intent {
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};

    use serde::Deserialize;

    /// The variable Claude Code reads for the directory it keeps its records in.
    pub const CONFIG_VAR: &str = "CLAUDE_CONFIG_DIR";

    const CONFIG_NAME: &str = ".claude";

    const PROJECTS: &str = "projects";

    const EXTENSION: &str = "jsonl";

    const HEAD_LINES: usize = 64;

    const SHOUT_WIDTH: usize = 32;

    const VERBS: [&str; 60] = [
        "add",
        "adjust",
        "audit",
        "build",
        "change",
        "check",
        "clean",
        "collect",
        "convert",
        "correct",
        "cover",
        "create",
        "cut",
        "debug",
        "delete",
        "deliver",
        "diagnose",
        "document",
        "draft",
        "drop",
        "extend",
        "extract",
        "finish",
        "fix",
        "handle",
        "implement",
        "improve",
        "investigate",
        "land",
        "make",
        "measure",
        "migrate",
        "move",
        "name",
        "port",
        "prepare",
        "prove",
        "raise",
        "reduce",
        "refactor",
        "remove",
        "rename",
        "repair",
        "replace",
        "reproduce",
        "restore",
        "review",
        "rewrite",
        "ship",
        "simplify",
        "split",
        "support",
        "teach",
        "test",
        "trace",
        "update",
        "upgrade",
        "wire",
        "work",
        "write",
    ];

    /// Where Claude Code keeps its records on this machine, or `None` when nothing says.
    #[must_use]
    pub fn config_directory() -> Option<PathBuf> {
        if let Some(moved) = std::env::var_os(CONFIG_VAR).filter(|value| !value.is_empty()) {
            return Some(PathBuf::from(moved));
        }
        let home = std::env::var_os("HOME").filter(|value| !value.is_empty())?;
        Some(PathBuf::from(home).join(CONFIG_NAME))
    }

    /// What the earliest session that ran in `worktree` was opened to do, when a record
    /// says.
    #[must_use]
    pub fn recover(config: &Path, worktree: &Path) -> Option<String> {
        let directory = config.join(PROJECTS).join(encode(worktree));
        let mut found: Vec<Started> = Vec::new();
        for entry in std::fs::read_dir(&directory).ok()?.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == EXTENSION)
                && let Some(started) = first_prompt(&path, worktree)
            {
                found.push(started);
            }
        }
        found
            .sort_by(|left, right| left.at.cmp(&right.at).then_with(|| left.file.cmp(&right.file)));
        let started = found.into_iter().next()?;
        let read = objective(&started.prompt);
        (!read.is_empty()).then_some(read)
    }

    /// The task a prompt asks for: one line, taken out of the prompt and not written.
    #[must_use]
    pub fn objective(prompt: &str) -> String {
        let body: Vec<&str> =
            prompt.lines().map(str::trim).filter(|line| !is_preamble(line)).collect();
        body.iter()
            .flat_map(|line| sentences(line))
            .find(|sentence| asks_for_work(sentence))
            .map_or_else(|| first_line(prompt), str::to_owned)
    }

    fn first_line(prompt: &str) -> String {
        prompt.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().to_owned()
    }

    fn is_preamble(line: &str) -> bool {
        line.is_empty() || is_shouted_label(line) || line.starts_with('<') || is_rule(line)
    }

    fn is_shouted_label(line: &str) -> bool {
        let Some((head, _)) = line.split_once(':') else { return false };
        let head = head.trim();
        head.chars().count() <= SHOUT_WIDTH
            && head.chars().any(char::is_alphabetic)
            && !head.chars().any(char::is_lowercase)
    }

    fn is_rule(line: &str) -> bool {
        !line.chars().any(char::is_alphanumeric)
    }

    fn sentences(line: &str) -> Vec<&str> {
        line.split(['.', '?', '!']).map(str::trim).filter(|sentence| !sentence.is_empty()).collect()
    }

    fn asks_for_work(sentence: &str) -> bool {
        let mut words = sentence.split_whitespace();
        let Some(first) = words.next() else { return false };
        let first: String =
            first.chars().filter(|character| character.is_alphabetic()).collect::<String>();
        words.next().is_some() && VERBS.binary_search(&first.to_lowercase().as_str()).is_ok()
    }

    struct Started {
        /// When the prompt was sent, as the record writes it. RFC 3339 text sorts by
        /// instant, so this is compared as it was read.
        at: String,
        /// The file it came from, which breaks a tie so that two runs answer the same.
        file: PathBuf,
        /// The prompt itself.
        prompt: String,
    }

    fn first_prompt(path: &Path, worktree: &Path) -> Option<Started> {
        let file = std::fs::File::open(path).ok()?;
        for line in BufReader::new(file).lines().take(HEAD_LINES) {
            let Ok(line) = line else { return None };
            let Ok(record) = serde_json::from_str::<Record>(&line) else { continue };
            if !record.is_opening_prompt(worktree) {
                continue;
            }
            let Some(prompt) = record.message.and_then(|message| message.content.text()) else {
                continue;
            };
            let prompt = prompt.trim();
            if prompt.is_empty() {
                continue;
            }
            return Some(Started {
                at: record.timestamp.unwrap_or_default(),
                file: path.to_owned(),
                prompt: prompt.to_owned(),
            });
        }
        None
    }

    #[derive(Debug, Deserialize)]
    struct Record {
        /// What kind of record it is. A prompt is `user`.
        #[serde(rename = "type", default)]
        kind: String,
        /// The directory the session ran in, which newer records carry.
        #[serde(default)]
        cwd: Option<PathBuf>,
        /// Whether the record belongs to a sub-agent rather than to the session itself.
        #[serde(rename = "isSidechain", default)]
        sidechain: bool,
        /// Whether the tool wrote the record itself rather than a person.
        #[serde(rename = "isMeta", default)]
        meta: bool,
        /// When it was written.
        #[serde(default)]
        timestamp: Option<String>,
        /// Where the prompt is.
        #[serde(default)]
        message: Option<Message>,
    }

    impl Record {
        fn is_opening_prompt(&self, worktree: &Path) -> bool {
            self.kind == "user" && !self.sidechain && !self.meta && self.is_about(worktree)
        }

        fn is_about(&self, worktree: &Path) -> bool {
            self.cwd.as_deref().is_none_or(|cwd| worktree.starts_with(cwd))
        }
    }

    #[derive(Debug, Deserialize)]
    struct Message {
        /// Its content, which the tool writes either as text or as a list of blocks.
        #[serde(default)]
        content: Content,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(untagged)]
    enum Content {
        /// The prompt as one string.
        Text(String),
        /// The prompt as blocks.
        Blocks(Vec<Block>),
        /// Anything else this module does not read.
        #[default]
        Other,
    }

    impl Content {
        fn text(self) -> Option<String> {
            let text = match self {
                Self::Text(text) => text,
                Self::Blocks(blocks) => blocks.into_iter().find_map(|block| block.text)?,
                Self::Other => return None,
            };
            (!text.trim_start().starts_with('<')).then_some(text)
        }
    }

    #[derive(Debug, Deserialize)]
    struct Block {
        /// Its text, which only a text block has.
        #[serde(default)]
        text: Option<String>,
    }

    /// The name Claude Code gives the session directory of a working directory.
    #[must_use]
    pub fn encode(directory: &Path) -> String {
        directory
            .to_string_lossy()
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || character == '-' { character } else { '-' }
            })
            .collect()
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::{Path, PathBuf};

        use super::{VERBS, encode, objective, recover};

        const DISPATCHED: &str = "IDENTITY CHECK: confirm you are a FRESH session, not a \
                                 continuation.\nROLE: engineer.\n\nAdd a retry to the \
                                 importer and cover it with a test. Report when green.";

        fn sessions(worktree: &Path, files: &[(&str, &str)]) -> tempfile::TempDir {
            let config = tempfile::tempdir().unwrap();
            let directory = config.path().join("projects").join(encode(worktree));
            std::fs::create_dir_all(&directory).unwrap();
            for (name, body) in files {
                std::fs::write(directory.join(name), body).unwrap();
            }
            config
        }

        fn prompt_line(cwd: &Path, at: &str, text: &str) -> String {
            format!(
                r#"{{"type":"user","isSidechain":false,"cwd":{cwd},"timestamp":"{at}","message":{{"role":"user","content":{text}}}}}"#,
                cwd = serde_json::to_string(cwd).unwrap(),
                text = serde_json::to_string(text).unwrap(),
            )
        }

        #[test]
        fn the_first_prompt_of_the_earliest_session_is_the_intent() {
            let worktree = PathBuf::from("/home/j/code/app/.claude/worktrees/auth");
            let later = prompt_line(&worktree, "2026-09-02T10:00:00Z", "later work");
            let earlier = prompt_line(&worktree, "2026-08-19T23:37:11Z", "Fix the token refresh");
            let config = sessions(&worktree, &[("b.jsonl", &later), ("a.jsonl", &earlier)]);
            assert_eq!(recover(config.path(), &worktree).as_deref(), Some("Fix the token refresh"));
        }

        #[test]
        fn a_record_that_names_another_directory_is_not_this_worktrees_intent() {
            let worktree = PathBuf::from("/home/j/code/app/.claude/worktrees/auth");
            let other =
                prompt_line(Path::new("/home/j/elsewhere"), "2026-08-19T00:00:00Z", "other work");
            let config = sessions(&worktree, &[("a.jsonl", &other)]);
            assert_eq!(recover(config.path(), &worktree), None);
        }

        #[test]
        fn a_session_opened_above_the_worktree_is_still_its_intent() {
            let worktree = PathBuf::from("/home/j/code/app/.claude/worktrees/auth");
            let above = prompt_line(
                Path::new("/home/j/code/app"),
                "2026-08-19T00:00:00Z",
                "Audit the keys",
            );
            let config = sessions(&worktree, &[("a.jsonl", &above)]);
            assert_eq!(recover(config.path(), &worktree).as_deref(), Some("Audit the keys"));
        }

        #[test]
        fn the_tools_own_notes_are_not_the_intent() {
            let worktree = PathBuf::from("/w");
            let meta = prompt_line(
                &worktree,
                "2026-08-01T00:00:00Z",
                "<command-name>/clear</command-name>",
            );
            let real =
                prompt_line(&worktree, "2026-08-02T00:00:00Z", "Add a retry to the importer");
            let config = sessions(&worktree, &[("a.jsonl", &format!("{meta}\n{real}\n"))]);
            assert_eq!(
                recover(config.path(), &worktree).as_deref(),
                Some("Add a retry to the importer")
            );
        }

        #[test]
        fn a_prompt_written_as_blocks_is_read_as_well() {
            let worktree = PathBuf::from("/w");
            let line = r#"{"type":"user","cwd":"/w","timestamp":"2026-08-01T00:00:00Z","message":{"content":[{"type":"text","text":"Ship the exporter"}]}}"#;
            let config = sessions(&worktree, &[("a.jsonl", line)]);
            assert_eq!(recover(config.path(), &worktree).as_deref(), Some("Ship the exporter"));
        }

        #[test]
        fn a_machine_with_no_records_answers_with_no_intent() {
            let config = tempfile::tempdir().unwrap();
            assert_eq!(recover(config.path(), Path::new("/w")), None);
        }

        #[test]
        fn a_line_that_is_not_a_record_is_stepped_over() {
            let worktree = PathBuf::from("/w");
            let good = prompt_line(&worktree, "2026-08-01T00:00:00Z", "Do the thing");
            let config = sessions(&worktree, &[("a.jsonl", &format!("not json\n{{}}\n{good}\n"))]);
            assert_eq!(recover(config.path(), &worktree).as_deref(), Some("Do the thing"));
        }

        #[test]
        fn the_verb_list_is_sorted_so_the_search_can_be_a_binary_one() {
            let mut sorted = VERBS;
            sorted.sort_unstable();
            assert_eq!(VERBS, sorted);
        }

        #[test]
        fn a_prompt_led_by_dispatch_boilerplate_yields_the_task_and_not_the_preamble() {
            assert_eq!(
                objective(DISPATCHED),
                "Add a retry to the importer and cover it with a test"
            );
        }

        #[test]
        fn a_prompt_that_opens_with_the_task_keeps_it() {
            assert_eq!(objective("Fix the token refresh loop"), "Fix the token refresh loop");
        }

        #[test]
        fn the_task_is_cut_at_its_own_sentence() {
            let prompt = "Rename the exporter module. It has been wrong since March.";
            assert_eq!(objective(prompt), "Rename the exporter module");
        }

        #[test]
        fn a_prompt_with_nothing_in_it_reads_as_nothing() {
            assert_eq!(objective(""), "");
            assert_eq!(objective("   \n\n  \n"), "");
        }

        #[test]
        fn a_prompt_that_asks_for_nothing_falls_back_to_its_first_line() {
            let prompt = "the exporter has been slow since March\nand nobody knows why";
            assert_eq!(objective(prompt), "the exporter has been slow since March");
        }

        #[test]
        fn a_prompt_that_is_only_preamble_answers_with_the_record() {
            let prompt = "IDENTITY CHECK: confirm you are a FRESH session.";
            assert_eq!(objective(prompt), "IDENTITY CHECK: confirm you are a FRESH session.");
        }

        #[test]
        fn a_tools_own_note_and_a_rule_are_stepped_over() {
            let prompt =
                "<system-reminder>read the rules</system-reminder>\n---\nShip the exporter";
            assert_eq!(objective(prompt), "Ship the exporter");
        }

        #[test]
        fn a_long_line_in_capitals_is_the_work_and_not_a_label() {
            let prompt = "MIGRATE THE PAYROLL EXPORTER TO THE NEW QUEUE: it is the last one";
            assert_eq!(objective(prompt), prompt);
        }

        #[test]
        fn a_verb_on_its_own_is_a_heading_rather_than_an_instruction() {
            let prompt = "Fix\nthe token refresh has been failing";
            assert_eq!(objective(prompt), "Fix");
        }

        #[test]
        fn a_boilerplate_led_session_record_recovers_the_task() {
            let worktree = PathBuf::from("/w");
            let line = prompt_line(&worktree, "2026-09-08T09:00:00Z", DISPATCHED);
            let config = sessions(&worktree, &[("a.jsonl", &line)]);
            assert_eq!(
                recover(config.path(), &worktree).as_deref(),
                Some("Add a retry to the importer and cover it with a test")
            );
        }

        #[test]
        fn a_session_record_with_an_empty_prompt_recovers_nothing() {
            let worktree = PathBuf::from("/w");
            let line = prompt_line(&worktree, "2026-09-08T09:00:00Z", "   ");
            let config = sessions(&worktree, &[("a.jsonl", &line)]);
            assert_eq!(recover(config.path(), &worktree), None);
        }

        #[test]
        fn the_directory_name_is_the_tools_own_encoding() {
            assert_eq!(
                encode(Path::new("/home/j/code/app/.claude/worktrees/audit-F12-1")),
                "-home-j-code-app--claude-worktrees-audit-F12-1"
            );
        }
    }
}

/// The work of a unit home that exists nowhere else.
pub mod onlyhere {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;

    use crate::doctor::{Known, Scope, Section, scan, size};
    use crate::engine::{default_workers, parallel_map};
    use crate::lifecycle::assess::{self, Copies};
    use crate::lifecycle::kernel;
    use crate::lifecycle::witness::Checkout;
    use crate::model::{Unit, UnitId, UnitStatus};
    use crate::output::view::doctor::{Finding, Kind};
    use crate::store::{environments, units};

    /// Every unit home of this project that holds work no other copy has.
    ///
    /// # Errors
    /// [`crate::Error::Store`] when the registry could not be read.
    pub fn find(conn: &Connection, scope: &Scope) -> crate::Result<Vec<(Section, Finding)>> {
        let mut rows = Vec::new();
        for known in &scope.projects {
            if scope.section(&known.root) == Section::Elsewhere {
                continue;
            }
            let open = open_units(conn, known)?;
            let mut by_unit: HashMap<UnitId, Vec<PathBuf>> = HashMap::new();
            for env in environments::list_for_project(conn, known.project.id)? {
                if env.home.is_dir() {
                    by_unit.entry(env.unit_id).or_default().push(env.home);
                }
            }
            let mut targets: Vec<(PathBuf, &Unit)> = Vec::new();
            let mut homes: Vec<PathBuf> = Vec::new();
            for unit in &open {
                if let Some(paths) = by_unit.get(&unit.id) {
                    for path in paths {
                        homes.push(path.clone());
                        targets.push((path.clone(), unit));
                    }
                }
            }
            if targets.is_empty() {
                continue;
            }
            let read_once = Checkout::read(&known.root);
            let beside = scan::siblings(&known.root);
            let found = parallel_map(&targets, default_workers(), |(home, unit)| {
                read(home, &read_once, &beside, &homes, unit)
            });
            for finding in found.into_iter().flatten() {
                rows.push((Section::Here, finding));
            }
        }
        Ok(rows)
    }

    fn open_units(conn: &Connection, known: &Known) -> crate::Result<Vec<Unit>> {
        let mut open = units::list_by_status(conn, known.project.id, UnitStatus::Open)?;
        open.extend(units::list_by_status(conn, known.project.id, UnitStatus::Review)?);
        Ok(open)
    }

    fn read(
        home: &Path,
        checkout: &Checkout,
        siblings: &[PathBuf],
        homes: &[PathBuf],
        unit: &Unit,
    ) -> Option<Finding> {
        let input = assess::Input::refusal(home, Some(checkout), siblings);
        let assessed = match assess::assess(&input) {
            Ok(assessed) => assessed,
            Err(why) => return Some(unreadable(unit, home, &why.to_string())),
        };
        let counted = |wanted: fn(&Copies) -> bool| -> usize {
            assessed
                .commits
                .iter()
                .filter(|group| wanted(&group.copies))
                .map(|group| group.count)
                .sum()
        };
        let only_here = counted(|copies| matches!(copies, Copies::OnlyHere { .. }));
        let unchecked = counted(|copies| matches!(copies, Copies::NotChecked { .. }));
        let shared = kernel::joint(&assessed.loss_set(), homes);
        if only_here == 0 && unchecked == 0 && shared.is_empty() && assessed.notes.is_empty() {
            return None;
        }
        let measured = size::measure(home);
        let mut finding = Finding::new(Kind::UniqueWork, unit.slug.to_string())
            .sized(measured.bytes, measured.complete);
        if only_here > 0 {
            finding = finding.says(commits(only_here, "exist only here"));
        }
        if unchecked > 0 {
            finding = finding.says(commits(unchecked, "nothing here has checked"));
        }
        for reason in &shared {
            finding = finding.says(reason.detail.clone());
        }
        for note in &assessed.notes {
            finding = finding.says(note.clone());
        }
        finding.intent = unit.objective.as_ref().map(ToString::to_string);
        Some(finding)
    }

    fn commits(count: usize, said: &str) -> String {
        let word = if count == 1 { "commit" } else { "commits" };
        format!("{count} {word} {said}")
    }

    fn unreadable(unit: &Unit, home: &Path, why: &str) -> Finding {
        Finding::new(Kind::UniqueWork, unit.slug.to_string())
            .says(format!("the home at {} could not be read: {why}", home.display()))
    }
}

/// The URL of `origin`, reduced to a name two clones of one remote share.
pub mod origin {
    /// The grouping name for an `origin` URL.
    #[must_use]
    pub fn normalize(url: &str) -> String {
        let trimmed = url.trim();
        if let Some(path) = trimmed.strip_prefix("file://") {
            return strip_git(path).to_owned();
        }
        if let Some(rest) = scheme_rest(trimmed) {
            return host_path(rest);
        }
        if let Some(name) = scp(trimmed) {
            return name;
        }
        strip_git(trimmed).to_owned()
    }

    fn scheme_rest(url: &str) -> Option<&str> {
        let (scheme, rest) = url.split_once("://")?;
        if scheme.is_empty() || rest.is_empty() {
            return None;
        }
        if !scheme.chars().all(|ch| ch.is_ascii_alphabetic()) {
            return None;
        }
        Some(rest)
    }

    fn scp(url: &str) -> Option<String> {
        let rest = url.rsplit_once('@').map_or(url, |(_, hostpath)| hostpath);
        let (host, path) = rest.split_once(':')?;
        if host.is_empty() || host.contains('/') || path.is_empty() {
            return None;
        }
        Some(format!("{}/{}", host.to_ascii_lowercase(), strip_git(path)))
    }

    fn host_path(rest: &str) -> String {
        let rest = rest.rsplit_once('@').map_or(rest, |(_, hostpath)| hostpath);
        let (hostport, path) = rest.split_once('/').map_or((rest, ""), |(host, path)| (host, path));
        let host = host_of(hostport);
        let path = strip_git(path);
        if path.is_empty() { host } else { format!("{host}/{path}") }
    }

    fn host_of(hostport: &str) -> String {
        let (host, port) = match hostport.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|ch| ch.is_ascii_digit()) => (host, Some(port)),
            _ => (hostport, None),
        };
        match port {
            Some("22" | "80" | "443") | None => host.to_ascii_lowercase(),
            Some(port) => format!("{}:{port}", host.to_ascii_lowercase()),
        }
    }

    fn strip_git(value: &str) -> &str {
        let value = value.trim_end_matches('/');
        value.strip_suffix(".git").map_or(value, |stripped| stripped.trim_end_matches('/'))
    }

    #[cfg(test)]
    mod tests {
        use super::normalize;

        #[test]
        fn ssh_and_https_forms_of_one_remote_are_the_same_name() {
            let names = [
                "git@github.com:josh2c/nodal.git",
                "ssh://git@github.com/josh2c/nodal.git",
                "https://github.com/josh2c/nodal.git",
                "https://github.com/josh2c/nodal",
                "https://GitHub.com/josh2c/nodal.git/",
            ];
            for url in names {
                assert_eq!(normalize(url), "github.com/josh2c/nodal", "{url}");
            }
        }

        #[test]
        fn a_local_path_remote_keeps_its_path() {
            assert_eq!(normalize("/tmp/remote.git"), "/tmp/remote");
            assert_eq!(normalize("file:///tmp/remote.git"), "/tmp/remote");
        }
    }
}

/// A walk for `.git` under a root: directories and worktree files.
pub mod scan {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    use crate::output::view::machine::Skip;

    /// How many directory levels the walk descends from a root when the caller does not say.
    pub const DEFAULT_DEPTH: usize = 6;

    const REMOTE: &[&str] = &[
        "nfs",
        "nfs4",
        "cifs",
        "smb",
        "smb3",
        "9p",
        "afs",
        "ceph",
        "fuse.sshfs",
        "fuse.rclone",
        "fuse.davfs",
    ];

    /// What made the walk take a directory for a repository.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Sign {
        /// `.git` is a directory holding a `HEAD`, the shape of an ordinary clone.
        Directory,
        /// `.git` is a file naming a Git directory, the shape of a linked worktree.
        Worktree,
    }

    impl Sign {
        /// The reason, in the words a report prints after "taken for a clone because".
        #[must_use]
        pub const fn describe(self) -> &'static str {
            match self {
                Self::Directory => "its `.git` is a directory holding a HEAD",
                Self::Worktree => "its `.git` is a file naming a Git directory",
            }
        }
    }

    /// One directory the walk took for a repository.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct Repository {
        /// The working tree, resolved.
        pub path: PathBuf,
        /// What made the walk take it.
        pub sign: Sign,
    }

    /// What one walk found.
    #[derive(Debug, Default)]
    pub struct Found {
        /// Repository working trees, resolved, in the order they were met.
        pub repositories: Vec<Repository>,
        /// Paths the walk did not enter, and why.
        pub skipped: Vec<Skip>,
        /// Directory entries the walk looked at.
        pub entries: u64,
    }

    /// One path the walk must not enter, and the reason a report prints for it.
    #[derive(Debug, Clone)]
    pub struct Avoid {
        /// The directory, resolved.
        pub path: PathBuf,
        /// Why it is skipped.
        pub why: String,
    }

    /// How far under a project's parent a sibling clone is looked for.
    pub const SIBLING_DEPTH: usize = 2;

    /// The other repositories beside a project's checkout, for the reading that asks where
    /// else a commit lives.
    #[must_use]
    pub fn siblings(checkout: &Path) -> Vec<PathBuf> {
        let checkout = resolve(checkout);
        let Some(parent) = checkout.parent().map(Path::to_path_buf) else { return Vec::new() };
        let mut avoid =
            vec![Avoid { path: checkout.clone(), why: String::from("the project's own checkout") }];
        if let Ok(state) = crate::workspace::home::directory() {
            avoid.push(Avoid {
                path: resolve(&state),
                why: String::from("nodal's state directory"),
            });
        }
        walk(&[parent], SIBLING_DEPTH, &avoid)
            .repositories
            .into_iter()
            .map(|repository| repository.path)
            .filter(|path| *path != checkout)
            .collect()
    }

    /// Find every repository under `roots`.
    #[must_use]
    pub fn walk(roots: &[PathBuf], depth: usize, avoid: &[Avoid]) -> Found {
        let mounts = Mounts::load();
        let mut found = Found::default();
        for root in roots {
            let root = resolve(root);
            let mut walker = Walker { depth, avoid, mounts: &mounts, found: &mut found };
            walker.root(&root);
        }
        found.repositories.sort();
        found.repositories.dedup();
        found
    }

    struct Walker<'a> {
        depth: usize,
        avoid: &'a [Avoid],
        mounts: &'a Mounts,
        found: &'a mut Found,
    }

    impl Walker<'_> {
        fn root(&mut self, path: &Path) {
            if self.skip(path) {
                return;
            }
            self.visit(path, 0, device(path));
        }

        fn visit(&mut self, path: &Path, depth: usize, parent_dev: Option<u64>) {
            let Ok(entries) = fs::read_dir(path) else {
                self.found.skipped.push(Skip::new(path, "could not be read"));
                return;
            };
            let mut children = Vec::new();
            let mut sign = None;
            for entry in entries {
                let Ok(entry) = entry else {
                    self.found.entries += 1;
                    continue;
                };
                self.found.entries += 1;
                if entry.file_name() == ".git" {
                    sign = sign.or_else(|| repository_sign(&entry.path()));
                    continue;
                }
                children.push(entry.path());
            }
            if let Some(sign) = sign {
                self.found.repositories.push(Repository { path: resolve(path), sign });
                return;
            }
            if depth >= self.depth {
                return;
            }
            for child in children {
                self.descend(&child, depth, parent_dev);
            }
        }

        fn descend(&mut self, path: &Path, depth: usize, parent_dev: Option<u64>) {
            let Ok(metadata) = fs::symlink_metadata(path) else {
                return;
            };
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return;
            }
            if self.skip(path) {
                return;
            }
            let dev = metadata.dev();
            if parent_dev.is_some_and(|parent| parent != dev)
                && let Some(why) = self.mounts.remote_reason(path)
            {
                self.found.skipped.push(Skip::new(path, why));
                return;
            }
            self.visit(path, depth + 1, Some(dev));
        }

        fn skip(&mut self, path: &Path) -> bool {
            let resolved = resolve(path);
            let Some(avoid) = self.avoid.iter().find(|avoid| is_under(&resolved, &avoid.path))
            else {
                return false;
            };
            self.found.skipped.push(Skip::new(&resolved, avoid.why.clone()));
            true
        }
    }

    fn is_under(path: &Path, parent: &Path) -> bool {
        path == parent || path.starts_with(parent)
    }

    fn repository_sign(dot_git: &Path) -> Option<Sign> {
        let metadata = fs::metadata(dot_git).ok()?;
        if metadata.is_dir() {
            return dot_git.join("HEAD").exists().then_some(Sign::Directory);
        }
        if !metadata.is_file() {
            return None;
        }
        fs::read_to_string(dot_git)
            .is_ok_and(|text| text.trim_start().starts_with("gitdir:"))
            .then_some(Sign::Worktree)
    }

    pub(crate) fn resolve(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }

    fn device(path: &Path) -> Option<u64> {
        fs::symlink_metadata(path).ok().map(|metadata| metadata.dev())
    }

    struct Mounts {
        mounts: Vec<(PathBuf, String)>,
    }

    impl Mounts {
        fn load() -> Self {
            let Ok(text) = fs::read_to_string("/proc/self/mountinfo") else {
                return Self { mounts: Vec::new() };
            };
            let mut mounts = Vec::new();
            for line in text.lines() {
                if let Some((path, fstype)) = parse_mount(line) {
                    mounts.push((path, fstype));
                }
            }
            mounts.sort_by_key(|(path, _)| std::cmp::Reverse(path.as_os_str().len()));
            Self { mounts }
        }

        fn remote_reason(&self, path: &Path) -> Option<String> {
            let fstype = self.fstype(path)?;
            remote(fstype).then(|| format!("not a local filesystem ({fstype})"))
        }

        fn fstype(&self, path: &Path) -> Option<&str> {
            self.mounts
                .iter()
                .find_map(|(mount, fstype)| path.starts_with(mount).then_some(fstype.as_str()))
        }
    }

    fn parse_mount(line: &str) -> Option<(PathBuf, String)> {
        let (left, right) = line.split_once(" - ")?;
        let mount = left.split_whitespace().nth(4)?;
        let fstype = right.split_whitespace().next()?;
        Some((PathBuf::from(unescape(mount)), fstype.to_owned()))
    }

    fn unescape(value: &str) -> String {
        let mut out = String::with_capacity(value.len());
        let mut bytes = value.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'\\' {
                let some = [bytes.next(), bytes.next(), bytes.next()];
                if let (Some(a), Some(b), Some(c)) = (some[0], some[1], some[2]) {
                    let digit = |d: u8| u32::from(d.wrapping_sub(b'0'));
                    if let Some(ch) = char::from_u32((digit(a) << 6) | (digit(b) << 3) | digit(c)) {
                        out.push(ch);
                        continue;
                    }
                }
                out.push('\\');
            } else if let Some(ch) = char::from_u32(u32::from(byte)) {
                out.push(ch);
            }
        }
        out
    }

    fn remote(fstype: &str) -> bool {
        let lower = fstype.to_ascii_lowercase();
        REMOTE.contains(&lower.as_str())
            || lower.starts_with("nfs")
            || lower.contains("sshfs")
            || lower.contains("rclone")
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{Sign, remote, walk};
        use crate::doctor::scan::Avoid;
        use std::fs;
        use std::path::PathBuf;

        fn git_dir(path: &std::path::Path) {
            fs::create_dir_all(path.join(".git")).unwrap();
            fs::write(path.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        }

        #[test]
        fn a_git_directory_and_a_worktree_file_are_both_repositories() {
            let root = tempfile::tempdir().unwrap();
            git_dir(&root.path().join("plain"));
            fs::create_dir_all(root.path().join("linked")).unwrap();
            fs::write(root.path().join("linked/.git"), "gitdir: /somewhere\n").unwrap();
            let found = walk(&[root.path().to_path_buf()], 6, &[]);
            assert_eq!(found.repositories.len(), 2, "{found:?}");
            let signs: Vec<Sign> = found.repositories.iter().map(|found| found.sign).collect();
            assert_eq!(signs, vec![Sign::Worktree, Sign::Directory], "linked sorts before plain");
        }

        #[test]
        fn a_repository_deeper_than_the_bound_is_not_found() {
            let root = tempfile::tempdir().unwrap();
            git_dir(&root.path().join("a/b/repo"));
            let shallow = walk(&[root.path().to_path_buf()], 2, &[]);
            assert!(shallow.repositories.is_empty(), "{shallow:?}");
            let deep = walk(&[root.path().to_path_buf()], 3, &[]);
            assert_eq!(deep.repositories.len(), 1, "{deep:?}");
        }

        #[test]
        fn an_avoided_directory_is_skipped_and_named() {
            let root = tempfile::tempdir().unwrap();
            git_dir(&root.path().join("keep"));
            git_dir(&root.path().join("state/hidden"));
            let avoid = [Avoid {
                path: root.path().join("state").canonicalize().unwrap(),
                why: String::from("nodal's state directory"),
            }];
            let found = walk(&[root.path().to_path_buf()], 6, &avoid);
            assert_eq!(found.repositories.len(), 1, "{found:?}");
            assert!(
                found.skipped.iter().any(|skip| skip.why.contains("state directory")),
                "{found:?}"
            );
        }

        #[test]
        fn nfs_is_a_remote_filesystem_and_ext4_is_not() {
            assert!(remote("nfs4"));
            assert!(remote("fuse.sshfs"));
            assert!(!remote("ext4"));
            assert!(!remote("tmpfs"));
        }

        #[test]
        fn a_root_wearing_an_empty_dot_git_is_searched_rather_than_reported() {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir_all(root.path().join(".git")).unwrap();
            git_dir(&root.path().join("Projects/app"));
            let found = walk(&[root.path().to_path_buf()], 6, &[]);
            assert_eq!(found.repositories.len(), 1, "{found:?}");
            assert!(found.repositories[0].path.ends_with("Projects/app"), "{found:?}");
        }

        #[test]
        fn a_dot_git_that_names_no_repository_is_not_one() {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir_all(root.path().join("stray")).unwrap();
            fs::write(root.path().join("stray/.git"), "notes to self\n").unwrap();
            fs::create_dir_all(root.path().join("dangling")).unwrap();
            std::os::unix::fs::symlink("/nowhere/at/all", root.path().join("dangling/.git"))
                .unwrap();
            let found = walk(&[root.path().to_path_buf()], 6, &[]);
            assert!(found.repositories.is_empty(), "{found:?}");
        }

        #[test]
        fn a_missing_root_is_an_empty_walk() {
            let found = walk(&[PathBuf::from("/this/path/is/not/there")], 6, &[]);
            assert_eq!(found.repositories, []);
            assert_eq!(found.skipped.len(), 1);
        }
    }
}

/// How big a directory is, read and never written.
pub mod size {
    use std::path::Path;
    use std::time::SystemTime;

    use serde::{Deserialize, Serialize};

    const SHARED: &str = "a home shares blocks with the base it was copied from, and no \
         portable call says how many of these bytes are its own";

    /// What a walk found, and what is not known about it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Bytes {
        /// Apparent bytes: the sum of the file sizes, as the source counts them.
        pub apparent: u64,
        /// Whether every entry was counted. `false` makes [`Bytes::apparent`] a floor.
        pub complete: bool,
        /// Why this is not what removing the paths would give back to the disk.
        pub exclusive_unknown: String,
    }

    impl Bytes {
        /// What a walk of these paths measured.
        #[must_use]
        pub fn of(apparent: u64, complete: bool) -> Self {
            Self { apparent, complete, exclusive_unknown: String::from(SHARED) }
        }
    }

    /// What a walk of one directory found.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Measure {
        /// Apparent bytes: the sum of the sizes of every file and link under the directory,
        /// as the source counts them. A filesystem that shares blocks holds fewer.
        pub bytes: u64,
        /// How many entries were counted.
        pub entries: usize,
        /// The most recent modification anywhere under the directory, `None` when there is
        /// nothing under it. This is what says whether generated content is still in use.
        pub newest: Option<SystemTime>,
        /// Whether every entry was read. `false` means the figure is a floor.
        pub complete: bool,
    }

    impl Default for MeasureBuilder {
        fn default() -> Self {
            Self { measure: Measure { complete: true, ..Measure::default() } }
        }
    }

    impl Measure {
        /// The same reading, as the figure a report prints.
        #[must_use]
        pub fn reading(&self) -> Bytes {
            Bytes::of(self.bytes, self.complete)
        }
    }

    struct MeasureBuilder {
        measure: Measure,
    }

    /// Measure the tree at `root`.
    #[must_use]
    pub fn measure(root: &Path) -> Measure {
        let mut builder = MeasureBuilder::default();
        let Ok(metadata) = std::fs::symlink_metadata(root) else {
            return Measure { complete: false, ..Measure::default() };
        };
        if !metadata.is_dir() {
            builder.count(&metadata);
            return builder.measure;
        }
        let mut queue = vec![root.to_path_buf()];
        while let Some(directory) = queue.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                builder.measure.complete = false;
                continue;
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    builder.measure.complete = false;
                    continue;
                };
                let Ok(metadata) = entry.metadata() else {
                    builder.measure.complete = false;
                    continue;
                };
                builder.count(&metadata);
                if metadata.is_dir() {
                    queue.push(entry.path());
                }
            }
        }
        builder.measure
    }

    impl MeasureBuilder {
        fn count(&mut self, metadata: &std::fs::Metadata) {
            self.measure.entries += 1;
            if !metadata.is_dir() {
                self.measure.bytes += metadata.len();
            }
            if let Ok(modified) = metadata.modified() {
                self.measure.newest = Some(match self.measure.newest {
                    Some(newest) if newest >= modified => newest,
                    _ => modified,
                });
            }
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;

        use super::measure;

        fn tree() -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("inner")).unwrap();
            std::fs::write(root.path().join("top"), "0123456789").unwrap();
            std::fs::write(root.path().join("inner/deep"), "01234").unwrap();
            root
        }

        #[test]
        fn a_directory_is_the_sum_of_what_is_under_it() {
            let root = tree();
            let measured = measure(root.path());
            assert_eq!(measured.bytes, 15);
            assert_eq!(measured.entries, 3, "two files and the directory holding one of them");
            assert!(measured.complete);
            assert!(measured.newest.is_some());
        }

        #[test]
        fn a_link_is_counted_and_not_followed() {
            let root = tree();
            std::os::unix::fs::symlink("inner", root.path().join("link")).unwrap();
            let measured = measure(root.path());
            assert_eq!(
                measured.entries, 4,
                "the link is one entry and its target is not walked again"
            );
        }

        #[test]
        fn a_path_that_is_not_there_measures_nothing_and_says_so() {
            let measured = measure(Path::new("/this/path/is/not/there"));
            assert_eq!(measured.bytes, 0);
            assert!(!measured.complete);
        }

        #[test]
        fn a_file_measures_itself() {
            let root = tree();
            let measured = measure(&root.path().join("top"));
            assert_eq!(measured.bytes, 10);
            assert_eq!(measured.entries, 1);
        }
    }
}

/// How much of this machine is homes that have already been reclaimed.
pub mod trash {
    use std::path::Path;

    use super::super::size;
    use crate::output::view::doctor::Trash;

    const TRASH: &str = "trash";

    /// What the trash under `state_root` holds: how many homes, and how big they are.
    #[must_use]
    pub fn count(state_root: &Path) -> Trash {
        let mut trash = Trash::default();
        let Ok(projects) = std::fs::read_dir(state_root) else {
            return trash;
        };
        for project in projects.flatten() {
            let Ok(homes) = std::fs::read_dir(project.path().join(TRASH)) else {
                continue;
            };
            for home in homes.flatten() {
                let measured = size::measure(&home.path());
                trash.homes += 1;
                trash.bytes += measured.bytes;
                trash.complete = trash.complete && measured.complete;
            }
        }
        trash
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use super::count;

        fn state_root() -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            write(root.path(), "nodal/trash/E00M0001/target/app", 4096);
            write(root.path(), "nodal/trash/E00M0002/src/main.rs", 64);
            write(root.path(), "storefront/trash/E00M0003/.env.local", 32);
            write(root.path(), "nodal/e/E00M0004/src/main.rs", 1024);
            root
        }

        fn write(root: &Path, relative: &str, bytes: usize) {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![0_u8; bytes]).unwrap();
        }

        #[test]
        fn every_reclaimed_home_is_counted_and_a_live_one_is_not() {
            let root = state_root();
            let trash = count(root.path());
            assert_eq!(trash.homes, 3);
            assert_eq!(trash.bytes, 4192, "the live home is not in the figure");
            assert!(trash.complete);
        }

        #[test]
        fn a_machine_with_no_trash_answers_with_nothing() {
            let root = tempfile::tempdir().unwrap();
            let trash = count(root.path());
            assert_eq!(trash.homes, 0);
            assert_eq!(trash.bytes, 0);
        }

        #[test]
        fn a_state_root_that_is_not_there_is_not_a_failure() {
            let root = tempfile::tempdir().unwrap();
            assert_eq!(count(&root.path().join("gone")).homes, 0);
        }
    }
}

/// A project holding more open units than a person can hold in their head.
pub mod units {
    use rusqlite::Connection;

    use crate::doctor::{Scope, Section, size};
    use crate::model::UnitStatus;
    use crate::output::view::doctor::{Finding, Kind};
    use crate::store::{environments, units};

    /// How many open units a project holds before doctor says so.
    pub const LIMIT: usize = 10;

    /// Every project over [`LIMIT`], with the disk its homes hold.
    ///
    /// # Errors
    /// [`crate::Error::Store`] when the registry could not be read.
    pub fn find(conn: &Connection, scope: &Scope) -> crate::Result<Vec<(Section, Finding)>> {
        let mut rows = Vec::new();
        for known in &scope.projects {
            let project = &known.project;
            let open = units::list_by_status(conn, project.id, UnitStatus::Open)?;
            if open.len() <= LIMIT {
                continue;
            }
            let mut bytes = 0;
            let mut complete = true;
            for unit in &open {
                for environment in environments::list_for_unit(conn, unit.id)? {
                    let measured = size::measure(&environment.home);
                    bytes += measured.bytes;
                    complete &= measured.complete;
                }
            }
            rows.push((
                scope.section(&known.root),
                Finding::new(Kind::UnitCount, project.name.to_string())
                    .sized(bytes, complete)
                    .says(format!("{} open units, over the threshold of {LIMIT}", open.len())),
            ));
        }
        Ok(rows)
    }
}

/// The other checkouts of a checkout: what another tool made, and what state each is in.
pub mod worktrees {
    use std::path::Path;

    use crate::doctor::{Section, intent, size, unique};
    use crate::git::Git;
    use crate::output::view::doctor::{Finding, Kind};
    use crate::paths;
    use crate::{Result, git};

    /// Git's word for a worktree whose record points at a location that is not there.
    pub const PRUNABLE: &str = "prunable";

    /// Every worktree the repository at `root` names, other than that checkout itself.
    ///
    /// # Errors
    /// [`crate::Error::Git`] when the repository's own record could not be read.
    pub fn find(
        root: &Path,
        sessions: Option<&Path>,
        section: Section,
        seen: &unique::Read,
    ) -> Result<Vec<Finding>> {
        let Ok(git) = Git::open(root) else {
            return Ok(Vec::new());
        };
        let root = paths::resolve(root);
        let mut registered: Vec<git::worktree::Registered> = git
            .worktrees()?
            .into_iter()
            .map(|mut one| {
                one.path = paths::resolve(&one.path);
                one
            })
            .filter(|one| one.path != root)
            .collect();
        if registered.is_empty() {
            return Ok(Vec::new());
        }
        let findings = registered
            .drain(..)
            .map(|one_of| one(&root, &one_of, sessions, (section, seen)))
            .collect();
        Ok(findings)
    }

    fn one(
        root: &Path,
        registered: &git::worktree::Registered,
        sessions: Option<&Path>,
        read: (Section, &unique::Read),
    ) -> Finding {
        let (section, seen) = read;
        let name = registered.path.strip_prefix(root).unwrap_or(&registered.path);
        let finding = Finding::new(Kind::Worktree, name.display().to_string());
        if let Some(reason) = &registered.locked {
            return locked(finding, reason);
        }
        let measured = size::measure(&registered.path);
        let finding = finding.sized(measured.bytes, measured.complete);
        if let Some(reason) = &registered.prunable {
            return prunable(finding, reason);
        }
        if section == Section::Elsewhere {
            return finding;
        }
        let finding = state(finding, &registered.path, registered.branch.as_deref(), seen);
        match sessions.and_then(|config| intent::recover(config, &registered.path)) {
            Some(prompt) => Finding { intent: Some(prompt), ..finding },
            None => finding,
        }
    }

    fn locked(finding: Finding, reason: &str) -> Finding {
        let finding = finding.says("locked");
        if reason.trim().is_empty() {
            return finding.says("not inspected");
        }
        finding.says(reason.trim().to_owned()).says("not inspected")
    }

    fn prunable(finding: Finding, reason: &str) -> Finding {
        let finding = finding.says(PRUNABLE);
        if reason.trim().is_empty() {
            return finding;
        }
        finding.says(reason.trim().to_owned())
    }

    fn state(finding: Finding, path: &Path, branch: Option<&str>, seen: &unique::Read) -> Finding {
        let Ok(git) = Git::open(path) else {
            return finding.says("not a checkout");
        };
        let mut finding = match branch {
            Some(branch) => finding.says(branch.to_owned()),
            None => finding.says("detached"),
        };
        if let Ok(remotes) = git.remotes() {
            finding = if remotes.is_empty() {
                finding.says("no remote")
            } else {
                match (git.count_outside("HEAD", &seen.tips), seen.checked) {
                    (Ok(0), true) => finding.says("on the remote"),
                    (Ok(0), false) => finding.says("seen on a remote"),
                    (Ok(kept), true) => finding.says(format!("only here {kept}")),
                    (Ok(kept), false) => finding.says(format!("unpushed {kept}")),
                    (Err(_), _) => finding.says("not read"),
                }
            };
        }
        if let Ok(status) = git.status() {
            let dirty = status.uncommitted().count();
            if dirty > 0 {
                finding = finding.says(format!("dirty {dirty}"));
            }
            if status.behind > 0 {
                finding = finding.says(format!("behind {}", status.behind));
            }
        }
        finding
    }
}
