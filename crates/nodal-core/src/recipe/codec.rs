//! Consolidated submodules for `crates/nodal-core/src/recipe`.

/// Which lines of a file a rewrite changes.
pub mod change {
    use serde::{Deserialize, Serialize};

    /// Whether a line leaves the file or arrives in it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Edit {
        /// The old file held this line and the new one does not.
        Removed,
        /// The new file holds this line and the old one did not.
        Added,
    }

    impl Edit {
        /// The mark a report prints this edit with, which is the one `diff` prints.
        #[must_use]
        pub const fn mark(self) -> char {
            match self {
                Self::Removed => '-',
                Self::Added => '+',
            }
        }
    }

    /// One line that a rewrite changes.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Change {
        /// Whether the line leaves or arrives.
        pub edit: Edit,
        /// Its line number, counted from one, in the file it belongs to: the old file for a
        /// removal and the new file for an addition.
        pub at: usize,
        /// The line itself, without its terminator.
        pub text: String,
    }

    /// Every line `before` holds that `after` does not, and every line `after` holds that
    /// `before` did not, in the order a reader reads them.
    #[must_use]
    pub fn lines(before: &str, after: &str) -> Vec<Change> {
        let old: Vec<&str> = before.lines().collect();
        let new: Vec<&str> = after.lines().collect();
        let common = common_table(&old, &new);
        walk(&old, &new, &common)
    }

    fn common_table(old: &[&str], new: &[&str]) -> Vec<Vec<usize>> {
        let mut table = vec![vec![0; new.len() + 1]; old.len() + 1];
        for i in (0..old.len()).rev() {
            for j in (0..new.len()).rev() {
                table[i][j] = if old[i] == new[j] {
                    table[i + 1][j + 1] + 1
                } else {
                    table[i + 1][j].max(table[i][j + 1])
                };
            }
        }
        table
    }

    fn walk(old: &[&str], new: &[&str], common: &[Vec<usize>]) -> Vec<Change> {
        let (mut i, mut j, mut changes) = (0, 0, Vec::new());
        while i < old.len() || j < new.len() {
            if i < old.len() && j < new.len() && old[i] == new[j] {
                i += 1;
                j += 1;
            } else if j == new.len() || (i < old.len() && common[i + 1][j] >= common[i][j + 1]) {
                changes.push(Change { edit: Edit::Removed, at: i + 1, text: old[i].to_owned() });
                i += 1;
            } else {
                changes.push(Change { edit: Edit::Added, at: j + 1, text: new[j].to_owned() });
                j += 1;
            }
        }
        changes
    }

    #[cfg(test)]
    mod tests {
        use super::{Edit, lines};

        #[test]
        fn two_texts_that_hold_the_same_lines_change_nothing() {
            assert_eq!(lines("a\nb\nc\n", "a\nb\nc\n"), []);
            assert_eq!(lines("", ""), []);
        }

        #[test]
        fn a_line_inserted_at_the_top_is_one_change_and_not_a_whole_file() {
            let changed = lines("a\nb\n", "new\na\nb\n");
            assert_eq!(changed.len(), 1, "{changed:?}");
            assert_eq!(changed[0].edit, Edit::Added);
            assert_eq!(changed[0].at, 1);
            assert_eq!(changed[0].text, "new");
        }

        #[test]
        fn a_comment_a_person_wrote_is_named_where_a_rewrite_drops_it() {
            let before = "# ours: the staging copy needs this\nbackend = \"native\"\n";
            let after = "# written by nodal init\nbackend = \"native\"\n";
            let changed = lines(before, after);
            assert_eq!(changed.len(), 2, "{changed:?}");
            assert_eq!(changed[0].edit, Edit::Removed);
            assert_eq!(changed[0].text, "# ours: the staging copy needs this");
            assert_eq!(changed[1].edit, Edit::Added);
            assert_eq!(changed[1].text, "# written by nodal init");
        }

        #[test]
        fn a_line_number_counts_from_one_in_the_file_the_line_belongs_to() {
            let changed = lines("a\nb\nc\n", "a\nc\n");
            assert_eq!(changed.len(), 1, "{changed:?}");
            assert_eq!(changed[0].edit, Edit::Removed);
            assert_eq!(changed[0].at, 2, "b is the second line of the old file");
        }

        #[test]
        fn a_removal_is_read_before_the_addition_that_replaces_it() {
            let changed = lines("keep\nold\n", "keep\nnew\n");
            let marks: Vec<char> = changed.iter().map(|change| change.edit.mark()).collect();
            assert_eq!(marks, ['-', '+'], "{changed:?}");
        }

        #[test]
        fn a_section_appended_whose_lines_the_file_already_holds_is_reported_as_added() {
            let before = "[env]\nrequired_local = []\n";
            let after = "[env]\nrequired_local = []\n[env]\nrequired_local = []\n";
            let changed = lines(before, after);

            assert_eq!(changed.len(), 2, "both lines of the second section: {changed:?}");
            assert!(changed.iter().all(|change| change.edit == Edit::Added), "{changed:?}");
            assert_eq!(changed[0].text, "[env]");
            assert_eq!(changed[1].text, "required_local = []");
            assert_eq!((changed[0].at, changed[1].at), (3, 4), "at their place in the new file");
        }

        #[test]
        fn a_key_that_only_moved_is_reported_as_a_removal_and_an_addition() {
            let before = "[commands]\nbuild = \"cargo build\"\ntest = \"cargo test\"\n";
            let after = "[commands]\ntest = \"cargo test\"\nbuild = \"cargo build\"\n";
            let changed = lines(before, after);

            assert_eq!(changed.len(), 2, "{changed:?}");
            assert_eq!(changed[0].edit, Edit::Removed);
            assert_eq!((changed[0].text.as_str(), changed[0].at), ("build = \"cargo build\"", 2));
            assert_eq!(changed[1].edit, Edit::Added);
            assert_eq!((changed[1].text.as_str(), changed[1].at), ("build = \"cargo build\"", 3));
        }

        #[test]
        fn a_file_written_where_there_was_none_is_every_line_added() {
            let changed = lines("", "a\nb\n");
            assert_eq!(changed.len(), 2);
            assert!(changed.iter().all(|change| change.edit == Edit::Added));
        }
    }
}

/// Gaps: the lines inference cannot write, stated as questions.
pub mod gap {
    use serde::{Deserialize, Serialize};

    use crate::model::recipe::Recipe;

    /// The key a gap is about. One variant per question inference can be left with.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum GapKey {
        /// No toolchain pin file and no `engines` field.
        Toolchain,
        /// No migrations directory was recognised.
        Db,
        /// Which services are shared between units and which are per-unit.
        Services,
        /// Which declared environment names local development actually needs.
        EnvRequiredLocal,
    }

    const QUESTIONS: &[(GapKey, &str, &str)] = &[
        (
            GapKey::Toolchain,
            "toolchain",
            "which tool versions this project needs; no pin file and no engines field to read",
        ),
        (
            GapKey::Db,
            "db.migrations_dir",
            "where the migrations live, and the command that applies them",
        ),
        (
            GapKey::Services,
            "services",
            "which services are shared between units and which each unit needs its own copy of",
        ),
        (
            GapKey::EnvRequiredLocal,
            "env.required_local",
            "which declared environment names local development needs; the declared file is a \
             superset of what a working copy uses",
        ),
    ];

    impl GapKey {
        /// The `nodal.toml` key that answers this gap.
        #[must_use]
        pub fn toml_key(self) -> &'static str {
            Self::row(self).1
        }

        /// The question, in the words `nodal init` writes into the file.
        #[must_use]
        pub fn question(self) -> &'static str {
            Self::row(self).2
        }

        /// Whether `recipe` answers this gap, so that it is no longer one.
        #[must_use]
        pub fn is_answered_by(self, recipe: &Recipe) -> bool {
            match self {
                Self::Toolchain => !recipe.toolchain.is_empty(),
                Self::Db => recipe.db.migrations_dir.is_some(),
                Self::Services => {
                    !recipe.services.shared.is_empty() || !recipe.services.per_unit.is_empty()
                }
                Self::EnvRequiredLocal => !recipe.env.required_local.is_empty(),
            }
        }

        fn row(self) -> &'static (GapKey, &'static str, &'static str) {
            QUESTIONS.iter().find(|row| row.0 == self).unwrap_or(&QUESTIONS[0])
        }
    }

    /// One thing a person still has to say, and what is known about it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Gap {
        /// Which key is unanswered.
        pub key: GapKey,
        /// What is known that narrows the question, for example how many names were
        /// declared. Written as a second comment line.
        pub note: Option<String>,
        /// Values a person is choosing among, when inference can list them.
        pub candidates: Vec<String>,
    }

    impl Gap {
        /// A gap with nothing known beyond the question itself.
        #[must_use]
        pub fn new(key: GapKey) -> Self {
            Self { key, note: None, candidates: Vec::new() }
        }

        /// Add the sentence that narrows the question.
        #[must_use]
        pub fn note(mut self, note: impl Into<String>) -> Self {
            self.note = Some(note.into());
            self
        }

        /// Add the values a person is choosing among.
        #[must_use]
        pub fn candidates(mut self, candidates: Vec<String>) -> Self {
            self.candidates = candidates;
            self
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{GapKey, QUESTIONS};
        use crate::model::recipe::Recipe;

        const KEYS: &[GapKey] =
            &[GapKey::Toolchain, GapKey::Db, GapKey::Services, GapKey::EnvRequiredLocal];

        #[test]
        fn every_key_has_a_question() {
            for key in KEYS {
                assert!(QUESTIONS.iter().any(|row| row.0 == *key), "{key:?} is not in the table");
                assert_ne!(key.question(), "");
                assert_ne!(key.toml_key(), "");
            }
            assert_eq!(QUESTIONS.len(), KEYS.len());
        }

        #[test]
        fn an_empty_recipe_answers_nothing() {
            let recipe = Recipe::default();
            for key in KEYS {
                assert!(!key.is_answered_by(&recipe), "{key:?}");
            }
        }
    }
}

/// Precedence: an explicit `nodal.toml` beats what inference proposed.
pub mod merge {
    use std::collections::BTreeMap;

    use crate::model::recipe::{
        BaseSpec, Commands, Db, Env, Hooks, LockPolicy, Recipe, Reclaim, Services, Sync,
    };

    /// Combine two values of one shape, keeping whatever the higher-precedence side set.
    pub trait Merge: Sized {
        /// Merge `self` (higher precedence) over `lower`.
        #[must_use]
        fn merge(self, lower: Self) -> Self;
    }

    impl<T> Merge for Option<T> {
        fn merge(self, lower: Self) -> Self {
            self.or(lower)
        }
    }

    impl<T> Merge for Vec<T> {
        fn merge(self, lower: Self) -> Self {
            if self.is_empty() { lower } else { self }
        }
    }

    impl<K: Ord, V> Merge for BTreeMap<K, V> {
        fn merge(self, lower: Self) -> Self {
            if self.is_empty() { lower } else { self }
        }
    }

    /// Implement [`Merge`] for a struct by naming every one of its fields.
    macro_rules! merge_fields {
        ($type:ty { $($field:ident),+ $(,)? }) => {
            impl Merge for $type {
                fn merge(self, lower: Self) -> Self {
                    Self { $($field: Merge::merge(self.$field, lower.$field)),+ }
                }
            }
        };
    }

    merge_fields!(Commands { dev, build, test, lint, typecheck, migrate, seed, reset });
    merge_fields!(Db { kind, tool, migrations_dir, url_var, fixed_ports });
    merge_fields!(Services { shared, per_unit });
    merge_fields!(Env { required_local, generated, secrets, stand_in });
    merge_fields!(BaseSpec { exclude, invalidate });
    merge_fields!(Hooks { pre_new, post_new, pre_merge, post_merge, pre_reclaim, post_reclaim });
    merge_fields!(Sync { auto_irreversible });
    merge_fields!(Reclaim { trash_retention });
    merge_fields!(LockPolicy { idle_hours });
    merge_fields!(Recipe {
        backend,
        package_manager,
        package_manager_pin,
        monorepo,
        task_cache,
        dockerfile,
        compose,
        toolchain,
        commands,
        db,
        services,
        env,
        base,
        hooks,
        sync,
        reclaim,
        lock,
    });

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::Merge;
        use crate::model::recipe::{CommandLine, PackageManager, Recipe};

        fn line(text: &str) -> CommandLine {
            CommandLine::parse(text).unwrap()
        }

        #[test]
        fn explicit_beats_inferred_key_by_key() {
            let mut explicit = Recipe::default();
            explicit.commands.test = Some(line("cargo test"));
            let mut inferred = Recipe::default();
            inferred.commands.test = Some(line("pnpm run test"));
            inferred.commands.dev = Some(line("pnpm run dev"));
            inferred.package_manager = vec![PackageManager::Pnpm];

            let merged = explicit.merge(inferred);
            assert_eq!(merged.commands.test, Some(line("cargo test")));
            assert_eq!(merged.commands.dev, Some(line("pnpm run dev")));
            assert_eq!(merged.package_manager, [PackageManager::Pnpm]);
        }

        #[test]
        fn a_written_list_replaces_the_inferred_one_rather_than_adding_to_it() {
            let mut explicit = Recipe::default();
            explicit.base.exclude = vec![".next".into()];
            let mut inferred = Recipe::default();
            inferred.base.exclude = vec!["coverage".into(), "test-results".into()];

            let merged = explicit.merge(inferred);
            assert_eq!(merged.base.exclude, vec![std::path::PathBuf::from(".next")]);
        }

        #[test]
        fn merging_into_nothing_is_the_inferred_recipe() {
            let mut inferred = Recipe::default();
            inferred.commands.build = Some(line("pnpm run build"));
            assert_eq!(Recipe::default().merge(inferred.clone()), inferred);
        }
    }
}

/// Read a `nodal.toml` that a person wrote.
pub mod parse {
    use std::path::Path;

    use crate::error::{Error, Result};
    use crate::model::recipe::Recipe;

    /// Parse the text of a recipe file. `path` is carried only so a failure names the file.
    ///
    /// # Errors
    /// [`Error::Recipe`] if the text is not TOML, sets a key the recipe does not have, or
    /// gives a value a shape its type rejects.
    pub fn parse(text: &str, path: impl AsRef<Path>) -> Result<Recipe> {
        toml::from_str(text).map_err(|source| Error::Recipe {
            path: path.as_ref().to_path_buf(),
            source: Box::new(source),
        })
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::parse;
        use crate::model::recipe::{Backend, PackageManager};

        #[test]
        fn reads_the_keys_it_is_given_and_leaves_the_rest_unset() {
            let recipe =
                parse("package_manager = \"pnpm\"\n[commands]\ntest = \"just test\"\n", "x")
                    .unwrap();
            assert_eq!(recipe.package_manager, [PackageManager::Pnpm]);
            assert_eq!(
                recipe.commands.test.as_ref().map(ToString::to_string),
                Some("just test".into())
            );
            assert_eq!(recipe.backend, None);
            assert_eq!(recipe.backend(), Backend::Native);
        }

        #[test]
        fn the_package_manager_key_is_read_as_one_manager_or_as_several() {
            let one = parse("package_manager = \"pnpm\"\n", "x").unwrap();
            assert_eq!(one.package_manager, [PackageManager::Pnpm]);
            assert_eq!(one.package_manager.first().copied(), Some(PackageManager::Pnpm));

            let many = parse("package_manager = [\"cargo\", \"pnpm\", \"uv\"]\n", "x").unwrap();
            assert_eq!(
                many.package_manager,
                [PackageManager::Cargo, PackageManager::Pnpm, PackageManager::Uv]
            );
            assert_eq!(many.package_manager.first().copied(), Some(PackageManager::Cargo));
            assert_eq!(many.script_manager(), Some(PackageManager::Pnpm));
        }

        #[test]
        fn a_package_manager_nodal_does_not_know_is_named_with_the_words_that_are_accepted() {
            let Err(refused) = parse("package_manager = [\"npm\", \"cargo\", \"gradle\"]\n", "x")
            else {
                panic!("gradle is not a package manager Nodal knows")
            };
            let said = refused.to_string();
            assert!(said.contains("package_manager"), "the key is not named: {said}");
            assert!(said.contains("gradle"), "the value that was refused is not named: {said}");
            for accepted in ["npm", "pnpm", "yarn", "bun", "cargo", "uv", "poetry", "pip"] {
                assert!(said.contains(accepted), "{accepted} is not offered: {said}");
            }
            assert!(!said.contains("OneOrMany"), "the reader's own type is named: {said}");
            assert!(!said.contains("untagged"), "the reader's own shape is named: {said}");
        }

        #[test]
        fn one_package_manager_nodal_does_not_know_fails_the_same_way() {
            let Err(refused) = parse("package_manager = \"gradle\"\n", "x") else {
                panic!("gradle is not a package manager Nodal knows")
            };
            let said = refused.to_string();
            assert!(said.contains("gradle"), "{said}");
            assert!(said.contains("poetry"), "{said}");
        }

        #[test]
        fn an_unknown_key_is_an_error_rather_than_a_silent_drop() {
            assert!(parse("packagemanager = \"pnpm\"\n", "x").is_err());
        }

        #[test]
        fn a_value_of_the_wrong_shape_is_rejected_where_it_enters() {
            assert!(parse("[env]\nsecrets = [\"lower_case\"]\n", "x").is_err());
        }
    }
}

/// Write a recipe out as the `nodal.toml` a person will edit.
pub mod render {
    use std::fmt::Write as _;

    use serde::Serialize;

    use crate::model::lock::DEFAULT_IDLE_HOURS;
    use crate::model::recipe::{DEFAULT_TRASH_RETENTION_DAYS, Recipe};
    use crate::recipe::gap::Gap;

    const HEADER: &str = "\
    # nodal.toml — what this project needs to be a working copy.
    #
    # Written by `nodal init` from the project's own files. Lines marked GAP are the ones
    # it could not read anywhere: answer those. Everything else is a confirmation, so
    # correct what is wrong and leave what is right.
    ";

    /// Render `recipe` with `gaps` written above the keys they are about.
    #[must_use]
    pub fn render(recipe: &Recipe, gaps: &[Gap]) -> String {
        let mut out = String::from(HEADER);
        top_level(&mut out, recipe);
        toolchain(&mut out, recipe, gaps);
        commands(&mut out, recipe);
        db(&mut out, recipe, gaps);
        services(&mut out, recipe, gaps);
        env(&mut out, recipe, gaps);
        base(&mut out, recipe);
        policy(&mut out, recipe);
        out
    }

    fn top_level(out: &mut String, recipe: &Recipe) {
        out.push('\n');
        key_enum(out, "backend", &recipe.backend());
        if !recipe.package_manager.is_empty() {
            key_strings(
                out,
                "package_manager",
                recipe
                    .package_manager
                    .iter()
                    .filter_map(token::<crate::model::recipe::PackageManager>),
            );
        }
        if let Some(pin) = &recipe.package_manager_pin {
            key_string(out, "package_manager_pin", pin.as_str());
        }
        key_bool(out, "monorepo", recipe.monorepo());
        if let Some(cache) = recipe.task_cache {
            key_enum(out, "task_cache", &cache);
        }
        if let Some(dockerfile) = &recipe.dockerfile {
            key_string(out, "dockerfile", &dockerfile.display().to_string());
        }
        if !recipe.compose.is_empty() {
            key_paths(out, "compose", &recipe.compose);
        }
    }

    fn toolchain(out: &mut String, recipe: &Recipe, gaps: &[Gap]) {
        section(out, "toolchain");
        write_gaps(out, gaps, "toolchain");
        for (tool, version) in &recipe.toolchain {
            key_string(out, tool.as_str(), version.as_str());
        }
    }

    fn commands(out: &mut String, recipe: &Recipe) {
        let table = [
            ("dev", &recipe.commands.dev),
            ("build", &recipe.commands.build),
            ("test", &recipe.commands.test),
            ("lint", &recipe.commands.lint),
            ("typecheck", &recipe.commands.typecheck),
            ("migrate", &recipe.commands.migrate),
            ("seed", &recipe.commands.seed),
            ("reset", &recipe.commands.reset),
        ];
        section(out, "commands");
        for (name, line) in table {
            if let Some(line) = line {
                key_string(out, name, line.as_str());
            }
        }
    }

    fn db(out: &mut String, recipe: &Recipe, gaps: &[Gap]) {
        section(out, "db");
        write_gaps(out, gaps, "db.migrations_dir");
        if let Some(kind) = recipe.db.kind {
            key_enum(out, "kind", &kind);
        }
        if let Some(tool) = recipe.db.tool {
            key_enum(out, "tool", &tool);
        }
        if let Some(directory) = &recipe.db.migrations_dir {
            key_string(out, "migrations_dir", &directory.display().to_string());
        }
        if !recipe.db.url_var.is_empty() {
            key_strings(out, "url_var", recipe.db.url_var.iter().map(ToString::to_string));
        }
        if recipe.db.fixed_ports.is_empty() {
            return;
        }
        section(out, "db.fixed_ports");
        for (name, port) in &recipe.db.fixed_ports {
            let _ = writeln!(out, "{} = {port}", quote_key(name.as_str()));
        }
    }

    fn services(out: &mut String, recipe: &Recipe, gaps: &[Gap]) {
        section(out, "services");
        write_gaps(out, gaps, "services");
        key_strings(out, "shared", recipe.services.shared.iter().map(ToString::to_string));
        key_strings(out, "per_unit", recipe.services.per_unit.iter().map(ToString::to_string));
    }

    fn env(out: &mut String, recipe: &Recipe, gaps: &[Gap]) {
        section(out, "env");
        write_gaps(out, gaps, "env.required_local");
        key_strings(
            out,
            "required_local",
            recipe.env.required_local.iter().map(ToString::to_string),
        );
        key_strings(out, "generated", recipe.env.generated.iter().map(ToString::to_string));
        key_strings(out, "secrets", recipe.env.secrets.iter().map(ToString::to_string));
    }

    fn base(out: &mut String, recipe: &Recipe) {
        section(out, "base");
        out.push_str("# Paths no unit home receives. Regenerated output belongs here.\n");
        key_paths(out, "exclude", &recipe.base.exclude);
        out.push_str(
            "# Paths a home removes because their content records the path it was made at.\n",
        );
        key_paths(out, "invalidate", &recipe.base.invalidate);
    }

    fn policy(out: &mut String, recipe: &Recipe) {
        let hooks = [
            ("pre_new", &recipe.hooks.pre_new),
            ("post_new", &recipe.hooks.post_new),
            ("pre_merge", &recipe.hooks.pre_merge),
            ("post_merge", &recipe.hooks.post_merge),
            ("pre_reclaim", &recipe.hooks.pre_reclaim),
            ("post_reclaim", &recipe.hooks.post_reclaim),
        ];
        section(out, "hooks");
        out.push_str("# Run around a lifecycle operation, with the NODAL_* variables set and\n");
        out.push_str(
            "# {branch}, {repo_root}, {unit_path}, {hash_port} and {sanitize} filled in.\n",
        );
        for (name, line) in hooks {
            match line {
                Some(line) => key_string(out, name, line.as_str()),
                None => {
                    let _ = writeln!(out, "# {name} = \"\"");
                }
            }
        }

        section(out, "sync");
        match recipe.sync.auto_irreversible {
            Some(value) => key_bool(out, "auto_irreversible", value),
            None => out.push_str("# auto_irreversible = false\n"),
        }

        section(out, "reclaim");
        match recipe.reclaim.trash_retention {
            Some(days) => {
                let _ = writeln!(out, "trash_retention = {days}");
            }
            None => {
                let _ = writeln!(out, "# trash_retention = {DEFAULT_TRASH_RETENTION_DAYS}");
            }
        }

        section(out, "lock");
        match recipe.lock.idle_hours {
            Some(hours) => {
                let _ = writeln!(out, "idle_hours = {hours}");
            }
            None => {
                let _ = writeln!(out, "# idle_hours = {DEFAULT_IDLE_HOURS}");
            }
        }
    }

    fn write_gaps(out: &mut String, gaps: &[Gap], key: &str) {
        for gap in gaps.iter().filter(|gap| gap.key.toml_key() == key) {
            let _ = writeln!(out, "# GAP: {}", gap.key.question());
            if let Some(note) = &gap.note {
                let _ = writeln!(out, "# {note}.");
            }
            for candidate in &gap.candidates {
                let _ = writeln!(out, "#   {candidate}");
            }
        }
    }

    fn section(out: &mut String, name: &str) {
        let _ = writeln!(out, "\n[{name}]");
    }

    fn key_string(out: &mut String, key: &str, value: &str) {
        let _ = writeln!(out, "{} = {}", quote_key(key), quote(value));
    }

    fn key_bool(out: &mut String, key: &str, value: bool) {
        let _ = writeln!(out, "{key} = {value}");
    }

    fn key_enum<T: Serialize>(out: &mut String, key: &str, value: &T) {
        if let Some(text) = token(value) {
            key_string(out, key, &text);
        }
    }

    fn key_paths(out: &mut String, key: &str, paths: &[std::path::PathBuf]) {
        key_strings(out, key, paths.iter().map(|path| path.display().to_string()));
    }

    fn key_strings(out: &mut String, key: &str, values: impl Iterator<Item = String>) {
        let items: Vec<String> = values.map(|value| quote(&value)).collect();
        if items.len() > 3 {
            let _ = writeln!(out, "{key} = [\n  {}\n]", items.join(",\n  "));
        } else {
            let _ = writeln!(out, "{key} = [{}]", items.join(", "));
        }
    }

    fn token<T: Serialize>(value: &T) -> Option<String> {
        match serde_json::to_value(value) {
            Ok(serde_json::Value::String(text)) => Some(text),
            _ => None,
        }
    }

    fn quote(value: &str) -> String {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('"');
        for character in value.chars() {
            match character {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                other if (other as u32) < 0x20 || other as u32 == 0x7f => {
                    let _ = write!(out, "\\u{:04X}", other as u32);
                }
                other => out.push(other),
            }
        }
        out.push('"');
        out
    }

    fn quote_key(key: &str) -> String {
        let bare = !key.is_empty()
            && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if bare { key.to_owned() } else { quote(key) }
    }
}
