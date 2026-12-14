//! Consolidated submodules for `crates/nodal-cli/src/commands`.

/// `nodal init`: write the project's `nodal.toml`, with a line for every gap.
pub mod init {
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    use clap::{Args, ValueEnum};
    use nodal_core::adapters::mcp;
    use nodal_core::adapters::settings::Scope;
    use nodal_core::adapters::{claude_code, settings};
    use nodal_core::lifecycle::hooks;
    use nodal_core::output::view::InitReport;
    use nodal_core::output::{self, Format};
    use nodal_core::recipe;
    use nodal_core::workspace::home;
    use nodal_core::workspace::shared;
    use nodal_core::workspace::sharing::Sharing;

    /// Arguments of `nodal init`.
    #[derive(Debug, Args)]
    #[allow(
        clippy::struct_excessive_bools,
        reason = "a flag is a bool, and this is the list of the command's flags"
    )]
    pub struct Init {
        /// The project root. Defaults to the working directory.
        #[arg(value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Rewrite an existing `nodal.toml`, keeping the keys it already sets.
        #[arg(long)]
        pub force: bool,

        /// Print what would be written and write nothing.
        #[arg(long)]
        pub print: bool,

        /// Print the plan as JSON.
        #[arg(long)]
        pub json: bool,

        /// Make the state root one a group shares, so that every account in that group
        /// sees one list. Give it a group name or a group number. Run it once per host;
        /// every command after it reads the root's own mode and needs no flag.
        #[arg(long, value_name = "GROUP")]
        pub shared: Option<String>,

        /// Ask the state root again whether nodal can share file blocks there, and record
        /// the answer. What a person runs after they move the state root, or after they fix
        /// what stopped the question being put.
        #[arg(long)]
        pub reprobe: bool,

        /// What to do about the Claude Code integration.
        #[command(flatten)]
        pub claude: Claude,
    }

    /// The two flags about the Claude Code hooks, in their own group because they are the
    /// only pair that writes anywhere but `nodal.toml`.
    #[derive(Debug, Args)]
    pub struct Claude {
        /// Install the Claude Code hooks. `user` writes your own settings file, `project`
        /// writes this project's.
        #[arg(long = "claude-hooks", value_name = "SCOPE", num_args = 0..=1,
              default_missing_value = "user", value_enum)]
        pub install: Option<Where>,

        /// Accepted and does nothing. `nodal init` installs no hook unless asked to.
        #[arg(long = "no-claude-hooks", conflicts_with = "install", hide = true)]
        pub none: bool,
    }

    /// Which settings file `--claude-hooks` writes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
    pub enum Where {
        /// The person's own settings file, which applies in every project on this machine.
        User,
        /// This project's settings file, which a person may commit.
        Project,
    }

    impl From<Where> for Scope {
        fn from(chosen: Where) -> Self {
            match chosen {
                Where::User => Self::User,
                Where::Project => Self::Project,
            }
        }
    }

    const PROJECT_COST: &str = "these hooks end a claude code session on a machine that has no nodal \
                                on its PATH; --claude-hooks alone writes your own settings instead";

    impl Init {
        fn say_what_the_state_root_can_do(&self) -> nodal_core::Result<()> {
            let root = home::directory()?;
            let record =
                if self.reprobe { Sharing::reprobe(&root) } else { Sharing::ensure(&root) };
            if let Some(line) = record.advice() {
                eprintln!("nodal: {line}");
            }
            Ok(())
        }

        fn hand_the_root_to_a_group(&self) -> nodal_core::Result<()> {
            let Some(name) = self.shared.as_deref() else { return Ok(()) };
            let group = shared::group(name)?;
            let made = shared::share(&home::directory()?, &group)?;
            for line in made.lines() {
                eprintln!("nodal: {line}");
            }
            Ok(())
        }

        /// Infer the recipe, then print it or write it.
        ///
        /// # Errors
        /// Propagates a recipe that cannot be read, and a file that cannot be written.
        pub fn run(&self) -> nodal_core::Result<ExitCode> {
            self.hand_the_root_to_a_group()?;
            let root = self.path.clone().unwrap_or_else(|| PathBuf::from("."));
            let plan = recipe::plan_init(&root)?;
            if let Some(disagreement) = &plan.disagreement {
                eprintln!("nodal: {disagreement}");
            }
            let report = InitReport::from_plan(&plan);
            if self.json {
                return write(&report, Format::Json);
            }
            if self.print {
                print!("{}", plan.contents);
                return Ok(ExitCode::SUCCESS);
            }
            for line in report.warning() {
                eprintln!("nodal: {line}");
            }
            recipe::apply_init(&plan, self.force)?;
            approve(&plan)?;
            self.say_what_the_state_root_can_do()?;
            self.offer(root_of(&plan))?;
            write(&report, Format::Human)
        }
    }

    fn approve(plan: &recipe::InitPlan) -> nodal_core::Result<()> {
        let count = hooks::approve(&home::directory()?, root_of(plan), &plan.hooks)?;
        if count > 0 {
            eprintln!("nodal: approved {count} hook command(s) declared by this project");
        }
        Ok(())
    }

    impl Init {
        fn offer(&self, root: &Path) -> nodal_core::Result<()> {
            let Some(chosen) = self.claude.install else { return Ok(()) };
            let scope = Scope::from(chosen);
            let file = match scope {
                Scope::User => settings::user_path(&home::user()?),
                Scope::Project => {
                    eprintln!("nodal: {PROJECT_COST}");
                    settings::path(root)
                }
            };
            settings::parsed(&claude_code::read(&file)?)?;
            mcp::readable(root)?;
            let Some(done) = claude_code::install(&file, scope)? else {
                eprintln!("nodal: {} already declares the hooks", file.display());
                return Self::declare(root);
            };
            eprintln!(
                "nodal: wrote {} Claude Code hooks into {} ({} scope)",
                done.events.len(),
                done.path.display(),
                done.scope.name()
            );
            Self::declare(root)
        }

        fn declare(root: &Path) -> nodal_core::Result<()> {
            let Some(file) = mcp::install(root)? else {
                eprintln!(
                    "nodal: {} already declares the nodal tool server",
                    mcp::path(root).display()
                );
                return Ok(());
            };
            eprintln!("nodal: declared the nodal tool server in {}", file.display());
            eprintln!(
                "nodal: it runs `{} mcp`, so whoever opens this project needs {0} on their PATH",
                mcp::COMMAND
            );
            Ok(())
        }
    }

    fn root_of(plan: &recipe::InitPlan) -> &Path {
        plan.path.parent().unwrap_or_else(|| Path::new("."))
    }

    fn write(report: &InitReport, format: Format) -> nodal_core::Result<ExitCode> {
        output::write(report, format, &mut std::io::stdout())?;
        Ok(ExitCode::SUCCESS)
    }
}

/// `nodal base`: the warm bases this machine keeps for a project.
pub mod base {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::Arc;

    use clap::{Args, Subcommand};
    use nodal_core::git::Git;
    use nodal_core::lifecycle::ops::new::ensure_project;
    use nodal_core::model::recipe::Recipe;
    use nodal_core::model::{Project, Timestamp};
    use nodal_core::output::view::{BaseBuild, BaseList, BaseRow, BaseSweep};
    use nodal_core::output::{self, Format, Render};
    use nodal_core::store::Store;
    use nodal_core::substrate::{self, Reporter};
    use nodal_core::workspace::home;
    use nodal_core::{Result, recipe};

    /// Arguments of `nodal base`.
    #[derive(Debug, Args)]
    pub struct Base {
        /// What to do with the project's bases.
        #[command(subcommand)]
        pub action: Action,
    }

    /// The things `nodal base` does.
    #[derive(Debug, Subcommand)]
    pub enum Action {
        /// List the bases this machine holds for the project.
        Ls(Common),
        /// Build the base this workspace needs, if there is not one already.
        Build(Build),
        /// Remove the bases the project no longer needs.
        Gc(Gc),
    }

    /// What every action takes.
    #[derive(Debug, Args)]
    pub struct Common {
        /// A directory in the project. Defaults to the working directory.
        #[arg(value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Common {
        fn root(&self) -> PathBuf {
            self.path.clone().unwrap_or_else(|| PathBuf::from("."))
        }

        fn progress(&self) -> Arc<dyn Reporter> {
            substrate::sink(self.json)
        }

        fn project(&self, store: &mut Store) -> Result<(Project, Recipe)> {
            let root = Git::open(self.root())?.top_level()?;
            let recipe = recipe::load(&root)?.recipe;
            let project = ensure_project(store, &root, &recipe)?;
            Ok((project, recipe))
        }
    }

    /// Arguments of `nodal base build`.
    #[derive(Debug, Args)]
    pub struct Build {
        /// Where and how to answer.
        #[command(flatten)]
        pub common: Common,

        /// Run the project's build command once dependencies are installed.
        #[arg(long)]
        pub warm: bool,
    }

    /// Arguments of `nodal base gc`.
    #[derive(Debug, Args)]
    pub struct Gc {
        /// Where and how to answer.
        #[command(flatten)]
        pub common: Common,

        /// One base to remove, by the identifier `nodal base ls` prints.
        #[arg(value_name = "BASE")]
        pub base: Option<String>,

        /// How many idle bases to keep. Ignored when a base is named.
        #[arg(long, value_name = "N", default_value_t = substrate::DEFAULT_KEEP)]
        pub keep: usize,
    }

    impl Base {
        /// Run the action that was asked for.
        ///
        /// # Errors
        /// Propagates whatever the registry, Git or a build step reports.
        pub fn run(&self, store: &mut Store) -> Result<ExitCode> {
            match &self.action {
                Action::Ls(common) => ls(common, store),
                Action::Build(build) => build_one(build, store),
                Action::Gc(gc) => collect(gc, store),
            }
        }
    }

    fn ls(common: &Common, store: &mut Store) -> Result<ExitCode> {
        let (project, recipe) = common.project(store)?;
        let bases = substrate::list(store, project.id, &recipe)?;
        write(&BaseList { now: Timestamp::now(), bases }, common.json)
    }

    fn build_one(args: &Build, store: &mut Store) -> Result<ExitCode> {
        let common = &args.common;
        let (project, recipe) = common.project(store)?;
        let request = substrate::Request {
            source: project.root.clone(),
            project,
            recipe,
            state_dir: home::directory()?,
            warm: args.warm,
        };
        let outcome = substrate::ensure(store, &request, &common.progress())?;
        let pins = substrate::pins(store, outcome.base.id)?;
        let readiness = substrate::warmth::of(
            &request.recipe,
            &outcome.base.path,
            substrate::warmth::Tree::Base,
        );
        let answer = BaseBuild {
            now: Timestamp::now(),
            built: outcome.built(),
            origin: outcome.origin.as_ref().map(substrate::Origin::describe),
            base: BaseRow { base: outcome.base, pins, disk_bytes: None, readiness },
        };
        write(&answer, common.json)
    }

    fn collect(args: &Gc, store: &mut Store) -> Result<ExitCode> {
        let common = &args.common;
        let (project, _) = common.project(store)?;
        let progress = common.progress();
        let removed = match &args.base {
            Some(name) => {
                let base = substrate::resolve(store, project.id, name)?;
                vec![substrate::evict(store, base.id, progress.as_ref())?]
            }
            None => substrate::gc(store, project.id, args.keep, progress.as_ref())?,
        };
        write(&BaseSweep { now: Timestamp::now(), keep: args.keep, removed }, common.json)
    }

    fn write<T: Render>(answer: &T, json: bool) -> Result<ExitCode> {
        output::write(answer, Format::from_json_flag(json), &mut std::io::stdout())?;
        Ok(ExitCode::SUCCESS)
    }
}

/// `nodal doctor`: report what this machine has left behind, and remove nothing.
pub mod doctor {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::doctor::{self, Mismatch};
    use nodal_core::model::Timestamp;
    use nodal_core::output::{self, Format};
    use nodal_core::services::docker;
    use nodal_core::setup::channel;
    use nodal_core::store::Store;
    use nodal_core::workspace::home;
    use nodal_core::workspace::sharing::Sharing;

    enum Opened {
        /// The registry, at a schema this binary knows.
        Store(Store),
        /// The registry was written by a later Nodal, so none of it was read.
        TooNew(Mismatch),
    }

    /// Arguments of `nodal doctor`.
    #[derive(Debug, Args)]
    pub struct Doctor {
        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
        /// Print every branch, not only the ones holding commits no remote has.
        #[arg(long)]
        pub all: bool,
        /// Scan repositories under these roots. With no path, scan the home directory.
        #[arg(long, num_args = 0.., value_name = "ROOT")]
        pub machine: Option<Vec<PathBuf>>,
        /// How many directory levels `--machine` walks from each root.
        #[arg(long, default_value_t = doctor::machine::DEFAULT_DEPTH, value_name = "N")]
        pub depth: usize,
    }

    impl Doctor {
        /// Read this machine and print what it holds.
        ///
        /// # Errors
        /// Propagates a registry that could not be read for any reason other than its
        /// version, and a state directory that nothing says the place of. A Docker daemon
        /// that is not there is a note in the answer, not a failure.
        pub fn run(&self, registry: nodal_core::Result<Store>) -> nodal_core::Result<ExitCode> {
            let opened = Self::open(registry)?;
            if self.machine.is_some() {
                return self.run_machine(&opened);
            }
            self.run_checkout(&opened)
        }

        fn run_checkout(&self, opened: &Opened) -> nodal_core::Result<ExitCode> {
            let source = Self::source(opened);
            let cwd = std::env::current_dir().map_err(nodal_core::Error::io("<cwd>"))?;
            let state_dir = home::directory()?;
            let sessions = doctor::intent::config_directory();
            let sharing = Sharing::read(&state_dir);
            let machine =
                doctor::Machine::here(&cwd, &state_dir, sessions.as_deref(), sharing.as_ref());
            let mut answer = doctor::survey(&source, &docker::Cli, &machine, Timestamp::now())?;
            answer.branches.expand = self.all;
            output::write(&answer, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }

        fn run_machine(&self, opened: &Opened) -> nodal_core::Result<ExitCode> {
            let source = Self::source(opened);
            let roots = self.machine_roots()?;
            let state_dir = home::directory()?;
            let request = doctor::machine::Request {
                roots: &roots,
                depth: self.depth,
                state_dir: &state_dir,
            };
            let answer = doctor::machine::survey(&source, &request, Timestamp::now())?;
            output::write(&answer, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }

        fn machine_roots(&self) -> nodal_core::Result<Vec<PathBuf>> {
            match &self.machine {
                Some(roots) if roots.is_empty() => Ok(vec![home::user()?]),
                Some(roots) => Ok(roots.clone()),
                None => Ok(vec![home::user()?]),
            }
        }

        fn source(opened: &Opened) -> doctor::Registry<'_> {
            match opened {
                Opened::Store(store) => doctor::Registry::Open(store.conn()),
                Opened::TooNew(mismatch) => doctor::Registry::TooNew(mismatch.clone()),
            }
        }

        fn open(registry: nodal_core::Result<Store>) -> nodal_core::Result<Opened> {
            match registry {
                Ok(store) => Ok(Opened::Store(store)),
                Err(nodal_core::Error::StoreTooNew { path, found, supported }) => {
                    Ok(Opened::TooNew(Mismatch {
                        path,
                        found,
                        supported,
                        upgrade: channel::read().command,
                    }))
                }
                Err(other) => Err(other),
            }
        }
    }
}

/// `nodal claude-code <event>`: the commands Claude Code's hooks run.
pub mod claude_code {
    use std::io::Write;
    use std::process::ExitCode;

    use clap::{Args, Subcommand};
    use nodal_core::adapters::claude_code::{self, Payload};
    use nodal_core::store::Store;

    /// Arguments of `nodal claude-code`.
    #[derive(Debug, Args)]
    pub struct ClaudeCode {
        /// Which event is being answered.
        #[command(subcommand)]
        pub event: Event,
    }

    /// The events Nodal answers.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
    pub enum Event {
        /// Make the unit this session will work in and print its home.
        WorktreeCreate,
        /// Print the memory of the unit this session is starting in, if it is in one.
        SessionStart,
        /// Record this session's last message as a stated handoff.
        Stop,
        /// Note that a session let go of a home. It removes nothing.
        WorktreeRemove,
    }

    impl ClaudeCode {
        /// Whether the event reads or writes the registry.
        #[must_use]
        pub const fn needs_registry(&self) -> bool {
            !matches!(self.event, Event::SessionStart)
        }

        /// Answer the event.
        ///
        /// # Errors
        /// [`nodal_core::Error::Io`] when standard input or standard output cannot be read
        /// or written. Everything else is answered rather than propagated: see the module
        /// note.
        pub fn run(&self, store: Option<&mut Store>) -> nodal_core::Result<ExitCode> {
            let payload = Payload::read(std::io::stdin())?;
            match (self.event, store) {
                (Event::WorktreeCreate, Some(store)) => create(store, &payload),
                (Event::SessionStart, _) => Ok(start(&payload)),
                (Event::Stop, Some(store)) => Ok(observe(claude_code::stop(store, &payload))),
                (Event::WorktreeRemove, Some(store)) => {
                    Ok(observe(claude_code::worktree_remove(store, &payload)))
                }
                (_, None) => Ok(ExitCode::SUCCESS),
            }
        }
    }

    fn create(store: &mut Store, payload: &Payload) -> nodal_core::Result<ExitCode> {
        match claude_code::worktree_create(store, payload) {
            Ok(home) => {
                say(&home.display().to_string())?;
                Ok(ExitCode::SUCCESS)
            }
            Err(error) => {
                eprintln!("nodal: {error}");
                say(claude_code::REFUSED)?;
                Ok(ExitCode::FAILURE)
            }
        }
    }

    fn start(payload: &Payload) -> ExitCode {
        match claude_code::session_start(payload) {
            Ok(Some(memory)) => print!("{memory}"),
            Ok(None) => {}
            Err(error) => eprintln!("nodal: {error}"),
        }
        ExitCode::SUCCESS
    }

    fn observe(outcome: nodal_core::Result<bool>) -> ExitCode {
        if let Err(error) = outcome {
            eprintln!("nodal: {error}");
        }
        ExitCode::SUCCESS
    }

    fn say(line: &str) -> nodal_core::Result<()> {
        let mut out = std::io::stdout();
        writeln!(out, "{line}").map_err(nodal_core::Error::io("<stdout>"))?;
        out.flush().map_err(nodal_core::Error::io("<stdout>"))
    }
}

/// `nodal mcp`: answer an agent's tool calls on standard input and standard output.
pub mod mcp {
    use std::process::ExitCode;

    use clap::Args;

    use crate::cli::Cli;

    /// Arguments of `nodal mcp`.
    #[derive(Debug, Args)]
    pub struct Mcp {
        /// Print the tool listing and exit, which is what `tools/list` answers.
        #[arg(long)]
        pub tools: bool,
    }

    impl Mcp {
        /// Answer requests until standard input ends.
        ///
        /// # Errors
        /// [`nodal_core::Error::Io`] when a line could not be read or an answer written.
        pub fn run(&self, cli: &Cli) -> nodal_core::Result<ExitCode> {
            if self.tools {
                crate::commands::emit(&crate::mcp::tool_listing())?;
                return Ok(ExitCode::SUCCESS);
            }
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            crate::mcp::serve(cli, &mut input, &mut output)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
