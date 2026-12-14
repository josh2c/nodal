//! Recipe hooks: the commands a project runs around a lifecycle operation, and the
//! approval that has to exist before one of them runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::fingerprint;
use crate::lifecycle::template::Variables;
pub use crate::model::recipe::{PHASES, Phase};
use crate::model::{
    Actor, ActorName, BranchName, Digest, EnvId, Hooks, Session, SessionId, Slug, Timestamp, UnitId,
};
use crate::paths;
use crate::runtime::stop::{self, Signals as _, Target};
use crate::store::sessions;
use crate::{Error, Result};

/// The file a person records their own approvals in.
pub const FILE_NAME: &str = "hooks.toml";

/// The variable that moves that file, for tests and for a second profile.
pub const PATH_VAR: &str = "NODAL_HOOKS_FILE";

const SHELL: &str = "sh";

/// The `NODAL_*` variables a hook is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// The project's own checkout.
    pub source: PathBuf,
    /// The unit's home, wherever it is at this moment.
    pub root: PathBuf,
    /// The unit.
    pub unit: UnitId,
    /// Its handle.
    pub slug: Slug,
    /// The branch the unit owns, which a command may name as `{branch}`.
    pub branch: BranchName,
    /// The tree the home was cloned from, when there was one. An adopted checkout has
    /// no parent and the variable is then empty.
    pub parent: Option<String>,
    /// The materialisation, so a hook that keeps its own state can key it the way the
    /// registry does.
    pub environment: EnvId,
}

impl Context {
    /// The same context with both of its directories resolved.
    #[must_use]
    pub fn resolved(&self) -> Self {
        Self {
            source: paths::resolve(&self.source),
            root: paths::resolve(&self.root),
            ..self.clone()
        }
    }

    /// The variables, by name, in the order the contract lists them.
    #[must_use]
    pub fn vars(&self) -> Vec<(&'static str, String)> {
        vec![
            ("NODAL_SOURCE", self.source.to_string_lossy().into_owned()),
            ("NODAL_ROOT", self.root.to_string_lossy().into_owned()),
            ("NODAL_ID", self.unit.to_string()),
            ("NODAL_UNIT", self.slug.to_string()),
            ("NODAL_ENV", self.environment.to_string()),
            ("NODAL_PARENT_ID", self.parent.clone().unwrap_or_default()),
        ]
    }
}

/// What one hook did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    /// Which hook it was.
    pub phase: Phase,
    /// The command line, as the recipe writes it.
    pub command: String,
    /// The command line the shell was given, with every variable filled in.
    pub ran: String,
    /// The directory it ran in.
    pub directory: PathBuf,
}

/// What this machine has approved, by project root and phase.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Approvals {
    /// Project root, then phase key, then the digest of the approved command.
    projects: BTreeMap<String, BTreeMap<String, String>>,
}

/// Where this person's approvals file is.
#[must_use]
pub fn path_in(state_dir: &Path) -> PathBuf {
    if let Some(named) = std::env::var_os(PATH_VAR).filter(|value| !value.is_empty()) {
        return PathBuf::from(named);
    }
    let Ok(own) = crate::workspace::home::config().map(|config| config.join(FILE_NAME)) else {
        return state_dir.join(FILE_NAME);
    };
    let legacy = state_dir.join(FILE_NAME);
    if !own.exists() && legacy.exists() { legacy } else { own }
}

impl Approvals {
    /// Read the file. One that is not there approves nothing, which is the right
    /// starting point: a machine that has never approved a hook runs none.
    ///
    /// # Errors
    /// [`Error::Io`] when the file exists and cannot be read, [`Error::Recipe`] when it
    /// is not the document this writes.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(Error::io(&path)(error)),
        };
        toml::from_str(&text).map_err(|source| Error::Recipe { path, source: Box::new(source) })
    }

    /// Approve every command a project declares now, forgetting whatever it declared
    /// before. Answers how many commands are approved for that project.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] if a command could not be digested.
    pub fn approve(&mut self, project: &Path, hooks: &Hooks) -> Result<usize> {
        let mut approved = BTreeMap::new();
        for phase in PHASES {
            if let Some(command) = phase.command(hooks) {
                approved.insert(phase.key().to_owned(), digest(command.as_str())?);
            }
        }
        let count = approved.len();
        let key = key_of(project);
        if approved.is_empty() {
            self.projects.remove(&key);
        } else {
            self.projects.insert(key, approved);
        }
        Ok(count)
    }

    /// Whether this exact command is approved for this project's phase.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] if the command could not be digested.
    pub fn allows(&self, project: &Path, phase: Phase, command: &str) -> Result<bool> {
        let Some(approved) = self.projects.get(&key_of(project)).and_then(|p| p.get(phase.key()))
        else {
            return Ok(false);
        };
        Ok(approved == &digest(command)?)
    }

    /// Write the file, creating the state directory if it is not there.
    ///
    /// # Errors
    /// [`Error::Render`] when the document could not be encoded, [`Error::Io`] when it
    /// could not be written.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
        }
        let text = toml::to_string_pretty(self)
            .map_err(|_| Error::StoreEncode { kind: "hook approvals" })?;
        std::fs::write(path, text).map_err(Error::io(path))?;
        own_it(path)
    }
}

#[cfg(unix)]
fn own_it(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(OWNER_ONLY))
        .map_err(Error::io(path))
}

#[cfg(not(unix))]
fn own_it(_path: &Path) -> Result<()> {
    Ok(())
}

/// The mode the approvals file is kept at: the owner reads and writes it, nobody else.
pub const OWNER_ONLY: u32 = 0o600;

/// Approve, on this machine, exactly the hooks a project declares now.
///
/// # Errors
/// [`Error::Io`] when the file could not be read or written, [`Error::Recipe`] when the
/// file that is there is not one of these.
pub fn approve(state_dir: &Path, project: &Path, hooks: &Hooks) -> Result<usize> {
    let path = path_in(state_dir);
    let mut approvals = Approvals::open(&path)?;
    let count = approvals.approve(project, hooks)?;
    approvals.save(&path)?;
    Ok(count)
}

/// A project's hooks, the approvals for them, and whether they run at all.
#[derive(Debug, Clone)]
pub struct Runner {
    /// The project whose recipe declares them, which is what an approval is keyed by.
    pub project: PathBuf,
    /// What it declares.
    pub hooks: Hooks,
    /// What this machine has approved.
    pub approvals: Approvals,
    /// `false` for an invocation that carried `--no-hooks`, which runs none of them.
    pub enabled: bool,
}

impl Runner {
    /// Run one phase's hook in `directory`, if there is one to run.
    ///
    /// # Errors
    /// [`Error::HookNotApproved`] when the command is not the approved one,
    /// [`Error::HookVariable`] when a value a variable would fill in could be read as
    /// shell syntax, [`Error::HookFailed`] when it exited non-zero, and
    /// [`Error::ToolSpawn`] when the shell could not be started.
    pub fn run(
        &self,
        phase: Phase,
        directory: &Path,
        context: &Context,
        owner: &dyn Ownership,
    ) -> Result<Option<Ran>> {
        if !self.enabled {
            return Ok(None);
        }
        let Some(command) = phase.command(&self.hooks) else { return Ok(None) };
        let command = command.as_str();
        let context = context.resolved();
        let directory = paths::resolve(directory);
        let filled = self.runnable(phase, command, &Variables::of(&context)?)?;
        execute(phase, &filled, &directory, &context, owner)?;
        Ok(Some(Ran { phase, command: command.to_owned(), ran: filled, directory }))
    }

    /// Refuse now every hook of `phases` this invocation would not be allowed to run.
    ///
    /// # Errors
    /// [`Error::HookNotApproved`] and [`Error::HookVariable`], as [`Self::run`] raises
    /// them.
    pub fn refuse_unrunnable(
        &self,
        phases: &[Phase],
        branch: &BranchName,
        source: &Path,
        root: &Path,
    ) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let values = Variables::about(branch, &paths::resolve(source), &paths::resolve(root))?;
        for phase in phases {
            let Some(command) = phase.command(&self.hooks) else { continue };
            self.runnable(*phase, command.as_str(), &values)?;
        }
        Ok(())
    }

    fn runnable(&self, phase: Phase, command: &str, values: &Variables) -> Result<String> {
        if !self.approvals.allows(&self.project, phase, command)? {
            return Err(Error::HookNotApproved {
                phase,
                project: self.project.clone(),
                command: command.to_owned(),
            });
        }
        values.expand(phase, command)
    }
}

/// Where the process group a hook left running is written down.
pub trait Ownership {
    /// Record process group `pgid` spawned by a hook.
    ///
    /// # Errors
    /// Returns an error if recording ownership fails.
    fn attach(&self, phase: Phase, context: &Context, pgid: u32) -> Result<()>;
}

/// The registry, which is where a surviving group belongs.
pub struct Registered<'a> {
    /// The registry this row goes in.
    pub conn: &'a Connection,
}

impl Ownership for Registered<'_> {
    fn attach(&self, phase: Phase, context: &Context, pgid: u32) -> Result<()> {
        let session = Session {
            id: SessionId::from_ulid(ulid::Ulid::new()),
            environment_id: context.environment,
            actor: Actor {
                kind: crate::runtime::actor::current()?.kind,
                name: ActorName::parse(format!("{ACTOR_PREFIX}{phase}"))?,
            },
            pid: Some(pgid),
            pgid: Some(pgid),
            started_at: Timestamp::now(),
            ended_at: None,
        };
        sessions::insert(self.conn, &session)?;
        tracing::debug!(pgid, phase = phase.key(), "a hook left a process group behind");
        Ok(())
    }
}

/// A phase with nowhere to record a group, and the reason in the words the report uses.
pub struct Unattachable {
    /// Why this phase holds no row a group can belong to.
    pub why: &'static str,
}

impl Ownership for Unattachable {
    fn attach(&self, phase: Phase, _context: &Context, _pgid: u32) -> Result<()> {
        Err(Error::HookGroupUnattachable { phase, why: self.why })
    }
}

/// What `pre_new` answers with, which is the one phase that has no row of its own.
#[must_use]
pub const fn before_the_rows() -> Unattachable {
    Unattachable { why: "the unit's rows are written after this hook runs" }
}

const ACTOR_PREFIX: &str = "hook:";

fn execute(
    phase: Phase,
    command: &str,
    directory: &Path,
    context: &Context,
    owner: &dyn Ownership,
) -> Result<()> {
    let mut shell = Command::new(SHELL);
    shell.arg("-c").arg(command).current_dir(directory);
    shell.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (name, value) in context.vars() {
        shell.env(name, value);
    }
    grouped(&mut shell);
    let child =
        shell.spawn().map_err(|source| Error::ToolSpawn { program: SHELL.to_owned(), source })?;
    let group = group_of(&child);
    let output = child
        .wait_with_output()
        .map_err(|source| Error::ToolSpawn { program: SHELL.to_owned(), source })?;
    let left = group.filter(|pgid| stop::Live.alive(Target::Group(*pgid)));

    if !output.status.success() {
        if let Some(pgid) = left
            && !stop_group(pgid)
        {
            tracing::warn!(
                pgid,
                phase = phase.key(),
                "a failed hook left a group that would not stop"
            );
        }
        return Err(Error::HookFailed {
            phase,
            command: command.to_owned(),
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim_end().to_owned(),
        });
    }
    let Some(pgid) = left else { return Ok(()) };
    match owner.attach(phase, context, pgid) {
        Ok(()) => Ok(()),
        Err(reason) => Err(Error::HookGroupUnowned {
            phase,
            pgid,
            reason: reason.to_string(),
            stopped: stop_group(pgid),
        }),
    }
}

#[cfg(unix)]
fn grouped(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;

    command.process_group(0);
}

#[cfg(not(unix))]
fn grouped(_command: &mut Command) {}

#[cfg(unix)]
fn group_of(child: &Child) -> Option<u32> {
    let pgid = child.id();
    if stop::is_spared(Target::Group(pgid)) {
        tracing::warn!(pgid, "a hook's shell is not in a group of its own; it is not recorded");
        return None;
    }
    Some(pgid)
}

#[cfg(not(unix))]
fn group_of(_child: &Child) -> Option<u32> {
    None
}

fn stop_group(pgid: u32) -> bool {
    stop::processes(&stop::Live, &[Target::Group(pgid)], stop::GRACE).is_clear()
}

fn digest(command: &str) -> Result<String> {
    fingerprint::compute_command(command).map(|value: Digest| value.to_string())
}

fn key_of(project: &Path) -> String {
    paths::resolve(project).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::cell::Cell;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{Approvals, Context, Ownership, PHASES, Phase};
    use crate::model::{CommandLine, Hooks};
    use crate::runtime::stop::{Live, Signals as _, Target};
    use crate::{Error, Result};

    fn sample() -> super::Context {
        super::Context {
            source: "/p".into(),
            root: "/h".into(),
            unit: "01J8Z6H0000000000000000001".parse().unwrap(),
            slug: crate::model::Slug::parse("worker-import").unwrap(),
            branch: crate::model::BranchName::parse("nodal/worker-import").unwrap(),
            parent: None,
            environment: "01J8Z6H0000000000000000002".parse().unwrap(),
        }
    }

    fn hooks(pre: &str) -> Hooks {
        Hooks { pre_reclaim: Some(CommandLine::parse(pre).unwrap()), ..Hooks::default() }
    }

    #[test]
    fn every_phase_has_its_own_key_and_reads_its_own_command() {
        let keys: Vec<&str> = PHASES.iter().map(|phase| phase.key()).collect();
        assert_eq!(
            keys,
            ["pre_new", "post_new", "pre_merge", "post_merge", "pre_reclaim", "post_reclaim"]
        );
        let declared = hooks("echo one");
        assert_eq!(Phase::PreReclaim.command(&declared).unwrap().as_str(), "echo one");
        assert!(Phase::PreNew.command(&declared).is_none());
    }

    #[test]
    fn nothing_is_approved_until_a_project_approves_it() {
        let approvals = Approvals::default();
        assert!(!approvals.allows(Path::new("/p"), Phase::PreReclaim, "echo one").unwrap());
    }

    #[test]
    fn a_command_that_changed_is_no_longer_the_approved_one() {
        let mut approvals = Approvals::default();
        assert_eq!(approvals.approve(Path::new("/p"), &hooks("echo one")).unwrap(), 1);
        assert!(approvals.allows(Path::new("/p"), Phase::PreReclaim, "echo one").unwrap());
        assert!(!approvals.allows(Path::new("/p"), Phase::PreReclaim, "echo two").unwrap());
        assert!(!approvals.allows(Path::new("/q"), Phase::PreReclaim, "echo one").unwrap());
    }

    #[test]
    fn approving_again_forgets_the_hooks_a_project_has_dropped() {
        let mut approvals = Approvals::default();
        approvals.approve(Path::new("/p"), &hooks("echo one")).unwrap();
        assert_eq!(approvals.approve(Path::new("/p"), &Hooks::default()).unwrap(), 0);
        assert!(!approvals.allows(Path::new("/p"), Phase::PreReclaim, "echo one").unwrap());
    }

    #[test]
    fn a_resolved_context_names_one_directory_the_way_the_filesystem_does() {
        let root = TempDir::new().unwrap();
        let real = root.path().join("real");
        let link = root.path().join("by-another-name");
        std::fs::create_dir_all(real.join("home")).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let context = super::Context { source: link.clone(), root: link.join("home"), ..sample() };
        let resolved = context.resolved();
        assert_eq!(resolved.source, std::fs::canonicalize(&real).unwrap());
        assert_eq!(resolved.root, std::fs::canonicalize(real.join("home")).unwrap());
        let vars = resolved.vars();
        let named = |name: &str| {
            vars.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone()).unwrap()
        };
        assert_eq!(named("NODAL_ROOT"), resolved.root.to_string_lossy());
        assert_eq!(named("NODAL_SOURCE"), resolved.source.to_string_lossy());
    }

    #[test]
    fn a_home_that_is_not_there_yet_resolves_as_far_as_it_exists() {
        let root = TempDir::new().unwrap();
        let real = root.path().join("real");
        let link = root.path().join("by-another-name");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let context =
            super::Context { source: link.clone(), root: link.join("unmade"), ..sample() };
        let resolved = context.resolved();
        assert_eq!(resolved.root, std::fs::canonicalize(&real).unwrap().join("unmade"));
    }

    #[test]
    fn the_context_never_sets_the_variable_that_moves_the_state_directory() {
        let context = sample();
        let names: Vec<&str> = context.vars().iter().map(|(name, _)| *name).collect();
        assert!(!names.contains(&crate::workspace::home::DIRECTORY_VAR), "{names:?}");
        assert!(names.contains(&"NODAL_ROOT") && names.contains(&"NODAL_SOURCE"));
    }

    fn backgrounds(record: &Path) -> String {
        format!("( exec sleep 300 ) >/dev/null 2>&1 & printf %s \"$!\" > {}", record.display())
    }

    fn left_behind(record: &Path) -> u32 {
        std::fs::read_to_string(record).unwrap().trim().parse().unwrap()
    }

    fn alive(pid: u32) -> bool {
        Live.alive(Target::Process(pid))
    }

    struct Refuses;

    impl Ownership for Refuses {
        fn attach(&self, phase: Phase, _context: &Context, _pgid: u32) -> Result<()> {
            Err(Error::HookGroupUnattachable { phase, why: "the storage refused" })
        }
    }

    #[derive(Default)]
    struct Accepts(Cell<Option<u32>>);

    impl Ownership for Accepts {
        fn attach(&self, _phase: Phase, _context: &Context, pgid: u32) -> Result<()> {
            self.0.set(Some(pgid));
            Ok(())
        }
    }

    #[test]
    fn a_group_whose_row_could_not_be_written_is_stopped_and_the_reason_is_the_error() {
        let out = TempDir::new().unwrap();
        let record = out.path().join("backgrounded");
        let command = backgrounds(&record);

        let refused =
            super::execute(Phase::PostNew, &command, out.path(), &sample(), &Refuses).unwrap_err();

        match refused {
            Error::HookGroupUnowned { phase, reason, stopped, .. } => {
                assert_eq!(phase, Phase::PostNew);
                assert!(reason.contains("the storage refused"), "{reason}");
                assert!(stopped, "the group was left running: {reason}");
            }
            other => panic!("the failed write was reported as {other}"),
        }
        assert!(!alive(left_behind(&record)), "a failed ownership write left a child alive");
    }

    #[test]
    fn a_group_that_survives_the_shell_is_handed_to_the_owner_and_left_running() {
        let out = TempDir::new().unwrap();
        let record = out.path().join("backgrounded");
        let owner = Accepts::default();

        super::execute(Phase::PostNew, &backgrounds(&record), out.path(), &sample(), &owner)
            .unwrap();

        let Some(pgid) = owner.0.get() else { panic!("the surviving group was not handed over") };
        let child = left_behind(&record);
        assert!(alive(child), "a recorded group was stopped anyway");
        assert!(Live.alive(Target::Group(pgid)), "the identifier is not a live group");
        assert!(super::stop_group(pgid), "the group would not stop");
        assert!(!alive(child), "the group did not hold the child");
    }

    #[test]
    fn a_hook_that_leaves_nothing_running_hands_the_owner_nothing() {
        let out = TempDir::new().unwrap();
        let owner = Accepts::default();

        super::execute(Phase::PostNew, "true", out.path(), &sample(), &owner).unwrap();

        assert_eq!(owner.0.get(), None, "a synchronous hook was recorded as a group");
    }

    #[test]
    fn a_failed_hook_stops_what_it_backgrounded_and_still_reports_its_own_failure() {
        let out = TempDir::new().unwrap();
        let record = out.path().join("backgrounded");
        let command = format!("{}; echo no >&2; exit 3", backgrounds(&record));
        let owner = Accepts::default();

        let failed =
            super::execute(Phase::PostNew, &command, out.path(), &sample(), &owner).unwrap_err();

        match failed {
            Error::HookFailed { code, stderr, .. } => {
                assert_eq!(code, Some(3));
                assert_eq!(stderr, "no");
            }
            other => panic!("a hook that exited 3 was reported as {other}"),
        }
        assert_eq!(owner.0.get(), None, "a failed hook's group was recorded");
        assert!(!alive(left_behind(&record)), "a failed hook left a child alive");
    }
}
