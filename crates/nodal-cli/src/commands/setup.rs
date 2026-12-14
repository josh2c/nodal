//! Consolidated submodules for `crates/nodal-cli/src/commands`.

/// `nodal shell-init`: print the shell integration for a shell, or install it.
pub mod shell_init {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::output::{self, Format};
    use nodal_core::runtime::{Shell, init};
    use nodal_core::setup::plan;
    use nodal_core::workspace::home;

    /// Arguments of `nodal shell-init`.
    #[derive(Debug, Args)]
    pub struct ShellInit {
        /// bash, zsh or fish. Defaults to the shell `$SHELL` names.
        #[arg(value_name = "SHELL")]
        pub shell: Option<String>,

        /// Write the script into Nodal's state directory and load it from the shell's
        /// start-up file. `nodal uninstall` removes both again.
        #[arg(long)]
        pub install: bool,

        /// Print the result of `--install` as JSON.
        #[arg(long, requires = "install")]
        pub json: bool,
    }

    impl ShellInit {
        /// Print the integration, or install it.
        ///
        /// # Errors
        /// [`nodal_core::Error::UnknownShell`] when the shell is named and not supported,
        /// or when nothing says which shell this is;
        /// [`nodal_core::Error::NoHomeDirectory`] when nothing says where the state
        /// directory or the start-up file is; and whatever writing either reported.
        pub fn run(&self) -> nodal_core::Result<ExitCode> {
            let shell = match &self.shell {
                Some(name) => Shell::parse(name)?,
                None => Shell::detect()
                    .ok_or_else(|| nodal_core::Error::UnknownShell { name: String::new() })?,
            };
            let binary =
                std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("nodal"));
            if !self.install {
                print!("{}", init::script(shell, &binary));
                return Ok(ExitCode::SUCCESS);
            }
            let done = plan::install(&home::directory()?, &home::user()?, shell, &binary)?;
            output::write(&done, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `nodal upgrade` and `nodal update`: how to get a newer Nodal.
pub mod upgrade {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::output::view::Upgrade as Report;
    use nodal_core::output::{self, Format};
    use nodal_core::setup::channel;

    /// Arguments of `nodal upgrade`.
    #[derive(Debug, Args)]
    pub struct Upgrade {
        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Upgrade {
        /// Print where this binary came from and the one command that upgrades it.
        ///
        /// # Errors
        /// [`nodal_core::Error::Render`] when the answer cannot be encoded as JSON.
        pub fn run(&self) -> nodal_core::Result<ExitCode> {
            let report = Report {
                version: String::from(env!("CARGO_PKG_VERSION")),
                install: channel::read(),
            };
            output::write(&report, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `nodal uninstall`: take back what Nodal put on this machine.
pub mod uninstall {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::ask;
    use nodal_core::output::{self, Format};
    use nodal_core::setup::plan::{self, Request};
    use nodal_core::workspace::home;

    fn here() -> Option<std::path::PathBuf> {
        plan::project_at(&std::env::current_dir().ok()?)
    }

    /// The two flags about Nodal's state directory.
    #[derive(Debug, Args)]
    pub struct State {
        /// Remove Nodal's state directory as well: the registry and every unit home.
        #[arg(long)]
        pub state: bool,

        /// Remove the state directory even when a home holds work nothing else has.
        #[arg(long, requires = "state")]
        pub force: bool,
    }

    /// Arguments of `nodal uninstall`.
    #[derive(Debug, Args)]
    pub struct Uninstall {
        /// Whether the state directory goes, and what may be lost with it.
        #[command(flatten)]
        pub removal: State,

        /// Remove what the summary lists without being asked. What a script uses.
        #[arg(short = 'y', long)]
        pub yes: bool,

        /// Print the summary and remove nothing.
        #[arg(long)]
        pub dry_run: bool,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Uninstall {
        /// Print what would go, ask, and then take it away.
        ///
        /// # Errors
        /// [`nodal_core::Error::NoHomeDirectory`] when nothing says where the state
        /// directory or the start-up files are, [`nodal_core::Error::InvalidValue`] when a
        /// home holds work nothing else has and `--force` was not given, and whatever
        /// reading or writing a file reported.
        pub fn run(&self) -> nodal_core::Result<ExitCode> {
            let request = self.request()?;
            let format = Format::from_json_flag(self.json);
            let plan = plan::survey(&request)?;
            if plan.is_empty() {
                output::write(&plan, format, &mut std::io::stdout())?;
                return Ok(ExitCode::SUCCESS);
            }
            output::write(&plan, format, &mut std::io::stderr())?;
            if self.dry_run {
                eprintln!("nodal: --dry-run, so nothing was done");
                return Ok(ExitCode::SUCCESS);
            }
            if !plan.is_permitted() {
                return Err(nodal_core::Error::InvalidValue {
                    kind: "uninstall",
                    value: String::from("a home holds work that exists nowhere else"),
                });
            }
            if !self.agreed()? {
                eprintln!("nodal: nothing was done");
                return Ok(ExitCode::FAILURE);
            }
            output::write(&plan::apply(&plan)?, format, &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }

        fn request(&self) -> nodal_core::Result<Request> {
            Ok(Request {
                state: home::directory()?,
                home: home::user()?,
                state_too: self.removal.state,
                force: self.removal.force,
                project: here(),
            })
        }

        fn agreed(&self) -> nodal_core::Result<bool> {
            ask::agreed(
                self.yes,
                "remove all of this?",
                ask::Unwatched::Refuse(
                    "nothing is watching this terminal; pass --yes to remove it",
                ),
            )
        }
    }
}
