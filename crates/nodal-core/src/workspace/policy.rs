//! Consolidated submodules for `crates/nodal-core/src/workspace`.

/// What a unit home does not receive: a table, not code.
pub mod exclude {
    use std::path::{Component, Path, PathBuf};

    /// One directory the prior art names, and what Nodal does with it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Row {
        /// The path, relative to the project root. A row matches the directory and
        /// everything under it.
        pub path: &'static str,
        /// Whether a unit home receives it. `false` puts the row in the default list.
        pub keep: bool,
        /// Whether a copy of it at another path must be removed rather than trusted.
        pub invalidate: bool,
        /// Why, in the words a report uses.
        pub reason: &'static str,
    }

    const fn kept(path: &'static str, reason: &'static str) -> Row {
        Row { path, keep: true, invalidate: false, reason }
    }

    const fn dropped(path: &'static str, reason: &'static str) -> Row {
        Row { path, keep: false, invalidate: false, reason }
    }

    const fn dropped_everywhere(path: &'static str, reason: &'static str) -> Row {
        Row { path, keep: false, invalidate: true, reason }
    }

    /// Every directory this class of tool treats as generated state, and Nodal's answer for
    /// each one. The rows that are not [`kept`] are [`Excludes::default`].
    pub const ROWS: &[Row] = &[
        dropped(".claude/worktrees", "checkouts another tool made, which the clone would multiply"),
        dropped(".nodal", "the state of the copy it was found in"),
        dropped("test-results", "output of a run that did not happen here"),
        dropped("coverage", "output of a run that did not happen here"),
        dropped_everywhere(".next/cache", "a build cache that records its own path"),
        dropped_everywhere("__pycache__", "compiled modules that record their own path"),
        kept("node_modules", "installed dependencies, kept warm"),
        kept(".pnpm-store", "the dependency store, kept warm"),
        kept(".venv", "installed dependencies, kept warm"),
        kept("target", "build output, kept warm"),
        kept("dist", "build output, kept warm"),
        kept("build", "build output, kept warm"),
        kept(".next", "build output, kept warm without its cache"),
        kept(".nuxt", "build output, kept warm"),
        kept(".svelte-kit", "build output, kept warm"),
        kept(".turbo", "a task cache, kept warm"),
        kept(".vite", "a task cache, kept warm"),
        kept(".parcel-cache", "a task cache, kept warm"),
        kept(".cache", "a task cache, kept warm"),
    ];

    /// The rows a home must not keep at a path other than the one they were made at.
    #[must_use]
    pub fn invalidated() -> Vec<&'static Row> {
        ROWS.iter().filter(|row| row.invalidate).collect()
    }

    /// The rows whose content a tool makes again: build output, installed dependencies and
    /// task caches.
    #[must_use]
    pub fn regenerable() -> Vec<&'static Row> {
        ROWS.iter().filter(|row| row.keep || row.invalidate).collect()
    }

    /// Where a row on an exclusion list came from.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Origin {
        /// A row of [`ROWS`] that is not [`kept`].
        Default,
        /// A row the project wrote in `base.exclude`, or a caller stated itself.
        Recipe,
    }

    /// One row of an exclusion list: the path, and where the row came from.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Excluded {
        /// The path, normalised, relative to the root of the tree.
        pub path: PathBuf,
        /// Which source put it on the list.
        pub origin: Origin,
    }

    /// The reason [`ROWS`] gives for dropping `path`, when the table holds it.
    #[must_use]
    pub fn reason_for(path: &Path) -> Option<&'static str> {
        ROWS.iter().find(|row| !row.keep && Path::new(row.path) == path).map(|row| row.reason)
    }

    /// The paths a clone leaves out.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Excludes {
        /// The rows, normalised, in the order they were given.
        rows: Vec<Excluded>,
    }

    impl Excludes {
        /// The list Nodal applies to every clone: the rows above that are not kept.
        #[must_use]
        pub fn default_list() -> Self {
            let mut list = Self::default();
            list.extend(
                ROWS.iter().filter(|row| !row.keep).map(|row| Path::new(row.path)),
                Origin::Default,
            );
            list
        }

        /// The default list with a recipe's `base.exclude` added.
        #[must_use]
        pub fn with_recipe(recipe: &[PathBuf]) -> Self {
            let mut list = Self::default_list();
            list.extend(recipe.iter().map(PathBuf::as_path), Origin::Recipe);
            list
        }

        /// A list of exactly these paths, for a caller that states its own policy.
        #[must_use]
        pub fn from_paths<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Self {
            let mut list = Self::default();
            list.extend(paths, Origin::Recipe);
            list
        }

        fn extend<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>, origin: Origin) {
            for path in paths {
                let Some(path) = normalise(path) else { continue };
                if let Some(held) = self.rows.iter_mut().find(|row| row.path == path) {
                    if origin == Origin::Recipe {
                        held.origin = Origin::Recipe;
                    }
                } else {
                    self.rows.push(Excluded { path, origin });
                }
            }
        }

        /// Whether a clone leaves `relative` out. `relative` is a path inside the tree,
        /// relative to its root.
        #[must_use]
        pub fn excludes(&self, relative: &Path) -> bool {
            self.rows.iter().any(|row| relative.starts_with(&row.path))
        }

        /// The rows, in the order they were given.
        #[must_use]
        pub fn rows(&self) -> &[Excluded] {
            &self.rows
        }

        /// Take `path` off the list, so a copy keeps it after all.
        pub fn keep(&mut self, path: &Path) {
            self.rows.retain(|row| row.path != path);
        }

        /// Whether the list is empty, so nothing is left out.
        #[must_use]
        pub fn is_empty(&self) -> bool {
            self.rows.is_empty()
        }
    }

    pub(crate) fn normalise(path: &Path) -> Option<PathBuf> {
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(part) => out.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        (!out.as_os_str().is_empty()).then_some(out)
    }

    #[cfg(test)]
    #[allow(clippy::expect_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::{Path, PathBuf};

        use super::{Excludes, Origin, ROWS};

        #[test]
        fn the_default_list_is_the_rows_that_are_not_kept() {
            let list = Excludes::default_list();
            for row in ROWS {
                assert_eq!(
                    !list.excludes(Path::new(row.path)),
                    row.keep,
                    "{} is in the wrong list",
                    row.path
                );
            }
        }

        #[test]
        fn a_row_a_home_must_not_keep_is_also_a_row_a_clone_leaves_out() {
            let list = Excludes::default_list();
            for row in super::invalidated() {
                assert!(
                    !row.keep && list.excludes(Path::new(row.path)),
                    "{} is invalidated after a clone but carried by one",
                    row.path
                );
            }
        }

        #[test]
        fn what_a_tool_makes_again_is_every_row_but_the_content_that_is_not_ours() {
            let regenerable: Vec<&str> = super::regenerable().iter().map(|row| row.path).collect();
            for path in ["target", "node_modules", ".venv", ".turbo", ".next", "__pycache__"] {
                assert!(regenerable.contains(&path), "{path} is state a tool writes again");
            }
            for path in [".claude/worktrees", ".nodal", "test-results", "coverage"] {
                assert!(!regenerable.contains(&path), "{path} is not this project's to remake");
            }
        }

        #[test]
        fn no_path_appears_in_the_table_twice() {
            let mut seen: Vec<&str> = ROWS.iter().map(|row| row.path).collect();
            let count = seen.len();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), count, "a path appears twice in the table");
        }

        #[test]
        fn an_excluded_directory_takes_everything_under_it() {
            let list = Excludes::from_paths([Path::new("node_modules")]);
            assert!(list.excludes(Path::new("node_modules")));
            assert!(list.excludes(Path::new("node_modules/react/index.js")));
            assert!(!list.excludes(Path::new("node_modules_of_mine")));
            assert!(!list.excludes(Path::new("src/node_modules.js")));
        }

        #[test]
        fn a_recipe_adds_to_the_default_list() {
            let list =
                Excludes::with_recipe(&[PathBuf::from("var/run"), PathBuf::from("test-results")]);
            assert!(list.excludes(Path::new("var/run/app.sock")));
            assert!(list.excludes(Path::new(".next/cache/webpack")));
            assert_eq!(
                list.rows().iter().filter(|row| row.path == Path::new("test-results")).count(),
                1,
                "a path the default list already holds is not added twice"
            );
        }

        #[test]
        fn a_row_carries_the_source_that_put_it_on_the_list() {
            let list = Excludes::with_recipe(&[PathBuf::from("var/run")]);
            let origin = |path: &str| {
                list.rows().iter().find(|row| row.path == Path::new(path)).map(|row| row.origin)
            };
            assert_eq!(origin("coverage"), Some(Origin::Default));
            assert_eq!(origin("var/run"), Some(Origin::Recipe));
        }

        #[test]
        fn a_recipe_row_the_table_also_holds_becomes_the_project_own() {
            let list = Excludes::with_recipe(&[PathBuf::from("coverage")]);
            let row = list
                .rows()
                .iter()
                .find(|row| row.path == Path::new("coverage"))
                .expect("the row is on the list");
            assert_eq!(
                row.origin,
                Origin::Recipe,
                "the project asked for a row the table also holds"
            );
        }

        #[test]
        fn a_row_taken_off_the_list_stops_excluding_what_it_named() {
            let mut list = Excludes::default_list();
            assert!(list.excludes(Path::new("coverage/index.html")));
            list.keep(Path::new("coverage"));
            assert!(!list.excludes(Path::new("coverage/index.html")));
            assert!(
                list.excludes(Path::new("test-results/report.xml")),
                "the rest of the list holds"
            );
        }

        #[test]
        fn a_path_that_cannot_name_anything_inside_the_tree_is_dropped() {
            let list = Excludes::from_paths([
                Path::new("/etc"),
                Path::new("../outside"),
                Path::new(""),
                Path::new("./inside"),
            ]);
            assert_eq!(
                list.rows().iter().map(|row| row.path.clone()).collect::<Vec<PathBuf>>(),
                [PathBuf::from("inside")]
            );
        }
    }
}

/// What a reclaimed home loses on its way into the trash.
pub mod prune {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use super::super::{exclude, remove};
    use crate::doctor::size;
    use crate::env::files;
    use crate::git::Git;

    /// How many kept paths a report names one by one. Above it, the report says how many
    /// there are and how much they hold.
    pub const NAMED: usize = 12;

    /// One directory the prune removed from a trashed home.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Removal {
        /// Where it was, relative to the home.
        pub path: PathBuf,
        /// What it held, as the sum of the files under it.
        pub bytes: u64,
        /// Why it could be removed, in the words the exclusion table uses.
        pub reason: String,
    }

    /// One path an ignore rule covers that the trash keeps.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Kept {
        /// Where it is, relative to the home.
        pub path: PathBuf,
        /// What it holds.
        pub bytes: u64,
    }

    /// What one prune did to one trashed home.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Report {
        /// What was removed, in the order it was found.
        pub removed: Vec<Removal>,
        /// The ignored paths the trash keeps, in the order they were found.
        pub kept: Vec<Kept>,
        /// How many bytes the removals dropped.
        pub bytes: u64,
        /// How many bytes the kept paths hold.
        pub kept_bytes: u64,
        /// What could not be done, and why. A note is never a failure here.
        pub notes: Vec<String>,
    }

    impl Report {
        fn keep(&mut self, path: PathBuf, bytes: u64) {
            self.kept_bytes += bytes;
            self.kept.push(Kept { path, bytes });
        }

        /// Whether the prune left the home as it found it.
        #[must_use]
        pub const fn changed_nothing(&self) -> bool {
            self.removed.is_empty()
        }

        /// The prune in words, for an event body and a log line.
        #[must_use]
        pub fn describe(&self) -> String {
            if self.changed_nothing() {
                return String::from(
                    "The trashed home held no build output and no installed dependencies that an \
                     ignore rule covers. Nothing was removed from it.",
                );
            }
            let list = self
                .removed
                .iter()
                .map(|removal| removal.path.display().to_string())
                .collect::<Vec<String>>()
                .join(", ");
            format!(
                "Dropped {count} {noun} from the trashed home: {list}. Each one is generated state a \
                 tool writes again. The trash keeps everything else the home held.",
                count = self.removed.len(),
                noun = if self.removed.len() == 1 { "directory" } else { "directories" },
            )
        }
    }

    /// Remove the build output and the installed dependencies from the home at `path`, and
    /// say what went and what stayed.
    ///
    /// # Errors
    /// None. A home that is not there, a directory that is not a repository, a listing that
    /// failed and a removal that was refused are each one note on the report, for the reason
    /// the module documentation gives.
    #[must_use]
    pub fn sweep(path: &Path) -> Report {
        let surveyed = survey(path);
        let mut report = Report { notes: surveyed.notes, ..Report::default() };
        for candidate in surveyed.candidates {
            let Some(reason) = candidate.reason else {
                report.keep(candidate.path, candidate.bytes);
                continue;
            };
            if let Err(why) = remove::tree(&path.join(&candidate.path)) {
                report.notes.push(why.to_string());
                report.keep(candidate.path, candidate.bytes);
                continue;
            }
            report.bytes += candidate.bytes;
            report.removed.push(Removal {
                path: candidate.path,
                bytes: candidate.bytes,
                reason: reason.to_owned(),
            });
        }
        report
    }

    /// What a sweep of the home at `path` would remove, without removing any of it.
    #[must_use]
    pub fn would_remove(path: &Path) -> Vec<Removal> {
        survey(path)
            .candidates
            .into_iter()
            .filter_map(|candidate| {
                let reason = candidate.reason?;
                Some(Removal {
                    path: candidate.path,
                    bytes: candidate.bytes,
                    reason: reason.to_owned(),
                })
            })
            .collect()
    }

    /// One path an ignore rule covers, and what the same contract says may become of it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Candidate {
        /// Where it is, relative to the home.
        pub path: PathBuf,
        /// What it holds, as the sum of the file sizes under it.
        pub bytes: u64,
        /// Why the trash need not keep it, `None` when the table does not call it
        /// regenerable.
        pub reason: Option<&'static str>,
    }

    /// What the ignored state of one home is, before anything is done about it.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Survey {
        /// The paths, in the order Git listed them.
        pub candidates: Vec<Candidate>,
        /// What could not be read, and why. A note is never a failure here.
        pub notes: Vec<String>,
    }

    /// Classify the ignored state at `path` and change nothing.
    ///
    /// # Errors
    /// None. A home that is not there, a directory that is not a repository and a listing
    /// that failed are each a note, for the reason the module documentation gives.
    #[must_use]
    pub fn survey(path: &Path) -> Survey {
        let mut surveyed = Survey::default();
        if !path.is_dir() {
            surveyed
                .notes
                .push(format!("{} is not there, so no ignored state was read", path.display()));
            return surveyed;
        }
        let entries = match Git::open(path).and_then(|git| git.ignored_entries()) {
            Ok(entries) => entries,
            Err(why) => {
                surveyed.notes.push(why.to_string());
                return surveyed;
            }
        };
        let mut regenerable: Vec<PathBuf> = Vec::new();
        for entry in &entries {
            if regenerable.iter().any(|whole| entry.relative.starts_with(whole)) {
                continue;
            }
            let reason = entry.directory.then(|| reason_for(&entry.relative)).flatten();
            if reason.is_some() {
                regenerable.push(entry.relative.clone());
            } else if holds_another(&entries, &entry.relative) || nodal_wrote(path, &entry.relative)
            {
                continue;
            }
            let bytes = size::measure(&path.join(&entry.relative)).bytes;
            surveyed.candidates.push(Candidate { path: entry.relative.clone(), bytes, reason });
        }
        surveyed
    }

    fn nodal_wrote(home: &Path, relative: &Path) -> bool {
        let path = home.join(relative);
        if path.is_file() {
            return files::WRITTEN.iter().any(|written| Path::new(written.path) == relative);
        }
        let Ok(entries) = std::fs::read_dir(&path) else { return false };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { return false };
            let inside = relative.join(entry.file_name());
            if kind.is_dir() {
                if !nodal_wrote(home, &inside) {
                    return false;
                }
            } else if !files::WRITTEN.iter().any(|written| Path::new(written.path) == inside) {
                return false;
            }
        }
        true
    }

    fn holds_another(entries: &[crate::git::ignored::Entry], relative: &Path) -> bool {
        entries
            .iter()
            .any(|other| other.relative != relative && other.relative.starts_with(relative))
    }

    fn reason_for(relative: &Path) -> Option<&'static str> {
        exclude::regenerable()
            .into_iter()
            .find(|row| relative.ends_with(row.path))
            .map(|row| row.reason)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::sweep;

        #[test]
        fn a_home_that_is_not_a_repository_is_a_note_and_never_a_failure() {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("target")).unwrap();
            let report = sweep(root.path());
            assert!(report.changed_nothing());
            assert_eq!(report.notes.len(), 1, "the reason is stated once");
            assert!(root.path().join("target").is_dir(), "nothing was removed on a reason it gave");
        }

        #[test]
        fn a_home_that_is_not_there_is_a_note_naming_it() {
            let root = tempfile::tempdir().unwrap();
            let missing = root.path().join("gone");
            let report = sweep(&missing);
            assert!(report.changed_nothing());
            assert!(report.notes[0].contains("gone"), "{:?}", report.notes);
        }

        #[test]
        fn a_note_says_what_was_read_and_never_what_was_pruned() {
            let root = tempfile::tempdir().unwrap();
            let report = sweep(&root.path().join("gone"));
            assert!(report.notes[0].contains("no ignored state was read"), "{:?}", report.notes);
            assert!(!report.notes[0].contains("pruned"), "{:?}", report.notes);
        }

        #[test]
        fn a_report_that_removed_nothing_says_so() {
            let report = super::Report::default();
            assert!(report.changed_nothing());
            assert!(report.describe().contains("no build output"), "{}", report.describe());
        }
    }
}

/// What a home does about content that records the path it was made at.
pub mod relocate {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use super::super::exclude;
    use crate::error::{Error, Result};

    /// What [`InvalidateCache`] is called in a report and in an event.
    pub const INVALIDATE: &str = "invalidate";

    const RECIPE_REASON: &str = "named by the project as a cache that records its own path";

    /// One cache name a relocator looks for.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Named {
        /// The path it is known by: one segment, such as `__pycache__`, or several, such as
        /// `.next/cache`. It matches a directory under the home whose path ends with it.
        pub path: PathBuf,
        /// Why a home cannot keep it, in the words a report uses.
        pub reason: String,
    }

    /// One cache a relocation removed.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Removal {
        /// Where it was, relative to the home.
        pub path: PathBuf,
        /// Why it could not be kept.
        pub reason: String,
    }

    /// What a relocation did to one home.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Report {
        /// Which relocator acted (`invalidate`).
        pub relocator: String,
        /// The path the content was made at.
        pub from: PathBuf,
        /// The path it is at now.
        pub to: PathBuf,
        /// What was removed, in the order it was found.
        pub removed: Vec<Removal>,
        /// How many directories were read to find them. The cost of the sweep, in the one
        /// unit that describes it.
        pub examined: usize,
    }

    impl Report {
        /// Whether the relocation left the home as it found it.
        #[must_use]
        pub const fn changed_nothing(&self) -> bool {
            self.removed.is_empty()
        }

        /// The relocation in words, for an event body and a log line.
        #[must_use]
        pub fn describe(&self) -> String {
            let (from, to) = (self.from.display(), self.to.display());
            if self.changed_nothing() {
                return format!(
                    "No cache in this home records the path it was made at. The content was made at {from}. The home is at {to}."
                );
            }
            let count = self.removed.len();
            let noun = if count == 1 { "cache" } else { "caches" };
            let list = self
                .removed
                .iter()
                .map(|removal| removal.path.display().to_string())
                .collect::<Vec<String>>()
                .join(", ");
            format!(
                "Removed {count} {noun} from the new home: {list}. Each one records the path it was made at. The content was made at {from}. The home is at {to}. A cache of this kind is not correct at a new path, so the home does not keep it."
            )
        }
    }

    /// Remove path-dependent caches under a cloned home and report what was removed.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct InvalidateCache {
        names: Vec<Named>,
    }

    impl InvalidateCache {
        /// Default invalidated cache list from [`super::super::exclude::invalidated`].
        #[must_use]
        pub fn default_list() -> Self {
            let named = exclude::invalidated()
                .into_iter()
                .map(|row| Named { path: PathBuf::from(row.path), reason: row.reason.to_owned() });
            Self { names: named.collect() }
        }

        /// Default list extended with normalized `base.invalidate` recipe paths.
        #[must_use]
        pub fn with_recipe(recipe: &[PathBuf]) -> Self {
            let mut list = Self::default_list();
            for path in recipe.iter().filter_map(|path| exclude::normalise(path)) {
                if !list.names.iter().any(|named| named.path == path) {
                    list.names.push(Named { path, reason: RECIPE_REASON.to_owned() });
                }
            }
            list
        }

        /// Configured cache patterns.
        #[must_use]
        pub fn names(&self) -> &[Named] {
            &self.names
        }

        /// Relocator identifier used in reports and events.
        #[must_use]
        pub const fn name(&self) -> &'static str {
            INVALIDATE
        }

        /// Walk `home` top-down and remove matching path-dependent cache directories.
        ///
        /// # Errors
        /// [`crate::Error::Io`] when a directory under `home` cannot be read or removed.
        pub fn relocate(&self, home: &Path, from_path: &Path, to_path: &Path) -> Result<Report> {
            let mut report = Report {
                relocator: self.name().to_owned(),
                from: from_path.to_path_buf(),
                to: to_path.to_path_buf(),
                removed: Vec::new(),
                examined: 0,
            };
            let mut queue = vec![PathBuf::new()];
            while let Some(directory) = queue.pop() {
                for name in directories_in(&home.join(&directory))? {
                    let relative = directory.join(name);
                    report.examined += 1;
                    if let Some(reason) = self.matched(&relative) {
                        let path = home.join(&relative);
                        std::fs::remove_dir_all(&path).map_err(Error::io(&path))?;
                        report.removed.push(Removal { path: relative, reason: reason.to_owned() });
                    } else {
                        queue.push(relative);
                    }
                }
            }
            Ok(report)
        }

        fn matched(&self, relative: &Path) -> Option<&str> {
            self.names
                .iter()
                .find(|named| relative.ends_with(&named.path))
                .map(|named| named.reason.as_str())
        }
    }

    fn directories_in(directory: &Path) -> Result<Vec<PathBuf>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(directory).map_err(Error::io(directory))? {
            let entry = entry.map_err(Error::io(directory))?;
            let kind = entry.file_type().map_err(Error::io(entry.path()))?;
            if kind.is_dir() {
                names.push(PathBuf::from(entry.file_name()));
            }
        }
        names.sort();
        Ok(names)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::{Path, PathBuf};

        use super::{INVALIDATE, InvalidateCache};

        fn home() -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            for directory in
                [".next/cache/webpack", "apps/web/.next/cache", "apps/web/.turbo", "src"]
            {
                std::fs::create_dir_all(root.path().join(directory)).unwrap();
            }
            std::fs::write(root.path().join(".next/cache/webpack/0.pack"), "/old/path").unwrap();
            std::fs::write(root.path().join("apps/web/.turbo/log"), "kept").unwrap();
            std::fs::write(root.path().join("src/main.ts"), "export {};").unwrap();
            root
        }

        fn relocate(root: &Path) -> super::Report {
            InvalidateCache::default_list()
                .relocate(root, Path::new("/base/00000001"), root)
                .unwrap()
        }

        #[test]
        fn a_cache_that_records_its_path_goes_wherever_it_sits() {
            let root = home();
            let report = relocate(root.path());
            let mut removed: Vec<PathBuf> =
                report.removed.iter().map(|removal| removal.path.clone()).collect();
            removed.sort();
            assert_eq!(removed, [PathBuf::from(".next/cache"), "apps/web/.next/cache".into()]);
            assert!(!root.path().join(".next/cache").exists());
            assert!(!root.path().join("apps/web/.next/cache").exists());
            assert_eq!(report.relocator, INVALIDATE);
        }

        #[test]
        fn a_cache_the_table_does_not_name_is_left_alone() {
            let root = home();
            relocate(root.path());
            assert!(root.path().join("apps/web/.turbo/log").is_file());
            assert!(root.path().join(".next").is_dir(), "the build output around the cache stays");
            assert!(root.path().join("src/main.ts").is_file());
        }

        #[test]
        fn a_second_sweep_finds_nothing_and_removes_nothing() {
            let root = home();
            assert_eq!(relocate(root.path()).removed.len(), 2);
            let again = relocate(root.path());
            assert!(again.changed_nothing());
            assert!(again.describe().contains("No cache"));
        }

        #[test]
        fn a_project_adds_names_of_its_own_and_repeats_none() {
            let list = InvalidateCache::with_recipe(&[
                PathBuf::from("var/pack"),
                PathBuf::from(".next/cache"),
                PathBuf::from("/etc"),
            ]);
            let paths: Vec<&Path> = list.names().iter().map(|named| named.path.as_path()).collect();
            assert!(paths.contains(&Path::new("var/pack")));
            assert_eq!(paths.iter().filter(|path| **path == Path::new(".next/cache")).count(), 1);
            assert!(!paths.contains(&Path::new("/etc")), "a path outside the tree names nothing");
        }

        #[test]
        fn a_report_says_what_went_and_where_the_content_was_made() {
            let root = home();
            let body = relocate(root.path()).describe();
            assert!(body.contains("Removed 2 caches"), "{body}");
            assert!(body.contains(".next/cache"), "{body}");
            assert!(body.contains("/base/00000001"), "{body}");
        }

        #[test]
        fn a_link_to_a_cache_outside_the_home_is_not_followed() {
            let outside = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(outside.path().join(".next/cache")).unwrap();
            let root = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.path().join("linked")).unwrap();
            let report = relocate(root.path());
            assert!(report.changed_nothing());
            assert!(outside.path().join(".next/cache").is_dir());
        }
    }
}

/// The one rule an exclusion list may not break: a copy never drops a tracked path.
pub mod tracked {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use super::super::exclude::{Excluded, Excludes, Origin, reason_for};
    use crate::git::Git;
    use crate::{Error, Result};

    const REVISION: &str = "HEAD";

    const LITERAL: &str = ":(literal)";

    /// A default row a copy kept because the source tree tracks what it names.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Kept {
        /// The path the row names.
        pub path: PathBuf,
        /// Why the default list holds the row, in the words the table uses.
        pub reason: String,
    }

    impl std::fmt::Display for Kept {
        fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                out,
                "{path} is excluded by default ({reason}), but the commit tracks it, so the copy keeps it",
                path = self.path.display(),
                reason = self.reason
            )
        }
    }

    /// Every row of `excludes` that `rev` tracks in `git`, in the order the list holds them.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when an excluded path is not UTF-8, [`Error::Git`] when
    /// `git ls-tree` failed for a reason other than an unknown revision, [`Error::GitParse`]
    /// on an unreadable record.
    pub fn tracked(git: &Git, rev: &str, excludes: &Excludes) -> Result<Vec<Excluded>> {
        if excludes.is_empty() || git.rev_parse_opt(rev)?.is_none() {
            return Ok(Vec::new());
        }
        let mut pathspecs = Vec::with_capacity(excludes.rows().len());
        for row in excludes.rows() {
            let text = row.path.to_str().ok_or_else(|| Error::InvalidValue {
                kind: "excluded path",
                value: row.path.to_string_lossy().into_owned(),
            })?;
            pathspecs.push(format!("{LITERAL}{text}"));
        }
        let borrowed: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
        let entries = git.ls_tree(rev, false, &borrowed)?;
        Ok(excludes
            .rows()
            .iter()
            .filter(|row| entries.iter().any(|entry| entry.path.starts_with(&row.path)))
            .cloned()
            .collect())
    }

    /// Settle `excludes` against what `source` tracks, before a copy is made from it.
    ///
    /// # Errors
    /// [`Error::ExcludesTrackedPath`] naming every path a recipe row would drop; otherwise
    /// as [`tracked`].
    pub fn enforce(source: &Path, excludes: &mut Excludes) -> Result<Vec<Kept>> {
        let Ok(git) = Git::open(source) else {
            return Ok(Vec::new());
        };
        let rows = tracked(&git, REVISION, excludes)?;
        let asked_for: Vec<PathBuf> = rows
            .iter()
            .filter(|row| row.origin == Origin::Recipe)
            .map(|row| row.path.clone())
            .collect();
        if !asked_for.is_empty() {
            return Err(Error::ExcludesTrackedPath {
                source_tree: source.to_owned(),
                paths: asked_for,
            });
        }
        let mut kept = Vec::with_capacity(rows.len());
        for row in rows {
            excludes.keep(&row.path);
            let reason = reason_for(&row.path).unwrap_or("a default row of the exclusion table");
            kept.push(Kept { path: row.path, reason: String::from(reason) });
        }
        Ok(kept)
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::{Path, PathBuf};
        use std::process::Command;

        use super::{Excludes, Origin, enforce, tracked};
        use crate::Error;
        use crate::git::Git;

        fn repository(paths: &[&str]) -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            run(root.path(), &["init", "--quiet", "."]);
            for path in paths {
                let file = root.path().join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, "content\n").unwrap();
            }
            run(root.path(), &["add", "--all"]);
            run(
                root.path(),
                &[
                    "-c",
                    "user.email=t@example.invalid",
                    "-c",
                    "user.name=test",
                    "commit",
                    "--quiet",
                    "--message=fixture",
                ],
            );
            root
        }

        fn run(dir: &Path, args: &[&str]) {
            let status = Command::new("git").arg("-C").arg(dir).args(args).status().unwrap();
            assert!(status.success(), "git {args:?} failed");
        }

        #[test]
        fn a_tracked_directory_in_the_list_is_named() {
            let root = repository(&["src/main.rs", "test-results/report.xml"]);
            let git = Git::open(root.path()).unwrap();
            let list = Excludes::default_list();
            let rows = tracked(&git, "HEAD", &list).unwrap();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0].path, PathBuf::from("test-results"));
            assert_eq!(rows[0].origin, Origin::Default);
        }

        #[test]
        fn a_directory_the_commit_does_not_hold_is_not_named() {
            let root = repository(&["src/main.rs"]);
            std::fs::create_dir_all(root.path().join("test-results")).unwrap();
            let git = Git::open(root.path()).unwrap();
            assert_eq!(tracked(&git, "HEAD", &Excludes::default_list()).unwrap(), []);
            let mut list = Excludes::default_list();
            assert_eq!(enforce(root.path(), &mut list).unwrap(), []);
            assert!(list.excludes(Path::new("test-results")), "the row is still on the list");
        }

        #[test]
        fn every_tracked_default_row_yields_and_is_named_in_the_notes() {
            let root = repository(&["coverage/index.html", "test-results/report.xml"]);
            let mut list = Excludes::default_list();
            let kept = enforce(root.path(), &mut list).unwrap();

            let paths: Vec<&Path> = kept.iter().map(|one| one.path.as_path()).collect();
            assert_eq!(paths, [Path::new("test-results"), Path::new("coverage")]);
            assert!(
                !list.excludes(Path::new("coverage/index.html")),
                "a yielded row still excludes"
            );
            assert!(!list.excludes(Path::new("test-results/report.xml")), "so does the other one");
            assert!(list.excludes(Path::new(".nodal")), "the rest of the table was dropped");

            let note = kept[0].to_string();
            assert!(note.contains("test-results"), "the note does not name the row: {note}");
            assert!(
                note.contains("output of a run that did not happen here"),
                "the note does not say why the row is on the list: {note}"
            );
        }

        #[test]
        fn a_recipe_row_is_refused_and_the_message_names_every_tracked_path() {
            let root = repository(&["coverage/index.html", "var/run/app.sock"]);
            let mut list = Excludes::with_recipe(&[PathBuf::from("var/run")]);
            let refused = enforce(root.path(), &mut list).unwrap_err();
            let Error::ExcludesTrackedPath { paths, .. } = &refused else {
                panic!("a tracked exclude was not refused: {refused}");
            };
            assert_eq!(paths, &[PathBuf::from("var/run")], "a default row was named in a refusal");
            let message = refused.to_string();
            assert!(message.contains("var/run"), "{message}");
        }

        #[test]
        fn a_default_row_the_recipe_repeats_is_the_project_own_and_is_refused() {
            let root = repository(&["coverage/index.html"]);
            let mut list = Excludes::with_recipe(&[PathBuf::from("coverage")]);
            let refused = enforce(root.path(), &mut list).unwrap_err();
            assert!(matches!(refused, Error::ExcludesTrackedPath { .. }), "{refused}");
        }

        #[test]
        fn a_directory_that_is_not_a_repository_tracks_nothing() {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("test-results")).unwrap();
            assert_eq!(enforce(root.path(), &mut Excludes::default_list()).unwrap(), []);
        }

        #[test]
        fn a_repository_with_no_commit_tracks_nothing() {
            let root = tempfile::tempdir().unwrap();
            run(root.path(), &["init", "--quiet", "."]);
            assert_eq!(enforce(root.path(), &mut Excludes::default_list()).unwrap(), []);
        }
    }
}
