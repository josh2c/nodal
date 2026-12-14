//! The clap tree: global options that every command shares, and dispatch.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{ArgAction, CommandFactory, Parser, Subcommand};
use nodal_core::lifecycle::{self, Resolution, ops};
use nodal_core::logging::Verbosity;
use nodal_core::store::Store;
use nodal_core::workspace::home;

use crate::commands::adopt::Adopt;
use crate::commands::approve::Approve;
use crate::commands::base::Base;
use crate::commands::cd::Cd;
use crate::commands::claude_code::ClaudeCode;
use crate::commands::doctor::Doctor;
use crate::commands::done::Done;
use crate::commands::env::Env;
use crate::commands::explain::Explain;
use crate::commands::gc::Gc;
use crate::commands::handoff::Handoff;
use crate::commands::init::Init;
use crate::commands::ls::{Ls, Reading};
use crate::commands::mcp::Mcp;
use crate::commands::merge::Merge;
use crate::commands::new::New;
use crate::commands::ps::Ps;
use crate::commands::reclaim::Reclaim;
use crate::commands::run::Run;
use crate::commands::shell::Shell;
use crate::commands::shell_init::ShellInit;
use crate::commands::show::Show;
use crate::commands::uninstall::Uninstall;
use crate::commands::upgrade::Upgrade;

/// The subcommands implemented so far. The rest arrive with their own tasks.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Write `nodal.toml` for this project, with a line for every gap.
    Init(Init),
    /// Accept, on this machine, the hook commands this project declares.
    Approve(Approve),
    /// Report what the unit home you are in is activated with.
    Env(Env),
    /// Make a unit: a branch, a home cloned from the project, and the rows for both.
    New(New),
    /// Make a unit of work that is already here: a checkout, or a branch with no home.
    Adopt(Adopt),
    /// List every unit of the project: its work, its integration, and who is in it.
    Ls(Ls),
    /// Report one unit in full, and write its memory again.
    Show(Show),
    /// Report why a unit's home is as it is: its base, what it did not receive, what
    /// was removed from it, and where its ports came from.
    Explain(Explain),
    /// Print the home of a unit, and enter it when the shell function is installed.
    Cd(Cd),
    /// Print the shell integration for bash, zsh or fish.
    ShellInit(ShellInit),
    /// Answer one of Claude Code's hooks. What `.claude/settings.json` runs.
    #[command(subcommand_required = true, arg_required_else_help = true)]
    ClaudeCode(ClaudeCode),
    /// Become a shell that carries a unit's environment.
    Shell(Shell),
    /// Run a command in a unit's environment and record it in the unit's log.
    Run(Run),
    /// Report what is running on this host and which unit each thing belongs to.
    Ps(Ps),
    /// Leave a note on a unit for whoever continues it.
    Handoff(Handoff),
    /// Push a unit's work for review and print where the change is opened.
    Done(Done),
    /// Merge a unit: commit, squash, rebase, fast-forward the target, and remove it.
    Merge(Merge),
    /// End a unit: stop what it runs, give back its ports, and move its home to trash.
    Reclaim(Reclaim),
    /// Reclaim the merged homes whose retention has run out, and remove the trashed
    /// ones whose own has.
    Gc(Gc),
    /// Report what tools left behind on this machine. It removes nothing.
    Doctor(Doctor),
    /// Remove the shell integration, and with `--state` everything Nodal keeps.
    Uninstall(Uninstall),
    /// Report how this copy of Nodal was installed and what upgrades it. It fetches
    /// nothing.
    #[command(visible_alias = "update")]
    Upgrade(Upgrade),
    /// Answer an agent's tool calls on standard input, as a model context protocol
    /// server. One JSON-RPC message per line.
    Mcp(Mcp),
    /// List, build and collect the warm bases unit homes are cloned from.
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Base(Base),
}

/// One list for every coding agent on your project.
#[derive(Debug, Parser)]
#[command(name = "nodal", version, about, long_about = None)]
pub struct Cli {
    /// Path to the registry. Defaults to `registry.db` in Nodal's state directory.
    #[arg(long, global = true, value_name = "PATH", env = "NODAL_STORE")]
    pub store: Option<PathBuf>,

    /// Skip recipe hooks for this invocation.
    #[arg(long, global = true)]
    pub no_hooks: bool,

    /// Print progress to stderr; repeat for debug traces.
    #[arg(short = 'v', long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// What to do.
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// The logging level these arguments ask for.
    #[must_use]
    pub fn verbosity(&self) -> Verbosity {
        Verbosity::from_occurrences(self.verbose)
    }

    /// Run the parsed command.
    ///
    /// # Errors
    /// Propagates whatever the invoked command returns from `nodal-core`.
    pub fn dispatch(&self) -> nodal_core::Result<ExitCode> {
        match &self.command {
            Some(Command::Init(init)) => init.run(),
            Some(Command::Approve(approve)) => approve.run(),
            Some(Command::Env(env)) => env.run(self.registry_if_present()?.as_ref()),
            Some(Command::New(new)) => new.run(&mut self.registry()?, !self.no_hooks),
            Some(Command::Adopt(adopt)) => adopt.run(&mut self.registry()?, !self.no_hooks),
            Some(Command::Ls(ls)) => ls.run(self.registry_if_present()?.as_ref()),
            Some(Command::Show(show)) => show.run(&self.registry()?),
            Some(Command::Explain(explain)) => explain.run(&self.registry()?),
            Some(Command::Cd(cd)) => cd.run(&self.registry()?),
            Some(Command::Run(run)) => run.run(&self.registry()?),
            Some(Command::Ps(ps)) => ps.run(&self.registry()?),
            Some(Command::Handoff(handoff)) => handoff.run(&self.registry()?),
            Some(Command::Done(done)) => done.run(&mut self.registry()?),
            Some(Command::Merge(merge)) => merge.run(&mut self.registry()?, !self.no_hooks),
            Some(Command::Reclaim(reclaim)) => reclaim.run(&mut self.registry()?, !self.no_hooks),
            Some(Command::Gc(gc)) => gc.run(&mut self.registry()?, !self.no_hooks),
            Some(Command::Doctor(doctor)) => doctor.run(self.registry()),
            Some(Command::ShellInit(init)) => init.run(),
            Some(Command::ClaudeCode(hook)) if hook.needs_registry() => {
                hook.run(Some(&mut self.registry()?))
            }
            Some(Command::ClaudeCode(hook)) => hook.run(None),
            Some(Command::Shell(shell)) => shell.run(&self.registry()?),
            Some(Command::Uninstall(uninstall)) => uninstall.run(),
            Some(Command::Upgrade(upgrade)) => upgrade.run(),
            Some(Command::Mcp(mcp)) => mcp.run(self),
            Some(Command::Base(base)) => base.run(&mut self.registry()?),
            None => self.bare(),
        }
    }

    fn bare(&self) -> nodal_core::Result<ExitCode> {
        let command = Ls::default();
        let store = self.registry_if_present()?;
        match command.read(store.as_ref())? {
            Reading::Listed(mut listing) => {
                if let Some(store) = &store {
                    listing.settle(store);
                    listing.compile();
                }
                command.print(&listing.list)
            }
            Reading::Declared(empty) => command.print(empty.as_ref()),
            Reading::Checkout(seen) => command.print(seen.as_ref()),
            Reading::Unknown => {
                tracing::debug!("no subcommand given and no project here");
                Self::command().print_help().map_err(nodal_core::Error::io("<stdout>"))?;
                Ok(ExitCode::SUCCESS)
            }
        }
    }

    pub(crate) fn store_path(&self) -> nodal_core::Result<PathBuf> {
        match &self.store {
            Some(chosen) => Ok(chosen.clone()),
            None => home::registry(),
        }
    }

    pub(crate) fn initialize_store(store: &mut Store) -> nodal_core::Result<()> {
        backfill(store)?;
        report(&lifecycle::resolve(store, &ops::rebuilders())?);
        Ok(())
    }

    pub(crate) fn registry_if_present(&self) -> nodal_core::Result<Option<Store>> {
        let path = self.store_path()?;
        if !path.exists() {
            tracing::debug!(path = %path.display(), "no registry on this machine; nothing is made");
            return Ok(None);
        }
        let mut store = Store::open(path)?;
        Self::initialize_store(&mut store)?;
        Ok(Some(store))
    }

    pub(crate) fn registry(&self) -> nodal_core::Result<Store> {
        let path = self.store_path()?;
        let mut store = Store::open(path)?;
        Self::initialize_store(&mut store)?;
        Ok(store)
    }
}

fn backfill(store: &mut Store) -> nodal_core::Result<()> {
    if !store.upgraded_past(ops::new::REMOTE_VERSION) {
        return Ok(());
    }
    let filled = ops::new::backfill_remotes(store)?;
    if filled > 0 {
        eprintln!("nodal: recorded the remote of {filled} project(s)");
    }
    Ok(())
}

fn report(resolutions: &[Resolution]) {
    for resolution in resolutions {
        eprintln!("nodal: {resolution}");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use clap::CommandFactory;

    use super::Cli;

    #[test]
    fn clap_tree_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn verbose_flags_count() {
        use clap::Parser;
        use nodal_core::logging::Verbosity;

        let cli = Cli::try_parse_from(["nodal", "-vv"]).unwrap();
        assert_eq!(cli.verbosity(), Verbosity::Trace);
    }
}
