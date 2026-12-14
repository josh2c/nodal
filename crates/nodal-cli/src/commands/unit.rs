//! Consolidated submodules for `crates/nodal-cli/src/commands`.

/// `nodal new`: make a unit, its branch and a home to work in.
pub mod new {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::Arc;

    use clap::Args;
    use nodal_core::lifecycle::ops::new::{self, Request};
    use nodal_core::model::{BranchName, Epistemic, Objective, Slug};
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::entry;
    use nodal_core::store::Store;
    use nodal_core::substrate::{self, Reporter};

    use crate::commands::context;

    /// Arguments of `nodal new`.
    #[derive(Debug, Args)]
    pub struct New {
        /// What the unit is for. The handle is derived from it unless `--name` says.
        #[arg(value_name = "OBJECTIVE")]
        pub objective: Option<String>,

        /// The handle to give the unit, instead of deriving one.
        #[arg(long, value_name = "SLUG")]
        pub name: Option<String>,

        /// The branch the work starts from.
        #[arg(long, value_name = "BRANCH")]
        pub from: Option<String>,

        /// Start the unit at this checkout's HEAD with its uncommitted work copied in:
        /// staged as staged, unstaged as unstaged, untracked as untracked. The checkout is
        /// left exactly as it was.
        #[arg(long, conflicts_with = "from")]
        pub carry: bool,

        /// A directory in the project. Defaults to the working directory.
        #[arg(long, value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl New {
        /// Create the unit, report what it was given, and offer the home to the shell.
        ///
        /// # Errors
        /// Propagates a branch another open unit holds, a home that would overlap a tree
        /// Nodal knows, whatever `--carry` refused, and whatever Git, the filesystem or the
        /// registry reported.
        pub fn run(&self, store: &mut Store, hooks: bool) -> nodal_core::Result<ExitCode> {
            let (text, home) = self.made(store, hooks, Format::from_json_flag(self.json))?;
            crate::commands::emit(&text)?;
            if let Some(home) = home {
                entry::ask_to_enter(&home)?;
            }
            Ok(ExitCode::SUCCESS)
        }

        /// Make the unit and render the report, without offering to enter the home.
        ///
        /// # Errors
        /// Whatever the create reported.
        pub fn made(
            &self,
            store: &mut Store,
            hooks: bool,
            format: Format,
        ) -> nodal_core::Result<(String, Option<PathBuf>)> {
            let progress: Arc<dyn Reporter> = substrate::sink(self.json);
            let report = new::create(store, &self.request(hooks)?, &progress)?;
            let home = report.unit.environment.as_ref().map(|environment| environment.home.clone());
            if let Some(home) = &home {
                context::refresh_at(store, home);
            }
            Ok((output::render(&report, format)?, home))
        }

        fn request(&self, hooks: bool) -> nodal_core::Result<Request> {
            Ok(Request {
                source: self.path.clone().unwrap_or_else(|| PathBuf::from(".")),
                objective: self.objective.as_deref().map(Objective::parse).transpose()?,
                objective_epistemic: Epistemic::Stated,
                name: self.name.as_deref().map(Slug::parse).transpose()?,
                parent_branch: self.from.as_deref().map(BranchName::parse).transpose()?,
                hooks,
                carry: self.carry,
            })
        }
    }
}

/// `nodal ls`: every unit of the project, and what each one needs next.
pub mod ls {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::context::survey::{self, Snapshot};
    use nodal_core::doctor::intent;
    use nodal_core::lifecycle::ops::new;
    use nodal_core::lifecycle::states;
    use nodal_core::model::{Project, ProjectName, Timestamp};
    use nodal_core::output::view::{UnitList, Verdict, WorktreeRow};
    use nodal_core::output::{self, Format};
    use nodal_core::paths;
    use nodal_core::runtime::{entry, lock, ls, processes, verdict};
    use nodal_core::store::Store;

    use crate::commands::context;

    /// Arguments of `nodal ls`.
    #[derive(Debug, Default, Args)]
    pub struct Ls {
        /// A directory in the project. Defaults to the working directory.
        #[arg(value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    /// One reading of a project: the survey every home was asked for, and the list built
    /// from it.
    pub struct Listing {
        /// The project the units belong to.
        pub project: Project,
        /// What every unit's home answered, once.
        pub surveyed: Vec<Snapshot>,
        /// The rows, ordered as the list prints them.
        pub list: UnitList,
    }

    impl Listing {
        /// Record the units the reading found merged, and show them so.
        pub fn settle(&mut self, store: &Store) {
            let notes = states::settle(store.conn(), &mut self.list.units, self.list.now);
            self.list.notes.extend(notes);
        }

        /// Write every unit's memory again, from the survey the rows were built from.
        pub fn compile(&self) {
            context::compile(&self.project, &self.surveyed);
        }
    }

    /// What a directory turned out to be.
    pub enum Reading {
        /// A project the registry holds units of.
        Listed(Box<Listing>),
        /// A project declared by a `nodal.toml` and holding no units yet, with whatever
        /// worktrees its repository names.
        Declared(Box<UnitList>),
        /// A checkout Nodal holds nothing about, and the verdict on its worktrees.
        Checkout(Box<Verdict>),
        /// A directory that is no project of Nodal's and no checkout either.
        Unknown,
    }

    impl Ls {
        /// Print every unit of the project the directory is in.
        ///
        /// # Errors
        /// [`nodal_core::Error::ProjectNotFound`] when the directory is in no project Nodal
        /// records, and whatever the registry or Git reported.
        pub fn run(&self, store: Option<&Store>) -> nodal_core::Result<ExitCode> {
            let text = self.rendered(store, Format::from_json_flag(self.json))?;
            crate::commands::emit(&text)?;
            Ok(ExitCode::SUCCESS)
        }

        /// What this command writes, in the format asked for.
        ///
        /// # Errors
        /// Whatever the registry or Git reported, and [`verdict::nowhere`] for a directory
        /// that is neither a project nor a checkout.
        pub fn rendered(
            &self,
            store: Option<&Store>,
            format: Format,
        ) -> nodal_core::Result<String> {
            let path = self.directory()?;
            match self.read(store)? {
                Reading::Listed(mut listing) => {
                    if let Some(store) = store {
                        listing.settle(store);
                        listing.compile();
                    }
                    output::render(&listing.list, format)
                }
                Reading::Declared(empty) => output::render(empty.as_ref(), format),
                Reading::Checkout(seen) => output::render(seen.as_ref(), format),
                Reading::Unknown => Err(verdict::nowhere(&path)),
            }
        }

        pub(crate) fn nothing_yet(project: ProjectName, root: &Path) -> UnitList {
            let now = Timestamp::now();
            let sessions = intent::config_directory();
            let worktrees = verdict::read(root, sessions.as_deref(), Some(project.clone()), now)
                .map(|seen| seen.rows)
                .unwrap_or_default();
            UnitList {
                project,
                now,
                units: Vec::new(),
                worktrees,
                notes: vec![String::from(
                    "nodal.toml is here and no unit has been made yet; run `nodal new \"<what \
                     the work is>\"` to make the first",
                )],
            }
        }

        /// What the directory is: a recorded project, a declared one, or neither.
        ///
        /// # Errors
        /// Whatever the registry or Git reported.
        pub fn read(&self, store: Option<&Store>) -> nodal_core::Result<Reading> {
            let path = self.directory()?;
            let recorded = match store {
                Some(store) => entry::project_at(store.conn(), &path)?,
                None => None,
            };
            let Some(project) = recorded else {
                if let Some(root) = entry::declared_at(&path) {
                    let named = new::name_of(&root);
                    return Ok(Reading::Declared(Box::new(Self::nothing_yet(named, &root))));
                }
                return Ok(Self::checkout(&path));
            };
            let now = Timestamp::now();
            let Some(store) = store else { return Ok(Self::checkout(&path)) };
            let surveyed = survey::project(store.conn(), &project)?;
            let held = Self::holders(store, &project, now)?;
            let mut list = ls::rows(&surveyed, &processes::Live, &project, &held, now);
            list.worktrees = Self::foreign(&project, &surveyed, now);
            Ok(Reading::Listed(Box::new(Listing { project, surveyed, list })))
        }

        fn holders(
            store: &Store,
            project: &nodal_core::model::Project,
            now: Timestamp,
        ) -> nodal_core::Result<ls::Held> {
            let held = lock::live(store.conn(), &project.root, now)?;
            ls::Held::of(store.conn(), &held, lock::idle_hours(&project.root), &processes::Live)
        }

        fn checkout(path: &Path) -> Reading {
            let Some(root) = verdict::checkout_at(path) else { return Reading::Unknown };
            let sessions = intent::config_directory();
            match verdict::read(&root, sessions.as_deref(), None, Timestamp::now()) {
                Ok(seen) => Reading::Checkout(Box::new(seen)),
                Err(error) => {
                    tracing::debug!(%error, "the checkout's record of its worktrees could not be read");
                    Reading::Unknown
                }
            }
        }

        fn foreign(project: &Project, surveyed: &[Snapshot], now: Timestamp) -> Vec<WorktreeRow> {
            let sessions = intent::config_directory();
            let Ok(seen) = verdict::read(&project.root, sessions.as_deref(), None, now) else {
                return Vec::new();
            };
            let homes: HashSet<PathBuf> = surveyed
                .iter()
                .filter_map(|subject| subject.home.as_ref())
                .map(|environment| paths::resolve(&environment.home))
                .collect();
            seen.rows.into_iter().filter(|row| !homes.contains(&row.path)).collect()
        }

        /// Render the list in the format the arguments asked for.
        ///
        /// # Errors
        /// [`nodal_core::Error::Render`] when the list cannot be encoded as JSON.
        pub fn print<A: output::Render>(&self, answer: &A) -> nodal_core::Result<ExitCode> {
            output::write(answer, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }

        fn directory(&self) -> nodal_core::Result<PathBuf> {
            match &self.path {
                Some(given) => Ok(given.clone()),
                None => std::env::current_dir().map_err(nodal_core::Error::io(".")),
            }
        }
    }
}

/// `nodal show`: one unit in full, and its memory written again.
pub mod show {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::context::survey;
    use nodal_core::lifecycle::states;
    use nodal_core::model::Timestamp;
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::{entry, lock, ls, processes, show};
    use nodal_core::store::Store;
    use nodal_core::substrate::build::ThisHost;
    use nodal_core::substrate::tools;

    use crate::commands::context;

    /// Arguments of `nodal show`.
    #[derive(Debug, Args)]
    pub struct Show {
        /// The unit's handle. Defaults to the unit the working directory is in.
        #[arg(value_name = "UNIT")]
        pub unit: Option<String>,

        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Show {
        /// Print everything known about the unit, and write its memory again.
        ///
        /// # Errors
        /// [`nodal_core::Error::UnitNotFound`] when no unit has the handle, and whatever
        /// the registry or Git reported.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let text = self.rendered(store, Format::from_json_flag(self.json))?;
            crate::commands::emit(&text)?;
            Ok(ExitCode::SUCCESS)
        }

        /// What this command writes, in the format asked for.
        ///
        /// # Errors
        /// [`nodal_core::Error::UnitNotFound`] when no unit has the handle, and whatever
        /// the registry or Git reported.
        pub fn rendered(&self, store: &Store, format: Format) -> nodal_core::Result<String> {
            let cwd = std::env::current_dir().map_err(nodal_core::Error::io("."))?;
            let unit = entry::unit_named(store.conn(), self.unit.as_deref(), &cwd)?;
            let project = entry::project_of_unit(store.conn(), &unit)?;
            let now = Timestamp::now();
            let surveyed = survey::project(store.conn(), &project)?;
            let held = ls::Held::of(
                store.conn(),
                &lock::live(store.conn(), &project.root, now)?,
                lock::idle_hours(&project.root),
                &processes::Live,
            )?;
            let mut listed = ls::rows(&surveyed, &processes::Live, &project, &held, now);
            states::settle(store.conn(), &mut listed.units, now);
            let recipe = nodal_core::recipe::load(&project.root)?.recipe;
            let pinned = tools::readings(&recipe, &ThisHost);
            let answer = show::detail(store.conn(), listed, &unit, pinned)?;
            context::compile(&project, &surveyed);
            output::render(&answer, format)
        }
    }
}

/// `nodal explain`: why one unit is the way it is.
pub mod explain {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::model::Timestamp;
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::{entry, explain};
    use nodal_core::store::{Store, projects};

    /// Arguments of `nodal explain`.
    #[derive(Debug, Args)]
    pub struct Explain {
        /// The unit's handle, or a directory in it. Defaults to the unit the working
        /// directory is in.
        #[arg(value_name = "UNIT")]
        pub unit: Option<String>,

        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Explain {
        /// Print where the unit's home came from, what it did not receive, what was removed
        /// from it and where its ports came from.
        ///
        /// # Errors
        /// [`nodal_core::Error::UnitNotFound`] when no unit has that handle,
        /// [`nodal_core::Error::UnitNotMaterialized`] when it has no home on any host, and
        /// whatever the registry or the recipe reader reported.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let unit = entry::unit_named(store.conn(), self.unit.as_deref(), &cwd)?;
            let project = projects::get(store.conn(), unit.project_id)?.ok_or_else(|| {
                nodal_core::Error::StoreMissingRow {
                    table: "project",
                    id: unit.project_id.to_string(),
                }
            })?;
            let answer = explain::explain(store.conn(), &project, &unit, Timestamp::now())?;
            output::write(&answer, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `nodal adopt`: make a unit of a checkout that is already there, or of a branch.
pub mod adopt {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::Arc;

    use clap::Args;
    use nodal_core::doctor;
    use nodal_core::lifecycle::ops::adopt::{self, Request};
    use nodal_core::model::{Objective, Slug};
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::entry;
    use nodal_core::store::Store;
    use nodal_core::substrate::{self, Reporter};

    /// Arguments of `nodal adopt`.
    #[derive(Debug, Args)]
    pub struct Adopt {
        /// A branch of the project, or the directory of a checkout.
        #[arg(value_name = "BRANCH-OR-PATH", required_unless_present = "all")]
        pub target: Option<String>,

        /// Adopt every worktree of the project. Skip the main checkout and any already a
        /// unit, and say so.
        #[arg(long, conflicts_with_all = ["target", "name", "objective"])]
        pub all: bool,

        /// Make the checkout a unit where it stands, writing only `.nodal/` and `.envrc`
        /// and hiding both from Git. Required for a directory: Nodal does not move a
        /// checkout somebody is working in.
        #[arg(long)]
        pub in_place: bool,

        /// What the unit is for. Without it, a checkout an agent tool made is asked what
        /// its first session was started to do.
        #[arg(short = 'm', long, value_name = "TEXT")]
        pub objective: Option<String>,

        /// The handle to give the unit, instead of deriving one from the branch.
        #[arg(long, value_name = "SLUG")]
        pub name: Option<String>,

        /// A directory in the project. Defaults to the working directory.
        #[arg(long, value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Adopt {
        /// Adopt the target, report the unit it became, and offer its home to the shell.
        ///
        /// # Errors
        /// Propagates a target that cannot become a unit, a branch another open unit holds,
        /// and whatever Git, the filesystem or the registry reported.
        pub fn run(&self, store: &mut Store, hooks: bool) -> nodal_core::Result<ExitCode> {
            let progress: Arc<dyn Reporter> = substrate::sink(self.json);
            let request = self.request(hooks)?;
            let format = Format::from_json_flag(self.json);
            if self.all {
                let report = adopt::adopt_all(store, &request, &progress)?;
                output::write(&report, format, &mut std::io::stdout())?;
                return Ok(if report.failed() { ExitCode::FAILURE } else { ExitCode::SUCCESS });
            }
            let report = adopt::adopt(store, &request, &progress)?;
            output::write(&report, format, &mut std::io::stdout())?;
            if let Some(environment) = &report.unit.environment {
                entry::ask_to_enter(&environment.home)?;
            }
            Ok(ExitCode::SUCCESS)
        }

        fn request(&self, hooks: bool) -> nodal_core::Result<Request> {
            Ok(Request {
                target: self.target.clone().unwrap_or_default(),
                cwd: self.path.clone().unwrap_or_else(|| PathBuf::from(".")),
                in_place: self.in_place,
                objective: self.objective.as_deref().map(Objective::parse).transpose()?,
                name: self.name.as_deref().map(Slug::parse).transpose()?,
                sessions: doctor::intent::config_directory(),
                hooks,
            })
        }
    }
}

/// `nodal cd`: print the home a target names, and ask a waiting shell to enter it.
pub mod cd {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::model::Timestamp;
    use nodal_core::runtime::{entry, lock};
    use nodal_core::store::Store;

    /// Arguments of `nodal cd`.
    #[derive(Debug, Args)]
    pub struct Cd {
        /// A unit's slug, or a directory. Defaults to the home the shell is in.
        #[arg(value_name = "UNIT")]
        pub target: Option<String>,

        /// Take the write lock from the actor who holds it, and record the hand-off.
        #[arg(long)]
        pub take: bool,
    }

    impl Cd {
        /// Resolve the target, take the write on it, and print it.
        ///
        /// # Errors
        /// Propagates a target that names no home, a registry that cannot be read, and
        /// [`nodal_core::Error::UnitLocked`] when another actor holds the unit.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let cwd = std::env::current_dir().map_err(nodal_core::Error::io("."))?;
            let home = entry::home(self.target.as_deref(), &cwd, store.conn())?;
            lock::claim(store.conn(), &home, self.take, Timestamp::now())?;
            entry::ask_to_enter(&home)?;
            println!("{}", home.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `nodal shell`: become a shell that carries the unit's environment.
pub mod shell {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::env::files;
    use nodal_core::model::Timestamp;
    use nodal_core::runtime::{lock, shell};
    use nodal_core::store::Store;

    /// Arguments of `nodal shell`.
    #[derive(Debug, Args)]
    pub struct Shell {
        /// A directory in the unit's home. Defaults to the working directory.
        #[arg(value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Take the write lock from the actor who holds it, and record the hand-off.
        #[arg(long)]
        pub take: bool,
    }

    impl Shell {
        /// Find the home, take the write on it, and replace this process with the shell.
        ///
        /// # Errors
        /// Propagates a directory that is not a unit home, a shell that cannot start, and
        /// [`nodal_core::Error::UnitLocked`] when another actor holds the unit.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let start = self.path.clone().unwrap_or_else(|| PathBuf::from("."));
            let home = files::find_home(&start)?;
            lock::claim(store.conn(), &home, self.take, Timestamp::now())?;
            let entry = shell::plan(&home)?;
            shell::enter(&entry).map(|never| match never {})
        }
    }
}

/// `nodal run`: run a command in the unit's environment and record that it ran.
pub mod run {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::Error;
    use nodal_core::env::files;
    use nodal_core::model::Timestamp;
    use nodal_core::runtime::run::Mode;
    use nodal_core::runtime::{lock, run, sessions};
    use nodal_core::store::Store;

    use crate::commands::context;

    /// Arguments of `nodal run`.
    #[derive(Debug, Args)]
    pub struct Run {
        /// The command and its arguments.
        #[arg(
            value_name = "COMMAND",
            required = true,
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        pub argv: Vec<String>,

        /// Give the command a process group of its own, owned by the unit. `nodal reclaim`
        /// stops the whole group.
        #[arg(long)]
        pub tether: bool,

        /// Take the write lock from the actor who holds it, and record the hand-off.
        #[arg(long)]
        pub take: bool,
    }

    impl Run {
        /// Take the write on the home, run the command, then bring the sessions up to date.
        ///
        /// # Errors
        /// Propagates a directory that is not a unit home, a command that cannot start, and
        /// [`nodal_core::Error::UnitLocked`] when another actor holds the unit.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let cwd = std::env::current_dir().map_err(Error::io("."))?;
            let home = files::find_home(&cwd)?;
            lock::claim(store.conn(), &home, self.take, Timestamp::now())?;
            let ran = run::execute(&home, &cwd, &self.argv, Some(store.conn()), self.mode())?;
            sessions::observe_quietly(store.conn());
            context::refresh_at(store, &home);
            if let Some(pgid) = ran.tether {
                eprintln!("nodal: the tether is still running as process group {pgid}");
            }
            Ok(ExitCode::from(u8::try_from(ran.code.unwrap_or(1)).unwrap_or(1)))
        }

        const fn mode(&self) -> Mode {
            if self.tether { Mode::Tether } else { Mode::Plain }
        }
    }
}

/// `nodal handoff`: leave a note for whoever continues a unit.
pub mod handoff {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::{entry, handoff};
    use nodal_core::store::Store;

    /// Arguments of `nodal handoff`.
    #[derive(Debug, Args)]
    pub struct Handoff {
        /// The unit's handle. Defaults to the unit the working directory is in.
        #[arg(long, value_name = "UNIT")]
        pub unit: Option<String>,

        /// What to leave for whoever continues the unit.
        #[arg(value_name = "TEXT")]
        pub text: String,

        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Handoff {
        /// Record the handoff and print what was recorded.
        ///
        /// # Errors
        /// [`nodal_core::Error::UnitNotFound`] when no unit has the handle,
        /// [`nodal_core::Error::EmptyHandoff`] when the text says nothing, and whatever the
        /// registry reported.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let text = self.rendered(store, Format::from_json_flag(self.json))?;
            crate::commands::emit(&text)?;
            Ok(ExitCode::SUCCESS)
        }

        /// What this command writes, in the format asked for.
        ///
        /// # Errors
        /// Whatever the registry reported, and the refusal of a handoff that says nothing.
        pub fn rendered(&self, store: &Store, format: Format) -> nodal_core::Result<String> {
            let cwd = std::env::current_dir().map_err(nodal_core::Error::io("."))?;
            let unit = entry::unit_named(store.conn(), self.unit.as_deref(), &cwd)?;
            let log = handoff::state(store.conn(), &unit, &self.text)?;
            output::render(&log, format)
        }
    }
}

/// Where a command writes the units' memories again.
pub mod context {
    use std::path::Path;

    use nodal_core::context;
    use nodal_core::context::survey::Snapshot;
    use nodal_core::model::Project;
    use nodal_core::runtime::entry;
    use nodal_core::store::Store;

    /// Write the memory of every unit of `project`.
    pub fn refresh(store: &Store, project: &Project) {
        match context::refresh(store.conn(), project) {
            Ok(report) => context::report_notes(&report),
            Err(error) => eprintln!("nodal: context: {error}"),
        }
    }

    /// The same, from a survey the caller has already taken.
    pub fn compile(project: &Project, surveyed: &[Snapshot]) {
        context::report_notes(&context::compile(project, surveyed));
    }

    /// The same, for the project a path is in. A path in no project writes nothing.
    pub fn refresh_at(store: &Store, path: &Path) {
        match context::refresh_at(store.conn(), path) {
            Ok(report) => context::report_notes(&report),
            Err(error) => eprintln!("nodal: context: {error}"),
        }
    }

    /// The project of the unit a command names, read before the operation runs.
    #[must_use]
    pub fn project_of(store: &Store, target: Option<&str>, cwd: &Path) -> Option<Project> {
        entry::unit_named(store.conn(), target, cwd)
            .ok()
            .and_then(|unit| entry::project_of_unit(store.conn(), &unit).ok())
            .or_else(|| entry::project_at(store.conn(), cwd).ok().flatten())
    }
}

/// `nodal env`: what the home you are in is activated with.
pub mod env {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::env::files;
    use nodal_core::model::Timestamp;
    use nodal_core::output::view::EnvReport;
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::{Shell, lock, shells};
    use nodal_core::store::Store;

    /// Arguments of `nodal env`.
    #[derive(Debug, Args)]
    pub struct Env {
        /// A directory in the unit's home. Defaults to the working directory.
        #[arg(value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Print the assignments for a shell to evaluate.
        #[arg(long)]
        pub export: bool,

        /// Which shell the assignments are for. Defaults to bash and zsh.
        #[arg(long, value_name = "SHELL", requires = "export")]
        pub shell: Option<String>,

        /// Print the report as JSON. Names and origins only, never a value.
        #[arg(long, conflicts_with = "export")]
        pub json: bool,
    }

    impl Env {
        /// Find the home, then report it or print its variables.
        ///
        /// # Errors
        /// Propagates a directory that is not a unit home, and files that cannot be read.
        pub fn run(&self, store: Option<&Store>) -> nodal_core::Result<ExitCode> {
            let start = self.path.clone().unwrap_or_else(|| PathBuf::from("."));
            let home = files::find_home(&start)?;
            if self.export {
                if let Some(store) = store {
                    lock::touch(store.conn(), &home, Timestamp::now())?;
                }
                let shell = match &self.shell {
                    Some(name) => Shell::parse(name)?,
                    None => Shell::default(),
                };
                print!("{}", shells::assignments(shell, &nodal_core::env::entering(&home)?));
                return Ok(ExitCode::SUCCESS);
            }
            let report = EnvReport::from_manifest(&files::read_manifest(&home)?, Timestamp::now());
            output::write(&report, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `nodal ps`: what is running on this host, and which unit it belongs to.
pub mod ps {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::model::Timestamp;
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::{processes, ps};
    use nodal_core::services::docker;
    use nodal_core::store::Store;

    /// Arguments of `nodal ps`.
    #[derive(Debug, Args)]
    pub struct Ps {
        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Ps {
        /// Read every signal this host has and print what each one attributed.
        ///
        /// # Errors
        /// Propagates a registry that cannot be read. A signal that cannot run is a note in
        /// the answer, not a failure: a host with no Docker daemon still reports its
        /// processes and its ports.
        pub fn run(&self, store: &Store) -> nodal_core::Result<ExitCode> {
            let host = nodal_core::model::HostName::current();
            let answer =
                ps::observe(store.conn(), &processes::Live, &docker::Cli, &host, Timestamp::now())?;
            output::write(&answer, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
