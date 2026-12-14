//! Consolidated submodules for `crates/nodal-core/src/substrate`.

/// Where a build writes, read from what the project states and never from a guess.
pub mod build_output {
    use std::path::Path;

    use crate::model::recipe::{PackageManager, Recipe, TaskCache};
    use crate::recipe::infer::Project;

    const OUTPUT_FLAGS: &[&str] =
        &["--outDir", "--out-dir", "--outdir", "--output", "--output-path", "--dist-dir", "-o"];

    const TOOL_DEFAULTS: &[(&str, &str)] = &[
        ("next", ".next"),
        ("nuxt", ".output"),
        ("vite", "dist"),
        ("webpack", "dist"),
        ("parcel", "dist"),
        ("tsup", "dist"),
        ("astro", "dist"),
        ("react-scripts", "build"),
    ];

    const BARE_NAMES: &[&str] = &["dist", "out", ".next", ".output"];

    const PATH_ONLY_NAMES: &[&str] = &["build"];

    /// The directory the build of `recipe` writes under `tree`, when it names one.
    #[must_use]
    pub fn named(recipe: &Recipe, tree: &Path, command: &[&str]) -> Option<String> {
        if let Some(directory) = in_words(command) {
            return Some(directory);
        }
        if let Some(body) = script_body(tree, command) {
            let words: Vec<&str> = body.split_whitespace().collect();
            if let Some(directory) = in_words(&words) {
                return Some(directory);
            }
        }
        recipe.task_cache.and_then(|cache| cache_output(cache, tree))
    }

    fn in_words(words: &[&str]) -> Option<String> {
        let mut previous: Option<&str> = None;
        for word in words {
            if previous.is_some_and(|flag| OUTPUT_FLAGS.contains(&flag)) {
                return Some(as_directory(word));
            }
            if let Some((flag, value)) = word.split_once('=')
                && OUTPUT_FLAGS.contains(&flag)
            {
                return Some(as_directory(value));
            }
            if let Some(directory) = path_word(word) {
                return Some(directory);
            }
            previous = Some(word);
        }
        words.iter().find_map(|word| {
            TOOL_DEFAULTS.iter().find(|(tool, _)| tool == word).map(|(_, dir)| (*dir).to_owned())
        })
    }

    fn path_word(word: &str) -> Option<String> {
        let written_as_path = word.starts_with("./") || word.ends_with('/');
        let name = as_directory(word);
        if BARE_NAMES.contains(&name.as_str())
            || (written_as_path && PATH_ONLY_NAMES.contains(&name.as_str()))
        {
            return Some(name);
        }
        None
    }

    fn as_directory(word: &str) -> String {
        word.trim_start_matches("./").trim_end_matches('/').to_owned()
    }

    fn script_body(tree: &Path, command: &[&str]) -> Option<String> {
        let (program, rest) = command.split_first()?;
        [PackageManager::Npm, PackageManager::Pnpm, PackageManager::Yarn, PackageManager::Bun]
            .into_iter()
            .find(|manager| manager.program() == *program)?;
        let script = rest.iter().find(|word| *word != &"run" && !word.starts_with('-'))?;
        Project::open(tree).scripts().remove(*script)
    }

    fn cache_output(cache: TaskCache, tree: &Path) -> Option<String> {
        let (file, keys): (&str, &[&[&str]]) = match cache {
            TaskCache::Turborepo => {
                ("turbo.json", &[&["tasks", "build", "outputs"], &["pipeline", "build", "outputs"]])
            }
            TaskCache::Nx => ("nx.json", &[&["targetDefaults", "build", "outputs"]]),
        };
        let json = Project::open(tree).read_json(file)?;
        let outputs = keys.iter().find_map(|path| {
            path.iter().try_fold(&json, |value, key| value.get(key))?.as_array()
        })?;
        outputs.iter().filter_map(serde_json::Value::as_str).find_map(first_segment)
    }

    fn first_segment(glob: &str) -> Option<String> {
        if glob.starts_with('!') {
            return None;
        }
        let path = glob.trim_start_matches("{projectRoot}/").trim_start_matches("./");
        let segment = path
            .split('/')
            .next()
            .filter(|segment| !segment.is_empty() && !segment.contains('*'))?;
        Some(segment.to_owned())
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;

        use super::named;
        use crate::model::recipe::{Recipe, TaskCache};

        fn words(line: &str) -> Vec<&str> {
            line.split_whitespace().collect()
        }

        fn of(line: &str) -> Option<String> {
            named(&Recipe::default(), Path::new("/nonexistent"), &words(line))
        }

        fn with_cache(cache: TaskCache) -> Recipe {
            Recipe { task_cache: Some(cache), ..Recipe::default() }
        }

        #[test]
        fn an_output_flag_names_the_directory_after_it_or_after_the_equals() {
            assert_eq!(of("tsc --outDir out").as_deref(), Some("out"));
            assert_eq!(of("tsc --outDir=lib/").as_deref(), Some("lib"));
            assert_eq!(of("esbuild src/index.ts --outdir ./public").as_deref(), Some("public"));
        }

        #[test]
        fn a_tool_with_one_output_names_it_and_a_flag_wins_over_it() {
            assert_eq!(of("next build").as_deref(), Some(".next"));
            assert_eq!(of("vite build").as_deref(), Some("dist"));
            assert_eq!(of("react-scripts build").as_deref(), Some("build"));
            assert_eq!(of("vite build --outDir www").as_deref(), Some("www"));
        }

        #[test]
        fn the_bare_word_build_is_a_script_name_and_a_path_is_a_directory() {
            assert_eq!(of("npm run build"), None);
            assert_eq!(of("turbo run build"), None);
            assert_eq!(of("rm -rf build/ && tsc").as_deref(), Some("build"));
            assert_eq!(of("cp -r static ./dist").as_deref(), Some("dist"));
        }

        #[test]
        fn the_script_the_manager_runs_is_read_from_the_manifest() {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join("package.json"),
                r#"{ "scripts": { "build": "tsc && vite build", "compile": "tsc --outDir lib" } }"#,
            )
            .unwrap();
            let read = |line: &str| named(&Recipe::default(), root.path(), &words(line));
            assert_eq!(read("npm run build").as_deref(), Some("dist"));
            assert_eq!(read("pnpm build").as_deref(), Some("dist"));
            assert_eq!(read("yarn compile").as_deref(), Some("lib"));
            assert_eq!(read("bun run --silent build").as_deref(), Some("dist"));
            assert_eq!(read("npm run test"), None, "a script that is not there names nothing");
        }

        #[test]
        fn the_task_cache_outputs_answer_when_nothing_else_names_a_directory() {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join("turbo.json"),
                r#"{ "tasks": { "build": { "outputs": ["!.next/cache/**", ".next/**"] } } }"#,
            )
            .unwrap();
            let turbo =
                named(&with_cache(TaskCache::Turborepo), root.path(), &words("turbo run build"));
            assert_eq!(turbo.as_deref(), Some(".next"));

            std::fs::write(
                root.path().join("nx.json"),
                r#"{ "targetDefaults": { "build": { "outputs": ["{projectRoot}/dist"] } } }"#,
            )
            .unwrap();
            let nx = named(&with_cache(TaskCache::Nx), root.path(), &words("nx run-many -t build"));
            assert_eq!(nx.as_deref(), Some("dist"));

            let unread = named(&Recipe::default(), root.path(), &words("turbo run build"));
            assert_eq!(unread, None, "a cache the recipe does not name is not read");
        }
    }
}

/// Which bases a project stops keeping, as a pure function over what it has.
pub mod lru {
    use crate::model::{BaseId, Timestamp};

    /// How many idle bases a project keeps when nothing asks for another number.
    pub const DEFAULT_KEEP: usize = 2;

    /// One base as eviction sees it: when it was last cloned from, and by how many units.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Candidate {
        /// Which base.
        pub id: BaseId,
        /// When a unit was last made from it.
        pub last_used: Timestamp,
        /// How many units hold it against eviction.
        pub pins: u32,
    }

    impl Candidate {
        /// Whether a unit holds this base.
        #[must_use]
        pub const fn is_pinned(&self) -> bool {
            self.pins > 0
        }
    }

    /// The bases to evict, least recently used first.
    #[must_use]
    pub fn evictable(candidates: &[Candidate], keep: usize) -> Vec<BaseId> {
        let mut idle: Vec<&Candidate> = candidates.iter().filter(|row| !row.is_pinned()).collect();
        idle.sort_by(|left, right| {
            left.last_used.cmp(&right.last_used).then_with(|| left.id.cmp(&right.id))
        });
        let over = idle.len().saturating_sub(keep);
        idle.into_iter().take(over).map(|row| row.id).collect()
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{Candidate, DEFAULT_KEEP, evictable};
        use crate::model::{BaseId, Timestamp};

        fn candidate(id: u128, second: i64, pins: u32) -> Candidate {
            Candidate {
                id: BaseId::from_ulid(ulid::Ulid(id)),
                last_used: Timestamp::from_unix_seconds(second).unwrap(),
                pins,
            }
        }

        #[test]
        fn nothing_is_evicted_while_the_project_is_inside_its_number() {
            let rows = [candidate(1, 10, 0), candidate(2, 20, 0)];
            assert_eq!(evictable(&rows, DEFAULT_KEEP), []);
        }

        #[test]
        fn the_least_recently_used_goes_first() {
            let rows = [candidate(1, 30, 0), candidate(2, 10, 0), candidate(3, 20, 0)];
            assert_eq!(evictable(&rows, 1), vec![rows[1].id, rows[2].id]);
        }

        #[test]
        fn a_pinned_base_is_never_evicted_and_does_not_take_a_place() {
            let rows = [candidate(1, 10, 3), candidate(2, 20, 0), candidate(3, 30, 0)];
            assert_eq!(evictable(&rows, 2), []);
            assert_eq!(evictable(&rows, 1), vec![rows[1].id]);
        }

        #[test]
        fn keeping_none_evicts_every_idle_base_and_no_pinned_one() {
            let rows = [candidate(1, 10, 0), candidate(2, 20, 1)];
            assert_eq!(evictable(&rows, 0), vec![rows[0].id]);
        }

        #[test]
        fn bases_used_at_the_same_instant_go_in_identifier_order() {
            let rows = [candidate(2, 10, 0), candidate(1, 10, 0)];
            assert_eq!(evictable(&rows, 0), vec![rows[1].id, rows[0].id]);
        }
    }
}

/// The package-manager pin: what a project asks for, and what this host can run.
pub mod pin {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use crate::model::recipe::{PackageManager, Recipe, VENV, Venv};
    use crate::workspace::Excludes;
    use crate::{Error, Result};

    const NO_DOWNLOAD_PROMPT: (&str, &str) = ("COREPACK_ENABLE_DOWNLOAD_PROMPT", "0");

    const POETRY_CONFIG: &str = "poetry.toml";

    /// What a host can be asked about a tool.
    pub trait Host {
        /// Return whether `program` exists on `PATH`.
        fn on_path(&self, program: &str) -> bool;

        /// Return the detected version string of `program`.
        fn version(&self, program: &str) -> Option<String>;
    }

    /// Where one install has to run for its output to be read.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", tag = "site")]
    pub enum Site {
        /// In the base, which every home receives a copy-on-write copy of.
        Base,
        /// In each home, because no home receives the base's copy of what this install
        /// writes.
        Home {
            /// The excluded path the install writes, which is why it moved.
            output: PathBuf,
        },
    }

    impl Site {
        /// Whether a base build runs this install.
        #[must_use]
        pub const fn in_base(&self) -> bool {
            matches!(self, Self::Base)
        }

        /// The excluded output that moved the install, when one did.
        #[must_use]
        pub const fn excluded(&self) -> Option<&PathBuf> {
            match self {
                Self::Base => None,
                Self::Home { output } => Some(output),
            }
        }
    }

    /// How a base build runs one package manager's install.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Install {
        /// Whose install this is. The step it becomes is named after it, so a build of a
        /// repository of three ecosystems has three named steps rather than three called
        /// the same thing.
        pub manager: PackageManager,
        /// What makes the environment this manager installs into, for a manager that does
        /// not make its own. Empty for every other one, which is all but `pip`.
        #[serde(default)]
        pub prepare: Vec<String>,
        /// The program and its arguments.
        pub argv: Vec<String>,
        /// Variables the install needs, on top of the ones it inherits.
        pub env: Vec<(String, String)>,
        /// Where it runs. An install the base would write and no home would receive runs in
        /// the home instead ([`Site`]).
        #[serde(default = "in_the_base")]
        pub at: Site,
        /// The committed file the install is held to ([`PackageManager::lockfiles`]), or
        /// `None` for a project that carries none, whose install is the plain one and may
        /// write one. The name and not a flag, so the line a person reads can say which.
        #[serde(default)]
        pub lockfile: Option<PathBuf>,
    }

    fn in_the_base() -> Site {
        Site::Base
    }

    impl Install {
        #[must_use]
        fn at(mut self, site: Site) -> Self {
            self.at = site;
            self
        }
    }

    const INTERPRETERS: [&str; 2] = ["python3", "python"];

    /// Every install a base build runs, in the recipe's order, with each pin acted on.
    ///
    /// # Errors
    /// [`Error::ToolPin`] when the project pins a version this host cannot run and nothing
    /// on the path can fetch it. The caller has not made a directory yet, which is why this
    /// is called where it is.
    pub fn installs(recipe: &Recipe, host: &dyn Host, tree: &Path) -> Result<Vec<Install>> {
        let sites = sites(recipe, tree);
        sites
            .into_iter()
            .map(|(manager, site)| Ok(install(recipe, manager, host, tree)?.at(site)))
            .collect()
    }

    fn sites(recipe: &Recipe, tree: &Path) -> Vec<(PackageManager, Site)> {
        let excludes = Excludes::with_recipe(&recipe.base.exclude);
        let venv = venv_of(tree);
        recipe
            .package_manager
            .iter()
            .map(|manager| (*manager, where_it_runs(*manager, &excludes, venv)))
            .collect()
    }

    /// Whether the project told Poetry to keep its environment beside the code.
    #[must_use]
    pub fn venv_of(tree: &Path) -> Venv {
        let Ok(text) = std::fs::read_to_string(tree.join(POETRY_CONFIG)) else {
            return Venv::Outside;
        };
        let asked = toml::from_str::<toml::Value>(&text)
            .ok()
            .and_then(|config| config.get("virtualenvs")?.get("in-project")?.as_bool())
            .unwrap_or(false);
        if asked { Venv::InProject } else { Venv::Outside }
    }

    /// Where one manager's install has to run for a home to read what it wrote.
    #[must_use]
    pub fn where_it_runs(manager: PackageManager, excludes: &Excludes, venv: Venv) -> Site {
        let Some(output) = manager.install_output(venv) else { return Site::Base };
        let output = Path::new(output);
        if excludes.excludes(output) {
            Site::Home { output: output.to_path_buf() }
        } else {
            Site::Base
        }
    }

    /// Every install the base does not run, because no home receives what it writes.
    ///
    /// # Errors
    /// As [`installs`].
    pub fn in_the_home(recipe: &Recipe, host: &dyn Host, tree: &Path) -> Result<Vec<Install>> {
        sites(recipe, tree)
            .into_iter()
            .filter(|(_, site)| !site.in_base())
            .map(|(manager, site)| Ok(install(recipe, manager, host, tree)?.at(site)))
            .collect()
    }

    fn install(
        recipe: &Recipe,
        manager: PackageManager,
        host: &dyn Host,
        tree: &Path,
    ) -> Result<Install> {
        let lockfile = lockfile_of(manager, tree);
        let pin = pinned(recipe, manager);
        let series = pin.as_deref().and_then(|pin| major(&version_of(pin, manager.program())));
        let argv = super::super::build::install_argv(manager, lockfile.as_deref(), series);
        let prepare = environment_for(manager, host)?;
        let plain = |argv: Vec<String>| Install {
            manager,
            prepare: prepare.clone(),
            argv,
            env: Vec::new(),
            at: Site::Base,
            lockfile: lockfile.clone(),
        };
        let (Some(pin), Some((program, rest))) = (pin, argv.split_first()) else {
            return Ok(plain(argv));
        };
        let wanted = version_of(&pin, program);

        if corepack_owns(manager) && host.on_path("corepack") {
            let mut through = vec![String::from("corepack"), format!("{program}@{wanted}")];
            through.extend_from_slice(rest);
            let (name, value) = NO_DOWNLOAD_PROMPT;
            let env = vec![(name.to_owned(), value.to_owned())];
            return Ok(Install { env, ..plain(through) });
        }

        if host.on_path("mise") {
            let mut through = vec![
                String::from("mise"),
                String::from("exec"),
                format!("{program}@{wanted}"),
                String::from("--"),
            ];
            through.extend_from_slice(&argv);
            return Ok(plain(through));
        }

        match satisfied(host, program, &wanted) {
            Verdict::Runnable => Ok(plain(argv)),
            Verdict::Refused { found } => {
                Err(Error::ToolPin { tool: program.clone(), wanted: stated(&pin, program), found })
            }
        }
    }

    pub(crate) fn lockfile_of(manager: PackageManager, tree: &Path) -> Option<PathBuf> {
        manager.lockfiles().iter().map(PathBuf::from).find(|name| tree.join(name).is_file())
    }

    fn environment_for(manager: PackageManager, host: &dyn Host) -> Result<Vec<String>> {
        if manager != PackageManager::Pip {
            return Ok(Vec::new());
        }
        let Some(interpreter) = INTERPRETERS.into_iter().find(|program| host.on_path(program))
        else {
            return Err(Error::NoInterpreter {
                manager: manager.program(),
                tried: INTERPRETERS.join(" or "),
            });
        };
        Ok(vec![
            interpreter.to_owned(),
            String::from("-m"),
            String::from("venv"),
            String::from(VENV),
        ])
    }

    enum Verdict {
        /// It may: the host's version agrees with the pin, or one of the two cannot be
        /// read as a version and this module does not guess.
        Runnable,
        /// It may not, and here is what the host answered.
        Refused {
            /// The host's major series, or `nothing` when the tool is absent.
            found: String,
        },
    }

    fn satisfied(host: &dyn Host, program: &str, wanted: &str) -> Verdict {
        let Some(found) = host.version(program) else {
            return Verdict::Refused { found: String::from("nothing") };
        };
        let (Some(want), Some(have)) = (major(wanted), major(&found)) else {
            return Verdict::Runnable;
        };
        if want == have {
            return Verdict::Runnable;
        }
        Verdict::Refused { found: format!("{have}.x") }
    }

    const fn corepack_owns(manager: PackageManager) -> bool {
        matches!(manager, PackageManager::Pnpm | PackageManager::Yarn | PackageManager::Npm)
    }

    fn pinned(recipe: &Recipe, manager: PackageManager) -> Option<String> {
        let program = manager.program();
        if let Some(pin) = recipe.package_manager_pin.as_ref() {
            let text = pin.as_str();
            let named = text.starts_with(&format!("{program}@"));
            let bare = !text.contains('@') && recipe.script_manager() == Some(manager);
            if named || bare {
                return Some(text.to_owned());
            }
        }
        for key in [program.to_owned(), format!("engines.{program}")] {
            if let Some((_, version)) =
                recipe.toolchain.iter().find(|(name, _)| name.as_str() == key)
            {
                return Some(version.as_str().to_owned());
            }
        }
        None
    }

    fn stated(pin: &str, program: &str) -> String {
        let text = pin.trim();
        text.strip_prefix(&format!("{program}@")).unwrap_or(text).to_owned()
    }

    fn version_of(pin: &str, program: &str) -> String {
        let text = pin.trim();
        let text = text.strip_prefix(&format!("{program}@")).unwrap_or(text);
        text.trim_start_matches(['^', '~', '>', '=', '<', 'v', ' ']).trim().to_owned()
    }

    fn major(text: &str) -> Option<u32> {
        let digits: String = text
            .trim()
            .trim_start_matches(['^', '~', '>', '=', '<', 'v', ' '])
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    }

    /// Whether a program is on the path, by looking for it there.
    #[must_use]
    pub fn on_path(program: &str) -> bool {
        let Some(path) = std::env::var_os("PATH") else { return false };
        std::env::split_paths(&path).any(|directory| runnable(&directory.join(program)))
    }

    #[cfg(unix)]
    fn runnable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path)
            .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
    }

    #[cfg(not(unix))]
    fn runnable(path: &Path) -> bool {
        path.is_file()
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::{Path, PathBuf};

        use super::{Host, Install, Site, in_the_home, installs, venv_of};
        use crate::model::recipe::Venv;
        use crate::model::recipe::{PackageManager, Recipe, ToolName, ToolVersion};
        use crate::{Error, Result};

        struct Fake {
            /// What is on its path.
            tools: Vec<&'static str>,
            /// What its package manager answers to `--version`.
            version: Option<&'static str>,
        }

        impl Host for Fake {
            fn on_path(&self, program: &str) -> bool {
                self.tools.contains(&program)
            }

            fn version(&self, _program: &str) -> Option<String> {
                self.version.map(str::to_owned)
            }
        }

        fn bare_host() -> Fake {
            Fake { tools: Vec::new(), version: Some("10.4.1") }
        }

        fn bare_tree() -> &'static Path {
            Path::new("/nodal-tests/no-such-tree")
        }

        fn only(recipe: &Recipe, host: &dyn Host) -> Result<Install> {
            let mut resolved = installs(recipe, host, bare_tree())?;
            assert_eq!(resolved.len(), 1, "this helper is for a recipe of one manager");
            Ok(resolved.remove(0))
        }

        fn pinned_recipe(pin: &str) -> Recipe {
            Recipe {
                package_manager: vec![PackageManager::Pnpm],
                package_manager_pin: Some(ToolVersion::parse(pin.to_owned()).unwrap()),
                ..Recipe::default()
            }
        }

        #[test]
        fn a_project_with_no_pin_installs_as_it_always_did() {
            let recipe =
                Recipe { package_manager: vec![PackageManager::Pnpm], ..Recipe::default() };
            let resolved = only(&recipe, &bare_host()).unwrap();
            assert_eq!(resolved.argv, ["pnpm", "install"]);
            assert_eq!(resolved.env, []);
        }

        #[test]
        fn pip_is_given_an_environment_to_install_into() {
            let recipe = Recipe { package_manager: vec![PackageManager::Pip], ..Recipe::default() };
            let host = Fake { tools: vec!["python3"], version: None };
            let resolved = only(&recipe, &host).unwrap();

            assert_eq!(
                resolved.prepare,
                ["python3", "-m", "venv", ".venv"],
                "the environment is made before the install runs"
            );
            assert_eq!(resolved.argv, [".venv/bin/pip", "install", "-r", "requirements.txt"]);
        }

        #[test]
        fn the_second_interpreter_is_tried_when_the_first_is_not_there() {
            let recipe = Recipe { package_manager: vec![PackageManager::Pip], ..Recipe::default() };
            let host = Fake { tools: vec!["python"], version: None };
            assert_eq!(only(&recipe, &host).unwrap().prepare, ["python", "-m", "venv", ".venv"]);
        }

        #[test]
        fn a_host_with_no_interpreter_is_refused_rather_than_left_to_the_hosts_pip() {
            let recipe = Recipe { package_manager: vec![PackageManager::Pip], ..Recipe::default() };
            let refused = only(&recipe, &Fake { tools: Vec::new(), version: None }).unwrap_err();
            let told = refused.to_string();
            assert!(matches!(refused, Error::NoInterpreter { .. }), "the wrong error: {told}");
            assert!(told.contains("python3 or python"), "{told}");
            assert!(told.contains("virtual environment"), "{told}");
        }

        fn excluding(manager: PackageManager, paths: &[&str]) -> Recipe {
            let mut recipe = Recipe { package_manager: vec![manager], ..Recipe::default() };
            recipe.base.exclude = paths.iter().map(PathBuf::from).collect();
            recipe
        }

        #[test]
        fn an_install_whose_output_no_home_receives_runs_in_the_home() {
            let recipe = excluding(PackageManager::Pnpm, &["node_modules"]);
            let host = Fake { tools: Vec::new(), version: None };

            let resolved = only(&recipe, &host).unwrap();
            assert_eq!(resolved.at, Site::Home { output: PathBuf::from("node_modules") });
            assert!(!resolved.at.in_base(), "the base would write what no home reads");

            let moved = in_the_home(&recipe, &host, bare_tree()).unwrap();
            assert_eq!(moved.len(), 1);
            assert_eq!(moved[0].argv, resolved.argv, "the same install, one directory later");
        }

        #[test]
        fn poetry_that_keeps_its_environment_outside_the_tree_is_never_moved() {
            let recipe = excluding(PackageManager::Poetry, &[".venv"]);
            let host = Fake { tools: Vec::new(), version: None };
            let tree = tempfile::tempdir().unwrap();
            std::fs::write(tree.path().join("poetry.toml"), "[virtualenvs]\nin-project = false\n")
                .unwrap();

            assert_eq!(venv_of(tree.path()), Venv::Outside, "the project said false");
            let mut resolved = installs(&recipe, &host, tree.path()).unwrap();
            assert_eq!(resolved.remove(0).at, Site::Base, "nothing would read a .venv in a home");
            assert!(
                in_the_home(&recipe, &host, tree.path()).unwrap().is_empty(),
                "a create must not run an install for a directory poetry does not write"
            );
        }

        #[test]
        fn poetry_that_keeps_its_environment_in_the_project_moves_like_any_other() {
            let recipe = excluding(PackageManager::Poetry, &[".venv"]);
            let host = Fake { tools: Vec::new(), version: None };
            let tree = tempfile::tempdir().unwrap();
            std::fs::write(tree.path().join("poetry.toml"), "[virtualenvs]\nin-project = true\n")
                .unwrap();

            assert_eq!(venv_of(tree.path()), Venv::InProject);
            let moved = in_the_home(&recipe, &host, tree.path()).unwrap();
            assert_eq!(moved.len(), 1);
            assert_eq!(moved[0].at, Site::Home { output: PathBuf::from(".venv") });
        }

        #[test]
        fn an_install_the_homes_receive_stays_in_the_base() {
            let recipe =
                Recipe { package_manager: vec![PackageManager::Pnpm], ..Recipe::default() };
            let host = Fake { tools: Vec::new(), version: None };
            assert_eq!(only(&recipe, &host).unwrap().at, Site::Base);
            assert_eq!(in_the_home(&recipe, &host, bare_tree()).unwrap(), []);
        }

        #[test]
        fn a_manager_that_installs_outside_the_tree_is_never_moved() {
            let recipe = excluding(PackageManager::Cargo, &["target", "node_modules"]);
            let host = Fake { tools: Vec::new(), version: None };
            assert_eq!(only(&recipe, &host).unwrap().at, Site::Base);
            assert_eq!(in_the_home(&recipe, &host, bare_tree()).unwrap(), []);
        }

        #[test]
        fn only_the_excluded_half_of_a_repository_moves() {
            let mut recipe = excluding(PackageManager::Pnpm, &[".venv"]);
            recipe.package_manager.push(PackageManager::Uv);
            let host = Fake { tools: Vec::new(), version: None };

            let resolved = installs(&recipe, &host, bare_tree()).unwrap();
            let node = resolved.iter().find(|one| one.manager == PackageManager::Pnpm).unwrap();
            let python = resolved.iter().find(|one| one.manager == PackageManager::Uv).unwrap();
            assert_eq!(node.at, Site::Base);
            assert_eq!(python.at, Site::Home { output: PathBuf::from(".venv") });

            let moved = in_the_home(&recipe, &host, bare_tree()).unwrap();
            assert_eq!(moved.len(), 1);
            assert_eq!(moved[0].manager, PackageManager::Uv);
        }

        #[test]
        fn a_moved_install_still_runs_at_the_version_the_project_pinned() {
            let mut recipe = excluding(PackageManager::Pnpm, &["node_modules"]);
            recipe.package_manager_pin = Some(ToolVersion::parse("pnpm@9.1.0").unwrap());
            let host = Fake { tools: vec!["corepack"], version: None };

            let moved = in_the_home(&recipe, &host, bare_tree()).unwrap();
            assert_eq!(moved.len(), 1);
            assert_eq!(moved[0].at, Site::Home { output: PathBuf::from("node_modules") });
            assert_eq!(moved[0].argv[..2], [String::from("corepack"), String::from("pnpm@9.1.0")]);
        }

        #[test]
        fn a_manager_that_makes_its_own_environment_is_given_none() {
            for manager in [PackageManager::Uv, PackageManager::Poetry, PackageManager::Cargo] {
                let recipe = Recipe { package_manager: vec![manager], ..Recipe::default() };
                let resolved = only(&recipe, &Fake { tools: Vec::new(), version: None }).unwrap();
                assert!(resolved.prepare.is_empty(), "{manager:?}: {resolved:?}");
            }
        }

        #[test]
        fn corepack_runs_the_install_at_the_pinned_version() {
            let host = Fake { tools: vec!["corepack", "mise"], version: Some("10.4.1") };
            let resolved = only(&pinned_recipe("11.7.0"), &host).unwrap();
            assert_eq!(resolved.argv, ["corepack", "pnpm@11.7.0", "install"]);
            assert_eq!(
                resolved.env,
                [(String::from("COREPACK_ENABLE_DOWNLOAD_PROMPT"), "0".into())]
            );
        }

        #[test]
        fn mise_runs_the_install_when_there_is_no_corepack() {
            let host = Fake { tools: vec!["mise"], version: Some("10.4.1") };
            let resolved = only(&pinned_recipe("11.7.0"), &host).unwrap();
            assert_eq!(resolved.argv, ["mise", "exec", "pnpm@11.7.0", "--", "pnpm", "install"]);
        }

        #[test]
        fn a_host_of_the_pinned_major_series_installs_directly() {
            let host = Fake { tools: Vec::new(), version: Some("11.9.2") };
            let resolved = only(&pinned_recipe("11.7.0"), &host).unwrap();
            assert_eq!(resolved.argv, ["pnpm", "install"]);
        }

        #[test]
        fn a_host_of_another_major_series_is_refused_by_name_and_version() {
            let refused = only(&pinned_recipe("11.7.0"), &bare_host()).unwrap_err();
            let told = refused.to_string();
            assert!(matches!(refused, Error::ToolPin { .. }), "the wrong error: {told}");
            assert_eq!(
                told,
                "needs pnpm 11.7.0; host has 10.x; install it or run `corepack enable`"
            );
        }

        #[test]
        fn a_host_without_the_tool_at_all_is_refused_too() {
            let host = Fake { tools: Vec::new(), version: None };
            let refused = only(&pinned_recipe("11.7.0"), &host).unwrap_err();
            assert!(refused.to_string().contains("host has nothing"), "{refused}");
        }

        #[test]
        fn a_pin_written_as_the_manifest_writes_it_is_read_the_same_way() {
            let host = Fake { tools: vec!["corepack"], version: Some("10.4.1") };
            let resolved = only(&pinned_recipe("pnpm@11.7.0"), &host).unwrap();
            assert_eq!(resolved.argv, ["corepack", "pnpm@11.7.0", "install"]);
        }

        #[test]
        fn a_range_is_compared_by_its_major_and_refused_in_the_words_it_was_written_in() {
            let refused = only(&pinned_recipe("^11.0.0"), &bare_host()).unwrap_err();
            assert!(refused.to_string().contains("needs pnpm ^11.0.0"), "{refused}");
        }

        #[test]
        fn a_refusal_names_the_tool_once_when_the_pin_names_it_too() {
            let refused = only(&pinned_recipe("pnpm@11.7.0"), &bare_host()).unwrap_err();
            assert_eq!(
                refused.to_string(),
                "needs pnpm 11.7.0; host has 10.x; install it or run `corepack enable`"
            );
        }

        #[test]
        fn a_toolchain_row_pins_the_package_manager_when_no_dedicated_key_does() {
            let mut recipe =
                Recipe { package_manager: vec![PackageManager::Pnpm], ..Recipe::default() };
            recipe.toolchain.insert(
                ToolName::parse(String::from("engines.pnpm")).unwrap(),
                ToolVersion::parse(String::from("11.7.0")).unwrap(),
            );
            let refused = only(&recipe, &bare_host()).unwrap_err();
            assert!(refused.to_string().contains("needs pnpm 11.7.0"), "{refused}");
        }

        #[test]
        fn a_version_neither_side_can_be_read_from_is_left_alone() {
            let host = Fake { tools: Vec::new(), version: Some("a nightly build") };
            let resolved = only(&pinned_recipe("11.7.0"), &host).unwrap();
            assert_eq!(resolved.argv, ["pnpm", "install"]);
        }

        #[test]
        fn every_manager_the_recipe_names_gets_its_own_install() {
            let recipe = Recipe {
                package_manager: vec![
                    PackageManager::Cargo,
                    PackageManager::Pnpm,
                    PackageManager::Uv,
                ],
                ..Recipe::default()
            };
            let resolved = installs(&recipe, &bare_host(), bare_tree()).unwrap();
            let argvs: Vec<Vec<String>> = resolved.iter().map(|one| one.argv.clone()).collect();
            assert_eq!(argvs, [["cargo", "fetch"], ["pnpm", "install"], ["uv", "sync"]]);
            assert_eq!(resolved[1].manager, PackageManager::Pnpm);
        }

        #[test]
        fn a_pin_that_names_its_program_is_not_read_as_another_managers() {
            let recipe = Recipe {
                package_manager: vec![PackageManager::Cargo, PackageManager::Pnpm],
                package_manager_pin: Some(ToolVersion::parse(String::from("pnpm@11.7.0")).unwrap()),
                ..Recipe::default()
            };
            let refused = installs(&recipe, &bare_host(), bare_tree()).unwrap_err();
            assert!(refused.to_string().contains("needs pnpm 11.7.0"), "{refused}");

            let cargo_only =
                Recipe { package_manager: vec![PackageManager::Cargo], ..recipe.clone() };
            let resolved = installs(&cargo_only, &bare_host(), bare_tree()).unwrap();
            assert_eq!(resolved[0].argv, ["cargo", "fetch"], "pnpm's pin was read as cargo's");
        }

        #[test]
        fn corepack_is_not_asked_to_fetch_a_package_manager_it_does_not_own() {
            let host = Fake { tools: vec!["corepack"], version: Some("0.5.1") };
            let recipe = Recipe {
                package_manager: vec![PackageManager::Uv],
                package_manager_pin: Some(ToolVersion::parse(String::from("uv@1.2.3")).unwrap()),
                ..Recipe::default()
            };
            let refused = only(&recipe, &host).unwrap_err();
            assert!(refused.to_string().contains("needs uv 1.2.3"), "{refused}");
        }

        #[test]
        fn a_rust_led_tree_with_a_bare_node_pin_installs_cargo_unpinned() {
            let host = Fake { tools: vec!["corepack"], version: Some("10.4.1") };
            let pin = Some(ToolVersion::parse(String::from("11.7.0")).unwrap());
            let cargo = vec![String::from("cargo"), String::from("fetch")];
            let pnpm = vec![
                String::from("corepack"),
                String::from("pnpm@11.7.0"),
                String::from("install"),
            ];

            let rust_led = Recipe {
                package_manager: vec![PackageManager::Cargo, PackageManager::Pnpm],
                package_manager_pin: pin.clone(),
                ..Recipe::default()
            };
            let rust_argvs: Vec<Vec<String>> = installs(&rust_led, &host, bare_tree())
                .unwrap()
                .into_iter()
                .map(|one| one.argv)
                .collect();
            assert_eq!(rust_argvs, [cargo.clone(), pnpm.clone()]);

            let node_led = Recipe {
                package_manager: vec![PackageManager::Pnpm, PackageManager::Cargo],
                package_manager_pin: pin,
                ..Recipe::default()
            };
            let node_argvs: Vec<Vec<String>> = installs(&node_led, &host, bare_tree())
                .unwrap()
                .into_iter()
                .map(|one| one.argv)
                .collect();
            assert_eq!(node_argvs, [pnpm, cargo]);
        }

        #[test]
        fn a_manager_the_pin_does_not_belong_to_is_not_refused() {
            let recipe = Recipe {
                package_manager: vec![PackageManager::Pnpm, PackageManager::Cargo],
                package_manager_pin: Some(ToolVersion::parse(String::from("10.4.1")).unwrap()),
                ..Recipe::default()
            };
            let resolved = installs(&recipe, &bare_host(), bare_tree()).unwrap();
            let argvs: Vec<Vec<String>> = resolved.iter().map(|one| one.argv.clone()).collect();
            assert_eq!(argvs, [["pnpm", "install"], ["cargo", "fetch"]]);
        }
    }
}

/// Where a build says what it is doing.
pub mod progress {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::engine::ShardedTable;

    /// Where the lines a build writes about itself go, and the one question it may ask.
    pub trait Reporter: Send + Sync {
        /// Emit one progress line.
        fn line(&self, message: &str);

        /// Ask the user whether to proceed with `question`.
        fn agrees(&self, _question: &str) -> bool {
            true
        }
    }

    /// Says nothing. What a caller that only wants the answer passes.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Silent;

    impl Reporter for Silent {
        fn line(&self, _message: &str) {}
    }

    /// Writes each line to standard error, so a build's progress never mixes with the
    /// answer a `--json` reader is parsing on standard output.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Stderr;

    impl Reporter for Stderr {
        fn line(&self, message: &str) {
            eprintln!("{message}");
        }

        fn agrees(&self, question: &str) -> bool {
            crate::ask::agreed(false, question, crate::ask::Unwatched::Yes).unwrap_or(false)
        }
    }

    /// The sink a command reports a build to.
    #[must_use]
    pub fn sink(json: bool) -> Arc<dyn Reporter> {
        if json { Arc::new(Silent) } else { Arc::new(Stderr) }
    }

    /// Sharded lock-free-indexed progress collector preserving arrival order.
    #[derive(Debug, Default)]
    pub struct Collector {
        next: AtomicU64,
        entries: ShardedTable<u64, String, 16>,
    }

    impl Collector {
        /// The lines reported so far, in order.
        #[must_use]
        pub fn lines(&self) -> Vec<String> {
            let count = self.next.load(Ordering::Acquire);
            (0..count).filter_map(|idx| self.entries.get_cloned(&idx)).collect()
        }
    }

    impl Reporter for Collector {
        fn line(&self, message: &str) {
            let idx = self.next.fetch_add(1, Ordering::AcqRel);
            self.entries.insert(idx, message.to_owned());
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Collector, Reporter, Silent};

        #[test]
        fn a_collector_keeps_the_order_lines_arrived_in() {
            let collector = Collector::default();
            collector.line("first");
            collector.line("second");
            assert_eq!(collector.lines(), vec!["first".to_owned(), "second".to_owned()]);
        }

        #[test]
        fn silence_accepts_a_line_and_keeps_nothing() {
            Silent.line("ignored");
        }

        #[test]
        fn a_sink_with_nobody_behind_it_agrees() {
            assert!(Silent.agrees("retry from the install step?"));
            assert!(Collector::default().agrees("retry from the install step?"));
        }
    }
}

/// What the host answered at the moment a base was built.
pub mod provenance {
    use std::collections::BTreeMap;

    use crate::model::recipe::{Recipe, ToolName, ToolVersion};
    use crate::substrate::pin::Host;

    const PROGRAMS: &[(&str, &str)] = &[("rust", "rustc"), ("python", "python3"), ("asdf", "asdf")];

    /// What every tool the recipe names answered, by the name the recipe records it under.
    pub fn of(recipe: &Recipe, host: &dyn Host) -> BTreeMap<ToolName, ToolVersion> {
        let mut asked: BTreeMap<String, Option<ToolVersion>> = BTreeMap::new();
        let mut answers = BTreeMap::new();
        let managers = recipe.package_manager.iter().map(|manager| manager.program().to_owned());
        let pinned = recipe.toolchain.keys().map(|name| name.as_str().to_owned());

        for name in managers.chain(pinned) {
            let program = program_of(&name);
            let answer = asked
                .entry(program.clone())
                .or_insert_with(|| {
                    host.version(&program).and_then(|text| ToolVersion::parse(text).ok())
                })
                .clone();
            let (Some(version), Ok(under)) = (answer, ToolName::parse(name)) else { continue };
            answers.insert(under, version);
        }
        answers
    }

    fn program_of(name: &str) -> String {
        let tool = name.rsplit('.').next().unwrap_or(name);
        PROGRAMS
            .iter()
            .find(|(recorded, _)| *recorded == tool)
            .map_or_else(|| tool.to_owned(), |(_, program)| (*program).to_owned())
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::cell::RefCell;

        use super::{of, program_of};
        use crate::model::recipe::{PackageManager, Recipe, ToolName, ToolVersion};
        use crate::substrate::pin::Host;

        struct Counting(RefCell<Vec<String>>);

        impl Host for Counting {
            fn on_path(&self, _program: &str) -> bool {
                true
            }

            fn version(&self, program: &str) -> Option<String> {
                self.0.borrow_mut().push(program.to_owned());
                (program != "missing").then(|| format!("{program} 1.2.3"))
            }
        }

        fn recipe(managers: &[PackageManager], pins: &[(&str, &str)]) -> Recipe {
            let mut recipe = Recipe { package_manager: managers.to_vec(), ..Recipe::default() };
            for (name, version) in pins {
                recipe
                    .toolchain
                    .insert(ToolName::parse(*name).unwrap(), ToolVersion::parse(*version).unwrap());
            }
            recipe
        }

        #[test]
        fn a_recipes_tool_name_is_asked_of_the_program_that_answers_for_it() {
            assert_eq!(program_of("cargo.rust"), "rustc");
            assert_eq!(program_of("pyproject.python"), "python3");
            assert_eq!(program_of("engines.node"), "node");
            assert_eq!(program_of("gomod.go"), "go");
            assert_eq!(program_of("pnpm"), "pnpm");
        }

        #[test]
        fn every_manager_and_every_pin_is_recorded_under_its_own_name() {
            let recipe = recipe(
                &[PackageManager::Pnpm, PackageManager::Cargo],
                &[("engines.node", "22"), ("cargo.rust", "1.88")],
            );
            let host = Counting(RefCell::new(Vec::new()));
            let answers = of(&recipe, &host);
            let named: Vec<String> = answers.keys().map(ToString::to_string).collect();
            assert_eq!(named, ["cargo", "cargo.rust", "engines.node", "pnpm"]);
            assert_eq!(answers[&ToolName::parse("cargo.rust").unwrap()].to_string(), "rustc 1.2.3");
        }

        #[test]
        fn a_program_named_twice_is_asked_once() {
            let recipe = recipe(&[], &[("node", "22.11.0"), ("engines.node", "22.11.0")]);
            let host = Counting(RefCell::new(Vec::new()));
            let answers = of(&recipe, &host);
            assert_eq!(answers.len(), 2, "both rows are recorded");
            assert_eq!(host.0.borrow().len(), 1, "the host was asked more than once");
        }

        #[test]
        fn a_tool_that_answers_nothing_is_recorded_as_nothing() {
            let recipe = recipe(&[], &[("missing", "1")]);
            assert!(of(&recipe, &Counting(RefCell::new(Vec::new()))).is_empty());
        }
    }
}

/// What the project pins its tools to, and what this host actually has.
pub mod tools {
    use serde::{Deserialize, Serialize};

    use crate::model::recipe::{Recipe, ToolName, ToolVersion};
    use crate::substrate::pin::Host;

    const ANSWERS: &[(&str, &[&str])] = &[
        ("node", &["node"]),
        ("npm", &["npm"]),
        ("pnpm", &["pnpm"]),
        ("yarn", &["yarn"]),
        ("bun", &["bun"]),
        ("rust", &["rustc"]),
        ("cargo", &["cargo"]),
        ("python", &["python3", "python"]),
        ("go", &["go"]),
        ("deno", &["deno"]),
    ];

    /// What this host said about one pinned tool.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", tag = "answer")]
    pub enum Answer {
        /// A program answered, and this is its first line of output, as printed.
        Host {
            /// What `<program> --version` said.
            version: String,
        },
        /// Nothing on this host answers for the pin, so the pin was not compared to
        /// anything.
        NotChecked {
            /// Why no reading was taken.
            why: String,
        },
    }

    impl Answer {
        /// The words a report prints for the host's half of the line.
        #[must_use]
        pub fn label(&self) -> String {
            match self {
                Self::Host { version } => format!("host {version}"),
                Self::NotChecked { why } => format!("not checked: {why}"),
            }
        }
    }

    /// One pinned tool, and what this host answered about it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Pinned {
        /// The tool, under the name the recipe records it by.
        pub tool: ToolName,
        /// The version the project pins it to, as written in the pin file.
        pub pin: ToolVersion,
        /// What this host said.
        pub host: Answer,
    }

    impl Pinned {
        /// The one line a report prints for this pin.
        #[must_use]
        pub fn line(&self) -> String {
            format!("{}: pinned {}, {}", self.tool, self.pin, self.host.label())
        }
    }

    /// Every pin the recipe records, with this host's answer beside it.
    #[must_use]
    pub fn readings(recipe: &Recipe, host: &dyn Host) -> Vec<Pinned> {
        recipe
            .toolchain
            .iter()
            .map(|(tool, pin)| Pinned {
                tool: tool.clone(),
                pin: pin.clone(),
                host: asked(tool.as_str(), host),
            })
            .collect()
    }

    fn asked(tool: &str, host: &dyn Host) -> Answer {
        let program = tool.rsplit('.').next().unwrap_or(tool);
        let Some((_, candidates)) = ANSWERS.iter().find(|(name, _)| *name == program) else {
            return Answer::NotChecked { why: format!("no program here answers for {program}") };
        };
        let Some(found) = candidates.iter().find(|program| host.on_path(program)) else {
            return Answer::NotChecked {
                why: format!("{} is not on the path", candidates.join(" or ")),
            };
        };
        match host.version(found) {
            Some(version) => Answer::Host { version },
            None => Answer::NotChecked { why: format!("{found} printed no version") },
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::collections::BTreeMap;

        use super::{Answer, readings};
        use crate::model::recipe::{Recipe, ToolName, ToolVersion};

        struct Fake(BTreeMap<&'static str, &'static str>);

        impl crate::substrate::pin::Host for Fake {
            fn on_path(&self, program: &str) -> bool {
                self.0.contains_key(program)
            }

            fn version(&self, program: &str) -> Option<String> {
                self.0.get(program).map(|line| (*line).to_owned())
            }
        }

        fn recipe(pins: &[(&str, &str)]) -> Recipe {
            let mut recipe = Recipe::default();
            for (tool, version) in pins.iter().copied() {
                recipe
                    .toolchain
                    .insert(ToolName::parse(tool).unwrap(), ToolVersion::parse(version).unwrap());
            }
            recipe
        }

        #[test]
        fn a_pin_the_host_answers_for_names_the_pin_and_the_host_version() {
            let host = Fake(BTreeMap::from([("node", "v20.11.1")]));
            let read = readings(&recipe(&[("node", "20")]), &host);
            assert_eq!(read.len(), 1);
            assert_eq!(read[0].host, Answer::Host { version: String::from("v20.11.1") });
            assert_eq!(read[0].line(), "node: pinned 20, host v20.11.1");
        }

        #[test]
        fn a_prefixed_pin_asks_the_program_the_tool_half_names() {
            let host = Fake(BTreeMap::from([("node", "v20.11.1"), ("rustc", "rustc 1.89.0")]));
            let read =
                readings(&recipe(&[("engines.node", ">=20"), ("cargo.rust", "1.85")]), &host);
            let lines: Vec<String> = read.iter().map(super::Pinned::line).collect();
            assert!(
                lines.iter().any(|line| line.starts_with("cargo.rust: pinned 1.85, host rustc"))
            );
            assert!(
                lines.iter().any(|line| line.contains("engines.node: pinned >=20, host v20.11.1"))
            );
        }

        #[test]
        fn a_pin_nothing_answers_for_is_not_checked_and_says_why() {
            let bare = Fake(BTreeMap::new());
            let read = readings(&recipe(&[("node", "20"), ("asdf", "0.14")]), &bare);
            let absent = read.iter().find(|one| one.tool.as_str() == "node").unwrap();
            assert_eq!(
                absent.host,
                Answer::NotChecked { why: String::from("node is not on the path") }
            );
            let unknown = read.iter().find(|one| one.tool.as_str() == "asdf").unwrap();
            assert!(unknown.line().contains("not checked: no program here answers for asdf"));
        }

        #[test]
        fn a_project_that_pins_nothing_reports_nothing() {
            assert_eq!(readings(&Recipe::default(), &Fake(BTreeMap::new())), []);
        }
    }
}

/// Whether a tree holds what a base build was to put in it.
pub mod warmth {
    use std::path::Path;

    use crate::model::readiness::{Readiness, State};
    use crate::model::recipe::{Ecosystem, PackageManager, Recipe, Venv};
    use crate::substrate::{build_output, pin};
    use crate::workspace::Excludes;

    const TARGET: &str = "target";

    /// Which copy a reading is about, which decides one answer and no other.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Tree {
        /// The tree homes are cloned from.
        Base,
        /// A unit home.
        Home,
    }

    /// Whether `tree` holds what a build of `recipe` was to produce.
    #[must_use]
    pub fn of(recipe: &Recipe, tree: &Path, kind: Tree) -> Readiness {
        Readiness { dependencies: dependencies(recipe, tree, kind), build: build(recipe, tree) }
    }

    fn dependencies(recipe: &Recipe, tree: &Path, kind: Tree) -> State {
        if recipe.package_manager.is_empty() {
            return State::Unknown { why: String::from("the project names no package manager") };
        }
        let excludes = Excludes::with_recipe(&recipe.base.exclude);
        let venv = pin::venv_of(tree);
        recipe
            .package_manager
            .iter()
            .map(|manager| match sited(*manager, &excludes, venv, kind) {
                Some(elsewhere) => elsewhere,
                None => installed(*manager, tree, venv),
            })
            .chain(unmanaged(recipe, tree).into_iter().map(no_manager))
            .fold(State::Ready, State::worse)
    }

    fn sited(
        manager: PackageManager,
        excludes: &Excludes,
        venv: Venv,
        kind: Tree,
    ) -> Option<State> {
        if kind != Tree::Base {
            return None;
        }
        let output = pin::where_it_runs(manager, excludes, venv).excluded()?.clone();
        Some(State::Unknown {
            why: format!(
                "{} is in base.exclude, so no home receives it; `{}` installs in each home \
                 instead of here",
                output.display(),
                manager.program()
            ),
        })
    }

    fn unmanaged(recipe: &Recipe, tree: &Path) -> Vec<(Ecosystem, &'static str)> {
        Ecosystem::ALL
            .iter()
            .filter(|ecosystem| {
                !recipe.package_manager.iter().any(|manager| manager.ecosystem() == **ecosystem)
            })
            .filter_map(|ecosystem| {
                let manifest =
                    ecosystem.manifests().iter().find(|name| tree.join(name).exists())?;
                Some((*ecosystem, *manifest))
            })
            .collect()
    }

    fn no_manager((ecosystem, manifest): (Ecosystem, &'static str)) -> State {
        State::Cold {
            why: format!(
                "{manifest} is there and no manager for this ecosystem is known; \
                 name a {} manager in package_manager",
                ecosystem.name()
            ),
        }
    }

    fn installed(manager: PackageManager, tree: &Path, venv: Venv) -> State {
        match manager.install_output(venv) {
            Some(output) => present(tree, output, manager.program()),
            None => outside(manager),
        }
    }

    fn outside(manager: PackageManager) -> State {
        State::Unknown {
            why: String::from(match manager {
                PackageManager::Poetry => {
                    "poetry keeps its environment outside the tree unless \
                     virtualenvs.in-project is set"
                }
                _ => "cargo keeps its download cache outside the tree",
            }),
        }
    }

    fn build(recipe: &Recipe, tree: &Path) -> State {
        let Some(command) = recipe.commands.build.as_ref() else {
            return State::Unknown { why: String::from("the project states no build command") };
        };
        let words: Vec<&str> = command.as_str().split_whitespace().collect();
        let Some(program) = words.first() else {
            return State::Unknown { why: String::from("the build command is empty") };
        };
        if *program != PackageManager::Cargo.program() {
            return match build_output::named(recipe, tree, &words) {
                Some(directory) => present(tree, &directory, program),
                None => State::Unknown { why: String::from("the build names no output directory") },
            };
        }
        if words.iter().any(|word| word.starts_with("--profile")) {
            return State::Unknown {
                why: String::from(
                    "the build names a profile whose output directory is not read here",
                ),
            };
        }
        let profile = if words.contains(&"--release") { "release" } else { "debug" };
        present(tree, &format!("{TARGET}/{profile}"), program)
    }

    fn present(tree: &Path, relative: &str, program: &str) -> State {
        if tree.join(relative).is_dir() {
            return State::Ready;
        }
        State::Cold { why: format!("{relative} is not there; `{program}` has not run here") }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;

        use super::Tree;
        use crate::model::readiness::{Readiness, State};
        use crate::model::recipe::{CommandLine, PackageManager, Recipe};

        fn of(recipe: &Recipe, tree: &Path) -> Readiness {
            super::of(recipe, tree, Tree::Home)
        }

        fn recipe(managers: &[PackageManager], build: Option<&str>) -> Recipe {
            let mut recipe = Recipe { package_manager: managers.to_vec(), ..Recipe::default() };
            recipe.commands.build = build.map(|line| CommandLine::parse(line).unwrap());
            recipe
        }

        fn tree(directories: &[&str]) -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            for relative in directories {
                std::fs::create_dir_all(root.path().join(relative)).unwrap();
            }
            root
        }

        #[test]
        fn a_node_tree_is_ready_when_its_dependencies_are_there_and_cold_when_they_are_not() {
            let warm = tree(&["node_modules"]);
            let recipe = recipe(&[PackageManager::Pnpm], None);
            assert_eq!(of(&recipe, warm.path()).dependencies, State::Ready);

            let cold = tree(&[]);
            let state = of(&recipe, cold.path()).dependencies;
            assert!(matches!(state, State::Cold { .. }), "{state:?}");
            assert!(state.why().unwrap().contains("node_modules"));
        }

        #[test]
        fn a_cargo_tree_cannot_prove_its_dependencies_either_way() {
            let state = of(&recipe(&[PackageManager::Cargo], None), tree(&[]).path()).dependencies;
            assert!(matches!(state, State::Unknown { .. }), "{state:?}");
            assert!(state.why().unwrap().contains("outside the tree"));
        }

        #[test]
        fn a_base_says_that_an_excluded_install_output_is_installed_in_each_home() {
            let mut spec = recipe(&[PackageManager::Pnpm], None);
            spec.base.exclude = vec![std::path::PathBuf::from("node_modules")];
            let cold = tree(&[]);

            let base = super::of(&spec, cold.path(), Tree::Base).dependencies;
            assert!(matches!(base, State::Unknown { .. }), "the base lacks nothing: {base:?}");
            let why = base.why().unwrap();
            assert!(why.contains("base.exclude"), "{why}");
            assert!(why.contains("installs in each home"), "{why}");
        }

        #[test]
        fn a_home_answers_for_an_excluded_install_output_out_of_its_own_tree() {
            let mut spec = recipe(&[PackageManager::Pnpm], None);
            spec.base.exclude = vec![std::path::PathBuf::from("node_modules")];

            let cold = of(&spec, tree(&[]).path()).dependencies;
            assert!(matches!(cold, State::Cold { .. }), "{cold:?}");
            assert!(cold.why().unwrap().contains("node_modules"));

            assert_eq!(of(&spec, tree(&["node_modules"]).path()).dependencies, State::Ready);
        }

        #[test]
        fn a_polyglot_tree_reports_the_manager_that_has_not_run() {
            let managers = [PackageManager::Pnpm, PackageManager::Cargo, PackageManager::Uv];
            let half = tree(&["node_modules"]);
            let state = of(&recipe(&managers, None), half.path()).dependencies;
            assert!(matches!(state, State::Cold { .. }), "uv left no environment: {state:?}");
            assert!(state.why().unwrap().contains(".venv"));

            let whole = tree(&["node_modules", ".venv"]);
            let state = of(&recipe(&managers, None), whole.path()).dependencies;
            assert!(matches!(state, State::Unknown { .. }), "cargo cannot answer: {state:?}");
        }

        #[test]
        fn poetry_answers_only_when_the_project_keeps_its_environment_in_the_tree() {
            let root = tree(&[]);
            let recipe = recipe(&[PackageManager::Poetry], None);
            assert!(matches!(of(&recipe, root.path()).dependencies, State::Unknown { .. }));

            std::fs::write(root.path().join("poetry.toml"), "[virtualenvs]\nin-project = true\n")
                .unwrap();
            let state = of(&recipe, root.path()).dependencies;
            assert!(matches!(state, State::Cold { .. }), "{state:?}");

            std::fs::create_dir_all(root.path().join(".venv")).unwrap();
            assert_eq!(of(&recipe, root.path()).dependencies, State::Ready);
        }

        #[test]
        fn a_cargo_build_is_checked_at_the_profile_the_command_asked_for() {
            let debug = tree(&["target/debug"]);
            assert_eq!(of(&recipe(&[], Some("cargo build")), debug.path()).build, State::Ready);

            let state = of(&recipe(&[], Some("cargo build --release")), debug.path()).build;
            assert!(matches!(state, State::Cold { .. }), "{state:?}");
            assert!(state.why().unwrap().contains("target/release"));

            let release = tree(&["target/release"]);
            let ready = of(&recipe(&[], Some("cargo build --release")), release.path()).build;
            assert_eq!(ready, State::Ready);
        }

        #[test]
        fn a_build_under_a_named_profile_is_unknown_rather_than_cold_at_the_wrong_path() {
            let root = tree(&["target/debug"]);
            for line in ["cargo build --profile fast", "cargo build --profile=fast"] {
                let state = of(&recipe(&[], Some(line)), root.path()).build;
                assert!(matches!(state, State::Unknown { .. }), "{line}: {state:?}");
            }
        }

        #[test]
        fn a_node_build_is_checked_at_the_directory_its_script_names() {
            let root = tree(&[]);
            std::fs::write(
                root.path().join("package.json"),
                r#"{"scripts":{"build":"vite build"}}"#,
            )
            .unwrap();
            let npm = recipe(&[PackageManager::Npm], Some("npm run build"));
            let cold = of(&npm, root.path()).build;
            assert_eq!(cold.why(), Some("dist is not there; `npm` has not run here"));

            std::fs::create_dir_all(root.path().join("dist")).unwrap();
            assert_eq!(of(&npm, root.path()).build, State::Ready);
        }

        #[test]
        fn a_build_with_no_output_this_can_name_is_unknown_rather_than_guessed() {
            let root = tree(&[]);
            let stated = of(&recipe(&[], Some("pnpm run build")), root.path()).build;
            assert_eq!(
                stated,
                State::Unknown { why: String::from("the build names no output directory") }
            );

            let none = of(&recipe(&[], None), root.path()).build;
            assert_eq!(none.why(), Some("the project states no build command"));
        }

        #[test]
        fn a_project_with_no_package_manager_is_not_reported_as_installed() {
            let state = of(&Recipe::default(), Path::new("/nonexistent")).dependencies;
            assert!(matches!(state, State::Unknown { .. }), "{state:?}");
        }

        #[test]
        fn a_project_that_names_no_manager_is_not_asked_about_each_ecosystem() {
            let root = tree(&[]);
            std::fs::write(root.path().join("package.json"), "{\"name\":\"demo\"}\n").unwrap();
            let state = of(&Recipe::default(), root.path()).dependencies;
            assert_eq!(state.why(), Some("the project names no package manager"));
        }

        #[test]
        fn a_pip_tree_is_ready_when_it_carries_the_environment_and_cold_when_it_does_not() {
            let root = tree(&[]);
            std::fs::write(root.path().join("requirements.txt"), "flask\n").unwrap();
            let recipe = recipe(&[PackageManager::Pip], None);

            let state = of(&recipe, root.path()).dependencies;
            assert!(matches!(state, State::Cold { .. }), "{state:?}");
            assert!(state.why().unwrap().contains(".venv"), "{state:?}");

            std::fs::create_dir_all(root.path().join(".venv")).unwrap();
            assert_eq!(of(&recipe, root.path()).dependencies, State::Ready);
        }

        #[test]
        fn an_ecosystem_with_a_manifest_and_no_manager_is_named() {
            let root = tree(&["node_modules"]);
            std::fs::write(root.path().join("pyproject.toml"), "[project]\nname = \"x\"\n")
                .unwrap();

            let state = of(&recipe(&[PackageManager::Pnpm], None), root.path()).dependencies;
            assert!(matches!(state, State::Cold { .. }), "the node half is warm: {state:?}");
            let why = state.why().unwrap();
            assert!(why.contains("pyproject.toml"), "{why}");
            assert!(why.contains("no manager for this ecosystem"), "{why}");
            assert!(why.contains("python"), "{why}");
        }

        #[test]
        fn an_ecosystem_a_manager_covers_is_read_once_and_by_that_manager() {
            let root = tree(&[".venv"]);
            std::fs::write(root.path().join("pyproject.toml"), "[project]\nname = \"x\"\n")
                .unwrap();
            assert_eq!(
                of(&recipe(&[PackageManager::Uv], None), root.path()).dependencies,
                State::Ready
            );
        }

        #[test]
        fn a_tree_with_no_manifest_and_no_manager_still_says_the_project_names_none() {
            let state = of(&Recipe::default(), tree(&[]).path()).dependencies;
            assert_eq!(state.why(), Some("the project names no package manager"));
        }
    }
}
