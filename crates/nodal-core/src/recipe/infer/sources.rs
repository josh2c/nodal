//! Consolidated submodules for `crates/nodal-core/src/recipe/infer`.

/// Where the project's commands run.
pub mod backend {
    use crate::model::recipe::{Backend, Recipe};
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const DEFINITIONS: &[(&str, Backend)] = &[
        (".devcontainer", Backend::Devcontainer),
        ("flake.nix", Backend::Nix),
        ("shell.nix", Backend::Nix),
    ];

    /// Propose `backend`.
    #[must_use]
    pub fn infer(project: &Project, _so_far: &Recipe) -> Proposal {
        let backend = DEFINITIONS
            .iter()
            .find(|(file, _)| project.exists(file))
            .map_or(Backend::Native, |(_, backend)| *backend);
        let mut proposal = Proposal::default();
        proposal.recipe.backend = Some(backend);
        proposal.sure("backend", Confidence::High)
    }
}

/// The commands a Cargo tree is driven by.
pub mod cargo {
    use crate::model::recipe::{CommandLine, PackageManager, Recipe};
    use crate::recipe::infer::scripts::SetCommand;
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const MANIFEST: &str = "Cargo.toml";

    const CLIPPY_FILES: &[&str] = &["clippy.toml", ".clippy.toml"];

    const LINT_TABLES: &[&str] = &["lints.clippy", "workspace.lints.clippy"];

    const ALWAYS: &[(&str, SetCommand, &str)] = &[
        ("build", |recipe, line| recipe.commands.build = Some(line), "cargo build"),
        ("test", |recipe, line| recipe.commands.test = Some(line), "cargo test"),
    ];

    const WHERE_STATED: (&str, SetCommand, &str) =
        ("lint", |recipe, line| recipe.commands.lint = Some(line), "cargo clippy");

    /// Propose the commands a Cargo tree states.
    #[must_use]
    pub fn infer(project: &Project, so_far: &Recipe) -> Proposal {
        let mut proposal = Proposal::default();
        if !so_far.package_manager.contains(&PackageManager::Cargo) || !project.exists(MANIFEST) {
            return proposal;
        }
        let stated = lints_with_clippy(project).then_some(&WHERE_STATED);
        for (key, set, line) in ALWAYS.iter().chain(stated) {
            let Ok(line) = CommandLine::parse(*line) else { continue };
            set(&mut proposal.recipe, line);
            proposal = proposal.sure(&format!("commands.{key}"), Confidence::High);
        }
        proposal
    }

    fn lints_with_clippy(project: &Project) -> bool {
        if project.first_existing(CLIPPY_FILES).is_some() {
            return true;
        }
        let Some(manifest) = project.read_toml(MANIFEST) else { return false };
        LINT_TABLES
            .iter()
            .any(|path| path.split('.').try_fold(&manifest, |table, key| table.get(key)).is_some())
    }
}

/// The environment variables a working copy needs, sorted into who supplies them.
pub mod env_names {
    use crate::model::recipe::{EnvName, Recipe};
    use crate::recipe::gap::{Gap, GapKey};
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const DECLARATIONS: &[&str] = &[".env.example", ".env.sample", "apps/web/.env.example"];

    const GENERATED_ENDINGS: &[&str] = &[
        "PORT",
        "APP_URL",
        "WEB_APP_URL",
        "DATABASE_URL",
        "DB_URL",
        "SUPABASE_URL",
        "SUPABASE_ANON_KEY",
    ];

    const SECRET_FRAGMENTS: &[&str] = &["KEY", "SECRET", "TOKEN", "PASSWORD", "SID", "DSN"];

    /// Propose `env.generated` and `env.secrets`, and raise [`GapKey::EnvRequiredLocal`]
    /// for whatever is left over.
    #[must_use]
    pub fn infer(project: &Project, _so_far: &Recipe) -> Proposal {
        let declared = declared_names(project);
        let (generated, rest): (Vec<_>, Vec<_>) =
            declared.iter().cloned().partition(|name| is_generated(name.as_str()));
        let (secrets, other): (Vec<_>, Vec<_>) =
            rest.into_iter().partition(|name| is_secret(name.as_str()));

        let mut proposal = Proposal::default();
        proposal.recipe.env.generated = generated;
        proposal.recipe.env.secrets = secrets;
        if !proposal.recipe.env.generated.is_empty() {
            proposal = proposal.sure("env.generated", Confidence::High);
        }
        if !proposal.recipe.env.secrets.is_empty() {
            proposal = proposal.sure("env.secrets", Confidence::Medium);
        }
        if other.is_empty() {
            return proposal;
        }
        let note = format!(
            "{declared} names are declared; {other} of them are neither generated per unit nor \
             credentials",
            declared = declared.len(),
            other = other.len(),
        );
        proposal.gap(
            Gap::new(GapKey::EnvRequiredLocal)
                .note(note)
                .candidates(other.iter().map(ToString::to_string).collect()),
        )
    }

    fn declared_names(project: &Project) -> Vec<EnvName> {
        let mut names: Vec<EnvName> = DECLARATIONS
            .iter()
            .filter_map(|file| project.read(file))
            .flat_map(|text| names_in(&text))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn names_in(text: &str) -> Vec<EnvName> {
        text.lines()
            .filter_map(|line| line.split_once('='))
            .filter_map(|(name, _)| EnvName::parse(name).ok())
            .collect()
    }

    fn is_generated(name: &str) -> bool {
        GENERATED_ENDINGS.iter().any(|ending| {
            name == *ending
                || (name.len() > ending.len()
                    && name.ends_with(ending)
                    && name.as_bytes()[name.len() - ending.len() - 1] == b'_')
        })
    }

    fn is_secret(name: &str) -> bool {
        SECRET_FRAGMENTS.iter().any(|fragment| name.contains(fragment))
    }

    #[cfg(test)]
    mod tests {
        use super::{is_generated, is_secret};

        #[test]
        fn generated_matches_on_an_underscore_boundary_only() {
            assert!(is_generated("PORT"));
            assert!(is_generated("NEXT_PUBLIC_SUPABASE_URL"));
            assert!(is_generated("SUPABASE_DB_URL"));
            assert!(is_generated("WEB_APP_URL"));
            assert!(!is_generated("PORTAL"));
            assert!(!is_generated("SUPABASE_SERVICE_ROLE_KEY"));
        }

        #[test]
        fn credentials_are_recognised_anywhere_in_the_name() {
            assert!(is_secret("RESEND_API_KEY"));
            assert!(is_secret("TWILIO_ACCOUNT_SID"));
            assert!(is_secret("SENTRY_DSN"));
            assert!(!is_secret("LOG_LEVEL"));
        }
    }
}

/// How the repository is laid out: one package or many, what caches its tasks, and the
/// directories a base clone should not carry.
pub mod layout {
    use std::path::PathBuf;

    use crate::model::recipe::{Recipe, TaskCache};
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const MONOREPO_MARKERS: &[&str] =
        &["pnpm-workspace.yaml", "turbo.json", "nx.json", "lerna.json", "rush.json"];

    const TASK_CACHES: &[(&str, TaskCache)] =
        &[("turbo.json", TaskCache::Turborepo), ("nx.json", TaskCache::Nx)];

    const HEAVY_DIRECTORIES: &[&str] = &[
        ".claude/worktrees",
        ".playbook/runs",
        "test-results",
        "playwright-report",
        ".next",
        "coverage",
    ];

    /// Propose `monorepo`, `task_cache` and `base.exclude`.
    #[must_use]
    pub fn infer(project: &Project, _so_far: &Recipe) -> Proposal {
        let mut proposal = Proposal::default();
        proposal.recipe.monorepo =
            Some(MONOREPO_MARKERS.iter().any(|marker| project.exists(marker)));
        proposal.recipe.task_cache =
            TASK_CACHES.iter().find(|(file, _)| project.exists(file)).map(|(_, cache)| *cache);
        proposal.recipe.base.exclude = excludable(project);
        if proposal.recipe.task_cache.is_some() {
            proposal = proposal.sure("task_cache", Confidence::High);
        }
        if proposal.recipe.base.exclude.is_empty() {
            return proposal;
        }
        proposal.sure("base.exclude", Confidence::High)
    }

    fn excludable(project: &Project) -> Vec<PathBuf> {
        let present = project.all_existing(HEAVY_DIRECTORIES);
        let tracked = project.tracked(&present);
        for path in &tracked {
            tracing::debug!(path, "recipe inference: a heavy directory is tracked, so it is kept");
        }
        present
            .iter()
            .filter(|path| !tracked.contains(path))
            .map(|path| PathBuf::from(*path))
            .collect()
    }
}

/// The database: where its migrations live, what applies them, and what it pins.
pub mod migrations {
    use std::collections::BTreeMap;

    use crate::model::environment::PortName;
    use crate::model::recipe::{CommandLine, DbKind, MigrationTool, Recipe};
    use crate::recipe::gap::{Gap, GapKey};
    use crate::recipe::infer::package_manager::run_script;
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const LAYOUTS: &[(&str, MigrationTool, Option<&str>)] = &[
        ("supabase/migrations", MigrationTool::Supabase, Some("supabase db push")),
        ("prisma/migrations", MigrationTool::Prisma, Some("prisma migrate deploy")),
        ("drizzle", MigrationTool::Drizzle, Some("drizzle-kit migrate")),
        ("alembic", MigrationTool::Alembic, Some("alembic upgrade head")),
        ("migrations", MigrationTool::Unknown, None),
    ];

    type SetCommand = fn(&mut Recipe, CommandLine);

    const SCRIPTS: &[(&str, SetCommand)] = &[
        ("db:migrate", |recipe, line| recipe.commands.migrate = Some(line)),
        ("db:reset", |recipe, line| recipe.commands.reset = Some(line)),
        ("db:seed", |recipe, line| recipe.commands.seed = Some(line)),
        ("migrate", |recipe, line| recipe.commands.migrate = Some(line)),
        ("seed", |recipe, line| recipe.commands.seed = Some(line)),
    ];

    const SUPABASE_CONFIG: &str = "supabase/config.toml";

    const SUPABASE_URL_VARS: &[&str] = &["SUPABASE_DB_URL", "DATABASE_URL"];

    /// Propose `db.*` and the migration commands, or raise [`GapKey::Db`].
    #[must_use]
    pub fn infer(project: &Project, so_far: &Recipe) -> Proposal {
        let Some((directory, tool, own_command)) =
            LAYOUTS.iter().find(|(directory, _, _)| project.exists(directory))
        else {
            return Proposal::default().gap(Gap::new(GapKey::Db));
        };

        let mut proposal = Proposal::default();
        proposal.recipe.db.tool = Some(*tool);
        proposal.recipe.db.migrations_dir = Some(directory.into());
        proposal.recipe.commands.migrate =
            own_command.and_then(|command| CommandLine::parse(command).ok());
        if proposal.recipe.commands.migrate.is_some() {
            proposal = proposal.sure("commands.migrate", Confidence::Medium);
        }
        proposal = from_scripts(project, so_far, proposal);
        supabase(project, proposal)
    }

    fn from_scripts(project: &Project, so_far: &Recipe, mut proposal: Proposal) -> Proposal {
        let declared = project.scripts();
        for (name, set) in SCRIPTS {
            if !declared.contains_key(*name) {
                continue;
            }
            let Ok(line) = CommandLine::parse(run_script(so_far, name)) else { continue };
            set(&mut proposal.recipe, line);
            proposal.confidence.insert(String::from("commands.migrate"), Confidence::High);
        }
        proposal
    }

    fn supabase(project: &Project, mut proposal: Proposal) -> Proposal {
        let Some(config) = project.read_toml(SUPABASE_CONFIG) else { return proposal };
        proposal.recipe.db.kind = Some(DbKind::SupabaseLocal);
        proposal.recipe.db.fixed_ports = pinned_ports(&config);
        proposal.recipe.db.url_var =
            SUPABASE_URL_VARS.iter().filter_map(|name| name.parse().ok()).collect();
        proposal.sure("db.url_var", Confidence::Medium).sure("db.fixed_ports", Confidence::High)
    }

    fn pinned_ports(config: &toml::Value) -> BTreeMap<PortName, u16> {
        let mut ports = BTreeMap::new();
        collect_ports(config, &mut String::new(), &mut ports);
        ports
    }

    fn collect_ports(value: &toml::Value, path: &mut String, ports: &mut BTreeMap<PortName, u16>) {
        let Some(table) = value.as_table() else { return };
        if let Some(port) = table.get("port").and_then(toml::Value::as_integer)
            && let Ok(port) = u16::try_from(port)
            && let Ok(name) = path.parse::<PortName>()
        {
            ports.insert(name, port);
        }
        for (key, child) in table {
            let restore = path.len();
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(key);
            collect_ports(child, path, ports);
            path.truncate(restore);
        }
    }
}

/// Which package managers the project installs with, and the version it pins.
pub mod package_manager {
    use crate::model::recipe::{Ecosystem, PackageManager, Recipe, ToolVersion};
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const INSTALLS_FROM: [PackageManager; 8] = [
        PackageManager::Pnpm,
        PackageManager::Yarn,
        PackageManager::Npm,
        PackageManager::Bun,
        PackageManager::Cargo,
        PackageManager::Uv,
        PackageManager::Poetry,
        PackageManager::Pip,
    ];

    const PIN: &str = "packageManager";

    const RECORDED: [&str; 2] = ["name", "version"];

    /// One line saying where the project's npm lockfile records a name or version its
    /// manifest no longer has, and what to do. `None` for a project npm does not install,
    /// and for one whose two files agree.
    #[must_use]
    pub fn disagreement(project: &Project, recipe: &Recipe) -> Option<String> {
        let manager = PackageManager::Npm;
        if !recipe.package_manager.contains(&manager) {
            return None;
        }
        let lockfile = manager.lockfiles()[0];
        let recorded = project.read_json(lockfile)?;
        let stated = project.package_json();
        RECORDED.into_iter().find_map(|field| {
            let (recorded, stated) = (recorded.get(field)?.as_str()?, stated.get(field)?.as_str()?);
            (recorded != stated).then(|| {
                format!(
                    "{lockfile} records {field} {recorded:?} and {manifest} says {stated:?}; run `npm install` in the project and commit the lockfile, or units are installed from the lockfile as it is",
                    manifest = manager.manifest(),
                )
            })
        })
    }

    /// Propose `package_manager` and `package_manager_pin`.
    #[must_use]
    pub fn infer(project: &Project, _so_far: &Recipe) -> Proposal {
        let mut proposal = Proposal::default();
        let mut ecosystems: Vec<Ecosystem> = Vec::new();
        for manager in INSTALLS_FROM {
            let carried =
                manager.lockfiles().iter().any(|installs_from| project.exists(installs_from));
            if !carried || ecosystems.contains(&manager.ecosystem()) {
                continue;
            }
            ecosystems.push(manager.ecosystem());
            proposal.recipe.package_manager.push(manager);
        }
        if !proposal.recipe.package_manager.is_empty() {
            proposal = proposal.sure("package_manager", Confidence::High);
        }
        proposal.recipe.package_manager_pin = project
            .package_json()
            .get(PIN)
            .and_then(serde_json::Value::as_str)
            .and_then(|pin| ToolVersion::parse(pin).ok());
        proposal
    }

    /// Put the manager that leads the repository at the front of its list.
    pub fn lead(recipe: &mut Recipe) {
        let program = match (&recipe.commands.build, &recipe.package_manager_pin) {
            (Some(build), _) => build.as_str().split_whitespace().next(),
            (None, Some(pin)) => pin.as_str().split('@').next(),
            (None, None) => None,
        };
        let Some(at) = program
            .and_then(|program| recipe.package_manager.iter().position(|m| m.program() == program))
        else {
            return;
        };
        recipe.package_manager[..=at].rotate_right(1);
    }

    /// The command that runs a script a `package.json` declares.
    #[must_use]
    pub fn run_script(recipe: &Recipe, script: &str) -> String {
        let program = recipe.script_manager().unwrap_or(PackageManager::Npm).program();
        format!("{program} run {script}")
    }
}

/// The commands a Python tree is driven by.
pub mod python {
    use crate::model::recipe::{CommandLine, Ecosystem, PackageManager, Recipe};
    use crate::recipe::infer::scripts::SetCommand;
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const MANIFEST: &str = "pyproject.toml";

    const PYTEST: &str = "pytest";

    const CONFIGURED: &[(&str, &str, SetCommand, &str)] = &[
        ("ruff", "lint", |recipe, line| recipe.commands.lint = Some(line), "ruff check"),
        ("mypy", "typecheck", |recipe, line| recipe.commands.typecheck = Some(line), "mypy"),
        ("pyright", "typecheck", |recipe, line| recipe.commands.typecheck = Some(line), "pyright"),
    ];

    /// Propose the commands a Python tree states.
    #[must_use]
    pub fn infer(project: &Project, so_far: &Recipe) -> Proposal {
        let mut proposal = Proposal::default();
        let Some(manager) = python_manager(so_far) else { return proposal };
        let Some(manifest) = project.read_toml(MANIFEST) else { return proposal };
        let run = |what: &str| CommandLine::parse(format!("{} run {what}", manager.program())).ok();

        if let Some(line) = declares(&manifest, PYTEST).then(|| run(PYTEST)).flatten() {
            proposal.recipe.commands.test = Some(line);
            proposal = proposal.sure("commands.test", Confidence::High);
        }
        for (tool, key, set, invocation) in CONFIGURED {
            if proposal.confidence.contains_key(&format!("commands.{key}")) {
                continue;
            }
            if manifest.get("tool").and_then(|table| table.get(tool)).is_none() {
                continue;
            }
            let Some(line) = run(invocation) else { continue };
            set(&mut proposal.recipe, line);
            proposal = proposal.sure(&format!("commands.{key}"), Confidence::High);
        }
        proposal
    }

    fn python_manager(recipe: &Recipe) -> Option<PackageManager> {
        recipe.package_manager.iter().copied().find(|m| m.ecosystem() == Ecosystem::Python)
    }

    fn declares(manifest: &toml::Value, name: &str) -> bool {
        const LISTS: &[&[&str]] = &[
            &["project", "dependencies"],
            &["project", "optional-dependencies"],
            &["dependency-groups"],
            &["tool", "uv", "dev-dependencies"],
        ];
        const TABLES: &[&[&str]] = &[
            &["tool", "poetry", "dependencies"],
            &["tool", "poetry", "dev-dependencies"],
            &["tool", "poetry", "group"],
        ];
        LISTS.iter().any(|path| at(manifest, path).is_some_and(|value| requires(value, name)))
            || TABLES.iter().any(|path| at(manifest, path).is_some_and(|value| keyed(value, name)))
    }

    fn at<'a>(manifest: &'a toml::Value, path: &[&str]) -> Option<&'a toml::Value> {
        path.iter().try_fold(manifest, |table, key| table.get(key))
    }

    fn requires(value: &toml::Value, name: &str) -> bool {
        if let Some(list) = value.as_array() {
            return list.iter().filter_map(toml::Value::as_str).any(|entry| names(entry, name));
        }
        value.as_table().is_some_and(|table| table.values().any(|inner| requires(inner, name)))
    }

    fn keyed(value: &toml::Value, name: &str) -> bool {
        let Some(table) = value.as_table() else { return false };
        table.contains_key(name)
            || table
                .values()
                .any(|inner| inner.get("dependencies").is_some_and(|deps| keyed(deps, name)))
    }

    fn names(entry: &str, name: &str) -> bool {
        let head =
            entry.trim().split(['[', '<', '>', '=', '!', '~', ';', ' ']).next().unwrap_or("");
        head.eq_ignore_ascii_case(name)
    }
}

/// The commands the project is driven by, taken from its own script names.
pub mod scripts {
    use crate::model::recipe::{CommandLine, Recipe};
    use crate::recipe::infer::package_manager::run_script;
    use crate::recipe::infer::{Confidence, Project, Proposal};

    /// Where one inferred command line is written on the recipe.
    pub type SetCommand = fn(&mut Recipe, CommandLine);

    const SCRIPTS: &[(&str, SetCommand)] = &[
        ("dev", |recipe, line| recipe.commands.dev = Some(line)),
        ("build", |recipe, line| recipe.commands.build = Some(line)),
        ("test", |recipe, line| recipe.commands.test = Some(line)),
        ("lint", |recipe, line| recipe.commands.lint = Some(line)),
        ("typecheck", |recipe, line| recipe.commands.typecheck = Some(line)),
    ];

    /// Propose `commands.*` for every conventional script the project declares.
    #[must_use]
    pub fn infer(project: &Project, so_far: &Recipe) -> Proposal {
        let declared = project.scripts();
        let mut proposal = Proposal::default();
        for (name, set) in SCRIPTS {
            if !declared.contains_key(*name) {
                continue;
            }
            let Ok(line) = CommandLine::parse(run_script(so_far, name)) else { continue };
            set(&mut proposal.recipe, line);
            proposal = proposal.sure(&format!("commands.{name}"), Confidence::High);
        }
        proposal
    }
}

/// Which services a project runs, and which of them a unit needs its own copy of.
pub mod services {
    use crate::model::recipe::{Recipe, ServiceName};
    use crate::recipe::gap::{Gap, GapKey};
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const COMPOSE_FILES: &[&str] = &[
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
        "docker-compose.dev.yml",
    ];

    const SUPABASE_SHARED: &[&str] = &["db", "realtime", "storage", "studio", "mail"];

    const SUPABASE_PER_UNIT: &[&str] = &["postgrest", "gotrue"];

    /// Propose `services.*` and `dockerfile`, or raise [`GapKey::Services`].
    #[must_use]
    pub fn infer(project: &Project, _so_far: &Recipe) -> Proposal {
        let mut proposal = Proposal::default();
        if project.exists("Dockerfile") {
            proposal.recipe.dockerfile = Some("Dockerfile".into());
        }

        let compose = project.all_existing(COMPOSE_FILES);
        if !compose.is_empty() {
            proposal.recipe.compose = compose.iter().map(Into::into).collect();
            return proposal.gap(
                Gap::new(GapKey::Services)
                    .note("this project defines its services in Compose")
                    .candidates(compose.iter().map(|file| (*file).to_owned()).collect()),
            );
        }

        if project.exists("supabase/config.toml") {
            proposal.recipe.services.shared = names(SUPABASE_SHARED);
            proposal.recipe.services.per_unit = names(SUPABASE_PER_UNIT);
            return proposal.sure("services", Confidence::Medium);
        }
        proposal.gap(Gap::new(GapKey::Services).note("no service definition was found"))
    }

    fn names(raw: &[&str]) -> Vec<ServiceName> {
        raw.iter().filter_map(|name| name.parse().ok()).collect()
    }
}

/// The one place inference touches the filesystem.
pub mod source {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use crate::git::Git;

    const HEAD: &str = "HEAD";

    const LITERAL: &str = ":(literal)";

    /// A project root, with the manifests inference reads more than once already parsed.
    #[derive(Debug, Clone)]
    pub struct Project {
        root: PathBuf,
        package_json: Value,
    }

    impl Project {
        /// Open `root` for inference. Absent or unreadable manifests are treated as absent,
        /// so this cannot fail on a project that simply does not have them.
        #[must_use]
        pub fn open(root: impl Into<PathBuf>) -> Self {
            let root = root.into();
            let package_json = read_json(&root, "package.json").unwrap_or(Value::Null);
            Self { root, package_json }
        }

        /// The project root every relative path in a recipe is resolved against.
        #[must_use]
        pub fn root(&self) -> &Path {
            &self.root
        }

        /// Whether `relative` exists in the project.
        #[must_use]
        pub fn exists(&self, relative: &str) -> bool {
            self.root.join(relative).exists()
        }

        /// The first of `candidates` that exists.
        #[must_use]
        pub fn first_existing<'a>(&self, candidates: &[&'a str]) -> Option<&'a str> {
            candidates.iter().copied().find(|candidate| self.exists(candidate))
        }

        /// Every one of `candidates` that exists, in the order given.
        #[must_use]
        pub fn all_existing<'a>(&self, candidates: &[&'a str]) -> Vec<&'a str> {
            candidates.iter().copied().filter(|candidate| self.exists(candidate)).collect()
        }

        /// Which of `candidates` the project's checked-out commit tracks.
        #[must_use]
        pub fn tracked<'a>(&self, candidates: &[&'a str]) -> Vec<&'a str> {
            if candidates.is_empty() {
                return Vec::new();
            }
            let entries = self.ls_tree(candidates).unwrap_or_default();
            candidates
                .iter()
                .copied()
                .filter(|candidate| {
                    entries.iter().any(|entry| entry.path.starts_with(Path::new(candidate)))
                })
                .collect()
        }

        fn ls_tree(&self, candidates: &[&str]) -> Option<Vec<crate::git::tree::Entry>> {
            let git = Git::open(&self.root).ok()?;
            git.rev_parse_opt(HEAD).ok()??;
            let pathspecs: Vec<String> =
                candidates.iter().map(|path| format!("{LITERAL}{path}")).collect();
            let borrowed: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
            match git.ls_tree(HEAD, false, &borrowed) {
                Ok(entries) => Some(entries),
                Err(error) => {
                    tracing::debug!(%error, "recipe inference: the tracked paths were not read");
                    None
                }
            }
        }

        /// The JSON document at `relative`, or `None` when it is absent or not valid JSON.
        #[must_use]
        pub fn read_json(&self, relative: &str) -> Option<Value> {
            read_json(&self.root, relative)
        }

        /// The text of `relative`, or `None` when it is absent or not readable as UTF-8.
        #[must_use]
        pub fn read(&self, relative: &str) -> Option<String> {
            let path = self.root.join(relative);
            match std::fs::read_to_string(&path) {
                Ok(text) => Some(text),
                Err(error) => {
                    tracing::debug!(path = %path.display(), %error, "recipe inference: not read");
                    None
                }
            }
        }

        /// The first non-empty line of `relative`, trimmed: the shape of every pin file.
        #[must_use]
        pub fn read_pin(&self, relative: &str) -> Option<String> {
            let text = self.read(relative)?;
            text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned)
        }

        /// `relative` parsed as TOML, or `None` when it is absent or malformed.
        #[must_use]
        pub fn read_toml(&self, relative: &str) -> Option<toml::Value> {
            let text = self.read(relative)?;
            match toml::from_str(&text) {
                Ok(value) => Some(value),
                Err(error) => {
                    tracing::debug!(file = relative, %error, "recipe inference: not valid TOML");
                    None
                }
            }
        }

        /// The project's `package.json`, or [`Value::Null`] when it has none.
        #[must_use]
        pub fn package_json(&self) -> &Value {
            &self.package_json
        }

        /// The `scripts` table of `package.json`, by name.
        #[must_use]
        pub fn scripts(&self) -> BTreeMap<String, String> {
            string_table(self.package_json.get("scripts"))
        }

        /// The `engines` table of `package.json`, by tool.
        #[must_use]
        pub fn engines(&self) -> BTreeMap<String, String> {
            string_table(self.package_json.get("engines"))
        }
    }

    fn string_table(value: Option<&Value>) -> BTreeMap<String, String> {
        value
            .and_then(Value::as_object)
            .map(|object| {
                object
                    .iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|text| (key.clone(), text.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn read_json(root: &Path, relative: &str) -> Option<Value> {
        let text = std::fs::read_to_string(root.join(relative)).ok()?;
        match serde_json::from_str(&text) {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::debug!(file = relative, %error, "recipe inference: not valid JSON");
                None
            }
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::Path;
        use std::process::Command;

        use super::Project;

        fn project(keep: &str, ignored: &str) -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            for path in [keep, ignored] {
                let file = root.path().join(path).join("report.xml");
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, "<r/>").unwrap();
            }
            git(root.path(), &["init", "--quiet", "."]);
            git(root.path(), &["add", "--", keep]);
            git(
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

        fn git(dir: &Path, args: &[&str]) {
            assert!(Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success());
        }

        #[test]
        fn only_the_directory_the_commit_holds_is_reported_as_tracked() {
            let root = project("coverage", "test-results");
            let project = Project::open(root.path());
            assert_eq!(project.tracked(&["coverage", "test-results"]), ["coverage"]);
        }

        #[test]
        fn a_root_that_is_not_a_repository_tracks_nothing() {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("coverage")).unwrap();
            let project = Project::open(root.path());
            assert_eq!(project.tracked(&["coverage"]), [] as [&str; 0]);
            assert_eq!(project.tracked(&[]), [] as [&str; 0]);
        }

        #[test]
        fn a_repository_with_no_commit_yet_tracks_nothing() {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("coverage")).unwrap();
            git(root.path(), &["init", "--quiet", "."]);
            let project = Project::open(root.path());
            assert_eq!(project.tracked(&["coverage"]), [] as [&str; 0]);
        }
    }
}

/// Which tool versions the project pins.
pub mod toolchain {
    use crate::model::recipe::{Recipe, ToolName, ToolVersion};
    use crate::recipe::gap::{Gap, GapKey};
    use crate::recipe::infer::{Confidence, Project, Proposal};

    const PIN_FILES: &[(&str, &str)] = &[
        (".nvmrc", "node"),
        (".node-version", "node"),
        (".tool-versions", "asdf"),
        ("mise.toml", "mise"),
        (".mise.toml", "mise"),
        (".python-version", "python"),
    ];

    const RUST_TOOLCHAIN: &[&str] = &["rust-toolchain.toml", "rust-toolchain"];

    const RUST: &str = "rust";

    /// Propose `toolchain`, or raise [`GapKey::Toolchain`] when the project pins nothing.
    #[must_use]
    pub fn infer(project: &Project, _so_far: &Recipe) -> Proposal {
        let mut proposal = Proposal::default();
        let mut pin_files: Vec<(String, String)> = PIN_FILES
            .iter()
            .filter_map(|(file, tool)| Some(((*tool).to_owned(), project.read_pin(file)?)))
            .collect();
        if let Some(channel) = rust_channel(project) {
            pin_files.push((RUST.to_owned(), channel));
        }
        for (tool, version) in pin_files {
            if let Some(pin) = pin(&tool, &version) {
                proposal.recipe.toolchain.insert(pin.0, pin.1);
                proposal = proposal.sure("toolchain", Confidence::High);
            }
        }
        for (name, version) in manifest_pins(project) {
            if let Some(pin) = pin(&name, &version) {
                proposal.recipe.toolchain.insert(pin.0, pin.1);
                proposal.confidence.entry(String::from("toolchain")).or_insert(Confidence::Medium);
            }
        }
        if proposal.recipe.toolchain.is_empty() {
            proposal = proposal.gap(Gap::new(GapKey::Toolchain));
        }
        proposal
    }

    fn rust_channel(project: &Project) -> Option<String> {
        let file = project.first_existing(RUST_TOOLCHAIN)?;
        let stated = project
            .read_toml(file)
            .and_then(|table| Some(table.get("toolchain")?.get("channel")?.as_str()?.to_owned()));
        stated.or_else(|| project.read_pin(file).filter(|line| !line.starts_with('[')))
    }

    fn manifest_pins(project: &Project) -> Vec<(String, String)> {
        let mut pins: Vec<(String, String)> = project
            .engines()
            .into_iter()
            .map(|(tool, version)| (format!("engines.{tool}"), version))
            .collect();
        for (name, read) in MANIFEST_PINS {
            if let Some(version) = read(project) {
                pins.push(((*name).to_owned(), version));
            }
        }
        pins
    }

    type ManifestPin = (&'static str, fn(&Project) -> Option<String>);

    const MANIFEST_PINS: &[ManifestPin] = &[
        ("cargo.rust", rust_version),
        ("pyproject.python", requires_python),
        ("gomod.go", go_directive),
    ];

    fn rust_version(project: &Project) -> Option<String> {
        let manifest = project.read_toml("Cargo.toml")?;
        let read = |table: &str| {
            manifest
                .get(table)
                .and_then(
                    |value| if table == "workspace" { value.get("package") } else { Some(value) },
                )
                .and_then(|package| package.get("rust-version"))
                .and_then(|version| version.as_str())
                .map(str::to_owned)
        };
        read("package").or_else(|| read("workspace"))
    }

    fn requires_python(project: &Project) -> Option<String> {
        project
            .read_toml("pyproject.toml")?
            .get("project")?
            .get("requires-python")?
            .as_str()
            .map(str::to_owned)
    }

    fn go_directive(project: &Project) -> Option<String> {
        let text = project.read("go.mod")?;
        text.lines()
            .filter_map(|line| line.strip_prefix("go "))
            .map(str::trim)
            .find(|version| !version.is_empty())
            .map(str::to_owned)
    }

    fn pin(tool: &str, version: &str) -> Option<(ToolName, ToolVersion)> {
        Some((ToolName::parse(tool).ok()?, ToolVersion::parse(version).ok()?))
    }
}
