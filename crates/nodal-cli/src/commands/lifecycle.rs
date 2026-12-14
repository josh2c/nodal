//! Consolidated submodules for `crates/nodal-cli/src/commands`.

/// `nodal done`: push the unit's work and print where the change is opened.
pub mod done {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::lifecycle::ops::done::{self, Request};
    use nodal_core::output::{self, Format};
    use nodal_core::store::Store;

    use crate::commands::context;

    /// Arguments of `nodal done`.
    #[derive(Debug, Args)]
    pub struct Done {
        /// The unit's handle. Defaults to the unit the working directory is in.
        #[arg(value_name = "UNIT")]
        pub unit: Option<String>,

        /// The remote to push to. Defaults to `origin`, then to the only remote there is.
        #[arg(long, value_name = "REMOTE")]
        pub remote: Option<String>,

        /// Also send the work-in-progress snapshot, which sends uncommitted files.
        #[arg(long)]
        pub wip: bool,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    const WIP_SENDS: &str = "--wip sends the work-in-progress snapshot as well as the branch: \
         every uncommitted and untracked file of the home goes to the remote";

    impl Done {
        /// Push the branch, and put the unit up for review.
        ///
        /// # Errors
        /// Propagates a unit with no home, a repository that does not decide which remote a
        /// push goes to, a push the remote refused, and whatever Git or the registry
        /// reported.
        pub fn run(&self, store: &mut Store) -> nodal_core::Result<ExitCode> {
            let text = self.rendered(store, Format::from_json_flag(self.json))?;
            crate::commands::emit(&text)?;
            Ok(ExitCode::SUCCESS)
        }

        /// What this command writes, in the format asked for.
        ///
        /// # Errors
        /// Whatever the push, the registry or Git reported.
        pub fn rendered(&self, store: &mut Store, format: Format) -> nodal_core::Result<String> {
            if self.wip {
                eprintln!("nodal: {WIP_SENDS}");
            }
            let request = Request {
                target: self.unit.clone(),
                remote: self.remote.clone(),
                wip: self.wip,
                cwd: std::env::current_dir().map_err(nodal_core::Error::io("."))?,
            };
            let project = context::project_of(store, self.unit.as_deref(), &request.cwd);
            let report = done::done(store, &request)?;
            if let Some(project) = &project {
                context::refresh(store, project);
            }
            output::render(&report, format)
        }
    }
}

/// `nodal merge`: commit, squash, rebase, fast-forward and remove, in one command.
pub mod merge {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::ask;
    use nodal_core::lifecycle::ops::merge::{self, Request, STAGES, Stages};
    use nodal_core::output::{self, Format};
    use nodal_core::store::Store;

    use crate::commands::context;

    /// The flags that drop one of the three stages which rewrite the unit's branch.
    #[derive(Debug, Args)]
    pub struct Rewriting {
        /// Leave what the home holds uncommitted.
        #[arg(long)]
        pub no_commit: bool,

        /// Merge the branch's commits as they are, without folding them into one.
        #[arg(long)]
        pub no_squash: bool,

        /// Do not rebase the branch onto the target first.
        #[arg(long)]
        pub no_rebase: bool,
    }

    /// What becomes of the unit once the target carries its work.
    #[derive(Debug, Args)]
    pub struct Removal {
        /// Leave the unit where it is instead of reclaiming it.
        #[arg(long)]
        pub no_remove: bool,
    }

    /// Arguments of `nodal merge`.
    #[derive(Debug, Args)]
    pub struct Merge {
        /// The unit's handle. Defaults to the unit the working directory is in.
        #[arg(value_name = "UNIT")]
        pub unit: Option<String>,

        /// The commit message. Defaults to the unit's objective, and then to its handle.
        #[arg(short, long, value_name = "MESSAGE")]
        pub message: Option<String>,

        /// Run the plan without being asked. What a script uses.
        #[arg(short = 'y', long)]
        pub yes: bool,

        /// Which of the three rewriting stages to drop.
        #[command(flatten)]
        pub rewriting: Rewriting,

        /// Whether the unit is removed afterwards.
        #[command(flatten)]
        pub removal: Removal,

        /// Stop a rebase this unit is in and put its branch back where the merge found it.
        #[arg(long, conflicts_with_all = ["message", "no_commit", "no_squash", "no_rebase"])]
        pub abort: bool,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Merge {
        /// Show the plan, run it once it is agreed to, and print what it did.
        ///
        /// # Errors
        /// Propagates a target that has moved, a home that is not on the unit's branch, a
        /// hook this machine has not approved, and whatever Git, the filesystem or the
        /// registry reported.
        pub fn run(&self, store: &mut Store, hooks: bool) -> nodal_core::Result<ExitCode> {
            let request = self.request(hooks);
            let format = Format::from_json_flag(self.json);
            if self.abort {
                let stopped = merge::abort(store, &request)?;
                output::write(&stopped, format, &mut std::io::stdout())?;
                return Ok(ExitCode::SUCCESS);
            }
            output::write(&merge::preview(store, &request)?, format, &mut std::io::stderr())?;
            if !self.agreed()? {
                eprintln!("nodal: nothing was done");
                return Ok(ExitCode::FAILURE);
            }
            let project = context::project_of(store, self.unit.as_deref(), &request.cwd);
            let report = merge::merge(store, &request)?;
            if let Some(project) = &project {
                context::refresh(store, project);
            }
            output::write(&report, format, &mut std::io::stdout())?;
            Ok(if report.is_complete() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }

        fn request(&self, hooks: bool) -> Request {
            let dropped = [
                self.rewriting.no_commit,
                self.rewriting.no_squash,
                self.rewriting.no_rebase,
                self.removal.no_remove,
            ];
            let mut stages = Stages::all();
            for (stage, drop) in STAGES.iter().zip(dropped) {
                if drop {
                    stages = stages.without(*stage);
                }
            }
            Request {
                target: self.unit.clone(),
                message: self.message.clone(),
                stages,
                hooks,
                cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            }
        }

        fn agreed(&self) -> nodal_core::Result<bool> {
            ask::agreed(
                self.yes,
                "run this plan?",
                ask::Unwatched::Refuse(
                    "nothing is watching this terminal; pass --yes to run the plan",
                ),
            )
        }
    }
}

/// `nodal reclaim`: end a unit, move its home to the trash, and say what is left.
pub mod reclaim {
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::ask;
    use nodal_core::lifecycle::ops::reclaim::{self, Request};
    use nodal_core::output::view::Reclaimed;
    use nodal_core::output::{self, Format};
    use nodal_core::store::Store;

    /// Arguments of `nodal reclaim`.
    #[derive(Debug, Args)]
    #[allow(
        clippy::struct_excessive_bools,
        reason = "a flag is a bool, and this is the list of the command's flags"
    )]
    pub struct Reclaim {
        /// The unit's handle. Defaults to the unit the working directory is in.
        #[arg(value_name = "UNIT")]
        pub units: Vec<String>,

        /// Report what a reclaim would do and do none of it: what is only here, what has
        /// another copy in this checkout and the clones beside it, what a reading of the
        /// remote proves, what a tool writes again, what would be stopped, and whether it
        /// would go ahead. It changes nothing. The exit code is the verdict.
        #[arg(long, conflicts_with_all = ["force", "yes", "prune", "take"])]
        pub check: bool,

        /// Reclaim a unit whose home holds work that exists nowhere else, or whose home
        /// something Nodal did not start is standing in. The work is committed to a
        /// snapshot ref inside the home first, and the home goes to the trash rather than
        /// being deleted, so nothing here is a way to lose a commit.
        #[arg(long)]
        pub force: bool,

        /// Remove the build output and the installed dependencies from a checkout adopted
        /// in place, which a reclaim otherwise leaves exactly as it is.
        #[arg(long)]
        pub prune: bool,

        /// Run `git worktree remove` for a done adopted worktree without being asked.
        #[arg(short = 'y', long)]
        pub yes: bool,

        /// Take the write lock from the actor who holds it, and record the hand-off.
        #[arg(long)]
        pub take: bool,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Reclaim {
        /// Reclaim the unit and print what was done, including what was left.
        ///
        /// # Errors
        /// Propagates a home another actor holds the write on, a home that holds work that
        /// is only there, a home something Nodal did not start is standing in, a unit that
        /// was reclaimed already, a hook this machine has not approved, and whatever Git,
        /// the filesystem or the registry reported.
        pub fn run(&self, store: &mut Store, hooks: bool) -> nodal_core::Result<ExitCode> {
            let request = self.request(hooks);
            if self.check {
                return self.preflight(store, &request);
            }
            if self.units.len() > 1 {
                return Err(nodal_core::Error::ReclaimOneAtATime { named: self.units.len() });
            }
            let report = reclaim::reclaim(store, &request)?;
            let left = !report.leftovers.is_empty();
            output::write(&report, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            self.remove_if_agreed(&report)?;
            Ok(if left { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }

        fn preflight(&self, store: &Store, request: &Request) -> nodal_core::Result<ExitCode> {
            let format = Format::from_json_flag(self.json);
            let (text, safe) = if self.units.len() > 1 {
                Self::checked_all(store, request, &self.units, format)?
            } else {
                Self::checked(store, request, format)?
            };
            crate::commands::emit(&text)?;
            Ok(if safe { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }

        fn checked_all(
            store: &Store,
            request: &Request,
            units: &[String],
            format: Format,
        ) -> nodal_core::Result<(String, bool)> {
            let report = reclaim::check_all(store, request, units)?;
            let safe = report.safe_together;
            Ok((output::render(&report, format)?, safe))
        }

        fn only(&self) -> Option<&str> {
            match self.units.as_slice() {
                [one] => Some(one.as_str()),
                _ => None,
            }
        }

        /// What `--check` writes, and the verdict the exit code carries.
        ///
        /// # Errors
        /// Whatever the reading reported.
        pub fn checked(
            store: &Store,
            request: &Request,
            format: Format,
        ) -> nodal_core::Result<(String, bool)> {
            let report = reclaim::check(store, request)?;
            let safe = report.safe_to_reclaim;
            Ok((output::render(&report, format)?, safe))
        }

        /// The values a reclaim is asked for, as the arguments give them.
        pub fn request(&self, hooks: bool) -> Request {
            Request {
                target: self.only().map(str::to_owned),
                force: self.force,
                hooks,
                prune: self.prune,
                take: self.take,
                cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            }
        }

        fn remove_if_agreed(&self, report: &Reclaimed) -> nodal_core::Result<()> {
            let Some(path) = &report.worktree_remove else {
                return Ok(());
            };
            if !self.agreed()? {
                return Ok(());
            }
            reclaim::remove_worktree(path)
        }

        fn agreed(&self) -> nodal_core::Result<bool> {
            ask::agreed(self.yes, "remove this worktree?", ask::Unwatched::No)
        }
    }
}

/// `nodal gc`: give back the merged homes whose retention has run out, remove the
/// reclaimed ones, and report what has gone quiet.
pub mod gc {
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::lifecycle::ops::gc::{self, Options};
    use nodal_core::model::Timestamp;
    use nodal_core::output::{self, Format};
    use nodal_core::store::Store;

    const DEFAULT_IDLE_DAYS: &str = "7";

    /// Arguments of `nodal gc`.
    #[derive(Debug, Args)]
    pub struct Gc {
        /// Also report the live units nothing has touched for this many days. Nothing of
        /// theirs is stopped.
        #[arg(long, value_name = "DAYS", num_args = 0..=1, default_missing_value = DEFAULT_IDLE_DAYS)]
        pub idle: Option<u32>,

        /// Print the result as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Gc {
        /// Sweep the trash and print what went.
        ///
        /// # Errors
        /// Propagates a registry that cannot be read or written. A directory that will not
        /// go, and a merged unit the uniqueness check refuses, are lines of the report
        /// rather than failures, so one home nobody can remove does not stop the sweep.
        pub fn run(&self, store: &mut Store, hooks: bool) -> nodal_core::Result<ExitCode> {
            let options = Options { idle: self.idle, hooks };
            let swept = gc::collect(store, Timestamp::now(), &options)?;
            output::write(&swept, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `nodal approve`: accept, on this machine, the hook commands this project declares.
pub mod approve {
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    use clap::Args;
    use nodal_core::ask;
    use nodal_core::lifecycle::hooks;
    use nodal_core::output::view::Approval;
    use nodal_core::output::{self, Format};
    use nodal_core::recipe;
    use nodal_core::workspace::home;

    /// Arguments of `nodal approve`.
    #[derive(Debug, Args)]
    pub struct Approve {
        /// The project root. Defaults to the working directory.
        #[arg(value_name = "PATH")]
        pub path: Option<PathBuf>,

        /// Print the commands and approve nothing.
        #[arg(long, conflicts_with = "yes")]
        pub print: bool,

        /// Accept every command the project declares without being asked.
        #[arg(long)]
        pub yes: bool,

        /// Print the answer as JSON.
        #[arg(long)]
        pub json: bool,
    }

    impl Approve {
        /// Record the digest of every hook command the project declares.
        ///
        /// # Errors
        /// [`nodal_core::Error::Recipe`] when `nodal.toml` is not a recipe,
        /// [`nodal_core::Error::NoHomeDirectory`] when nothing says where the person's own
        /// directory is, and [`nodal_core::Error::Io`] when the record could not be written
        /// or the question could not be put.
        pub fn run(&self) -> nodal_core::Result<ExitCode> {
            let root =
                nodal_core::paths::resolve(self.path.as_deref().unwrap_or_else(|| Path::new(".")));
            let hooks = recipe::load(&root)?.recipe.hooks;
            let state = home::directory()?;
            let report = Approval::of(root.clone(), hooks::path_in(&state), &hooks);

            if !self.print && !report.commands.is_empty() {
                Self::read_them(&report);
                if !self.agreed()? {
                    eprintln!("nodal: nothing was approved");
                    return Ok(ExitCode::FAILURE);
                }
                hooks::approve(&state, &root, &hooks)?;
            }
            output::write(&report, Format::from_json_flag(self.json), &mut std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }

        fn read_them(report: &Approval) {
            eprintln!("nodal: {} declares these hook commands:", report.project.display());
            for approved in &report.commands {
                eprintln!(
                    "  {phase}  {command}",
                    phase = approved.phase,
                    command = approved.command
                );
            }
            eprintln!("nodal: they run on your account, in this project, from now on");
        }

        fn agreed(&self) -> nodal_core::Result<bool> {
            ask::agreed(
                self.yes,
                "approve them?",
                ask::Unwatched::Refuse("nothing here can answer; read the commands and pass --yes"),
            )
        }
    }
}
