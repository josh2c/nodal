//! Building one base, as a lifecycle plan of steps with undo.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::git::{self, Git, scrub};
use crate::lifecycle::journal::Operation;
use crate::lifecycle::step::{Output, Outputs, nothing};
use crate::lifecycle::{Plan, Rebuild, Recovery, Step};
use crate::model::Digest;
use crate::model::base::Provenance;
use crate::model::recipe::{PackageManager, Recipe, ToolName, ToolVersion, VENV};
use crate::model::version::Version;
use crate::model::{Base, BaseId, CommitId, Platform, ProjectId, Timestamp, WorkspaceFp};
use crate::store::bases;
use crate::substrate::pin::Install;
use crate::substrate::progress::Reporter;
use crate::workspace::remove::tree as remove_tree;
use crate::workspace::sharing::Sharing;
use crate::workspace::{self, Excludes};
use crate::{Error, Result};

/// What this operation is called in the journal, and the kind [`Rebuilder`] claims.
pub const KIND: &str = "base build";

/// The remote a base is cloned from and fetched from.
pub const ORIGIN: &str = "origin";

const PARTIAL_SUFFIX: &str = ".partial";

const MARK_SUFFIX: &str = ".building";

const TAIL_LINES: usize = 40;

const MARK: &str = "this base is still being built\n";

/// The mark that says the directory at a base's own name is not a base yet.
#[must_use]
pub fn mark_of(destination: &Path) -> PathBuf {
    beside(destination, MARK_SUFFIX)
}

/// Where a release before the mark left the tree it was assembling.
#[must_use]
pub fn legacy_of(destination: &Path) -> PathBuf {
    beside(destination, PARTIAL_SUFFIX)
}

pub(crate) fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Whether a finished base is at this path.
#[must_use]
pub fn is_built(destination: &Path) -> bool {
    destination.is_dir() && !mark_of(destination).exists() && !legacy_of(destination).is_dir()
}

/// Whether an earlier attempt at this base left work on the disk to carry on with.
#[must_use]
pub fn unfinished(destination: &Path) -> bool {
    legacy_of(destination).is_dir() || (destination.is_dir() && mark_of(destination).exists())
}

/// Where the work an unfinished build paid for is, for a progress line to name.
#[must_use]
pub fn kept_at(destination: &Path) -> PathBuf {
    let legacy = legacy_of(destination);
    if legacy.is_dir() { legacy } else { destination.to_path_buf() }
}

fn mark(destination: &Path) -> Result<()> {
    let path = mark_of(destination);
    std::fs::write(&path, MARK).map_err(Error::io(&path))
}

fn settle(destination: &Path) -> Result<()> {
    let legacy = legacy_of(destination);
    if !legacy.is_dir() || destination.exists() {
        return Ok(());
    }
    mark(destination)?;
    std::fs::rename(&legacy, destination).map_err(Error::io(&legacy))
}

fn work(destination: &Path) -> Result<&Path> {
    settle(destination)?;
    Ok(destination)
}

/// Where a base's content comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "from")]
pub enum Origin {
    /// A fresh clone of the project's remote. The first base of a project that has
    /// one, always.
    Remote {
        /// The URL, as the checkout's `origin` gives it.
        url: String,
    },
    /// A fresh clone of the asking checkout, for a project that names no remote.
    Checkout {
        /// The checkout's own path, which Git reads as a URL.
        path: String,
    },
    /// A copy-on-write copy of the nearest base already built on this machine.
    Neighbour {
        /// The base that was copied.
        base: BaseId,
        /// Where it is.
        path: PathBuf,
        /// How many commits separate the two, `None` when the neighbour could not
        /// measure it because it does not have the commit yet.
        distance: Option<u32>,
    },
}

impl Origin {
    /// A phrase for a progress line and for a report.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Remote { url } => format!("a fresh clone of {url}"),
            Self::Checkout { path } => format!("a fresh clone of the checkout at {path}"),
            Self::Neighbour { base, distance: Some(distance), .. } => {
                format!("base {base}, {distance} commit(s) away")
            }
            Self::Neighbour { base, distance: None, .. } => format!("base {base}"),
        }
    }
}

/// Everything one build was decided from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Params {
    /// The base being built.
    pub base: BaseId,
    /// The project it belongs to.
    pub project: ProjectId,
    /// The workspace key it is warm for.
    pub fingerprint: WorkspaceFp,
    /// The platform it is warm on.
    pub platform: Platform,
    /// The commit its working tree is put at.
    pub commit: CommitId,
    /// Where it goes.
    pub destination: PathBuf,
    /// The state root the destination is under. It is what the recorded answer about
    /// sharing file blocks is keyed by, and a build reads that record rather than
    /// asking a filesystem: a probe here would write into the project's bases
    /// directory, and a build rebuilt after a crash would write there again.
    pub state_dir: PathBuf,
    /// Where its content comes from.
    pub origin: Origin,
    /// The checkout that asked for it, read only for objects the remote does not have.
    pub objects: PathBuf,
    /// Paths the recipe keeps out of a copy.
    pub excludes: Vec<PathBuf>,
    /// Every package manager's install, in the order they run. Empty when the project
    /// has no package manager, and each is written through `corepack` or `mise` when
    /// the project pins a version and one of those is on the path ([`super::pin`]).
    pub installs: Vec<Install>,
    /// The project's build command, as an argument list. Empty unless a warm build was
    /// asked for and the command can run without a shell.
    pub warm: Vec<String>,
    /// The version of the Nodal that planned the build.
    pub nodal_version: Version,
    /// What every tool the recipe names answered when it was asked, at the plan.
    pub tools: BTreeMap<ToolName, ToolVersion>,
    /// The effective recipe the build was planned from, by content.
    pub recipe_digest: Digest,
    /// The instant the build was planned, which is what the row is stamped with.
    pub planned_at: Timestamp,
}

impl Params {
    fn row(&self) -> Base {
        Base {
            id: self.base,
            project_id: self.project,
            ws_fingerprint: self.fingerprint.clone(),
            platform: self.platform.clone(),
            commit: self.commit.clone(),
            path: self.destination.clone(),
            built_at: self.planned_at,
            last_used: self.planned_at,
            provenance: Some(Provenance {
                nodal_version: self.nodal_version.clone(),
                install: self
                    .installs
                    .iter()
                    .flat_map(|install| [&install.prepare, &install.argv])
                    .filter(|argv| !argv.is_empty())
                    .cloned()
                    .collect(),
                warm: self.warm.clone(),
                tools: self.tools.clone(),
                recipe: self.recipe_digest.clone(),
            }),
        }
    }
}

/// The plan that builds one base.
///
/// # Errors
/// [`Error::Render`] when the parameters could not be written as JSON for the journal.
pub fn plan(params: &Params, progress: &Arc<dyn Reporter>) -> Result<Plan> {
    let row = params.row();
    let json =
        serde_json::to_value(params).map_err(|source| Error::Render { kind: KIND, source })?;
    let commit = Box::new(move |tx: &rusqlite::Transaction<'_>, _: &Outputs| {
        bases::insert(tx, &row)?;
        Ok(nothing())
    });
    let mut plan = Plan::new(KIND, params.base.to_string(), json, commit)
        .recovering(Recovery::Resume)
        .then(Materialise {
            destination: params.destination.clone(),
            origin: params.origin.clone(),
            excludes: params.excludes.clone(),
            state_dir: params.state_dir.clone(),
            progress: Arc::clone(progress),
        })
        .then(Checkout {
            destination: params.destination.clone(),
            commit: params.commit.clone(),
            objects: params.objects.clone(),
            progress: Arc::clone(progress),
        });
    for tool in tools(&params.installs, &params.destination, &params.warm) {
        if tool.argv.is_empty() {
            continue;
        }
        plan = plan.then(Tool {
            destination: params.destination.clone(),
            name: tool.name,
            manager: tool.manager,
            argv: tool.argv,
            env: tool.env,
            note: tool.note,
            progress: Arc::clone(progress),
        });
    }
    Ok(plan
        .then(Promote { destination: params.destination.clone(), progress: Arc::clone(progress) }))
}

struct ToolStep {
    /// The journal key, which is what a resumed build and a failure report name.
    name: String,
    /// Whose install this is, for the two promises an install is held to
    /// ([`install`]). `None` for the warm build, which is the project's own command.
    manager: Option<PackageManager>,
    /// The program and its arguments.
    argv: Vec<String>,
    /// Variables it needs on top of the ones it inherits.
    env: Vec<(String, String)>,
    /// The progress line.
    note: String,
}

fn tools(installs: &[Install], destination: &Path, warm: &[String]) -> Vec<ToolStep> {
    let mut steps: Vec<ToolStep> = Vec::new();
    for install in installs.iter().filter(|install| install.at.in_base()) {
        let program = install.manager.program();
        if !install.prepare.is_empty() {
            steps.push(ToolStep {
                name: format!("install.{program}.environment"),
                manager: Some(install.manager),
                argv: runnable(&install.prepare, destination),
                env: install.env.clone(),
                note: phrase("making the environment", &install.prepare),
            });
        }
        let what = match &install.lockfile {
            Some(lockfile) => format!("installing dependencies from {}", lockfile.display()),
            None => String::from("installing dependencies with no lockfile to hold them to"),
        };
        steps.push(ToolStep {
            name: format!("install.{program}"),
            manager: Some(install.manager),
            argv: runnable(&install.argv, destination),
            env: install.env.clone(),
            note: phrase(&what, &install.argv),
        });
    }
    steps.push(ToolStep {
        name: String::from("warm"),
        manager: None,
        argv: warm.to_vec(),
        env: Vec::new(),
        note: phrase("warming the build", warm),
    });
    steps
}

pub(crate) fn runnable(argv: &[String], destination: &Path) -> Vec<String> {
    let mut resolved = argv.to_vec();
    if let Some(program) = resolved.first_mut()
        && program.contains('/')
    {
        *program = destination.join(&*program).to_string_lossy().into_owned();
    }
    resolved
}

fn phrase(what: &str, argv: &[String]) -> String {
    format!("{what}: {command}", command = argv.join(" "))
}

/// Rebuilds an interrupted base build from what the journal kept.
pub struct BaseBuild;

impl Rebuild for BaseBuild {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn rebuild(&self, record: &Operation) -> Result<Plan> {
        let params: Params = serde_json::from_value(record.params.clone()).map_err(|_| {
            Error::InvalidValue { kind: "base build parameters", value: record.params.to_string() }
        })?;
        let progress: Arc<dyn Reporter> = Arc::new(crate::substrate::progress::Stderr);
        plan(&params, &progress)
    }
}

struct Materialise {
    /// Where the base goes.
    destination: PathBuf,
    /// Where its content comes from.
    origin: Origin,
    /// Paths a copy leaves out.
    excludes: Vec<PathBuf>,
    /// The state root, which is what the recorded sharing answer is about.
    state_dir: PathBuf,
    /// Where the step says what it is doing.
    progress: Arc<dyn Reporter>,
}

impl Materialise {
    fn scratch(&self) -> PathBuf {
        beside(&self.destination, &format!(".{id}{PARTIAL_SUFFIX}", id = ulid::Ulid::new()))
    }

    fn sweep(&self) {
        let Some(parent) = self.destination.parent() else { return };
        let Some(name) = self.destination.file_name().and_then(std::ffi::OsStr::to_str) else {
            return;
        };
        let kept = format!("{name}{PARTIAL_SUFFIX}");
        let Ok(entries) = std::fs::read_dir(parent) else { return };
        for entry in entries.flatten() {
            let found = entry.file_name();
            let Some(found) = found.to_str() else { continue };
            if found == kept {
                continue;
            }
            if found.starts_with(&format!("{name}.")) && found.ends_with(PARTIAL_SUFFIX) {
                drop(std::fs::remove_dir_all(entry.path()));
            }
        }
    }

    fn copy(&self, source: &Path, into: &Path) -> Result<()> {
        let backend = workspace::select_backend(&Sharing::ensure(&self.state_dir));
        let mut excludes = Excludes::with_recipe(&self.excludes);
        for kept in workspace::tracked::enforce(source, &mut excludes)? {
            self.progress.line(&kept.to_string());
        }
        let report = backend.clone_tree(source, into, &excludes)?;
        self.progress.line(&format!(
            "copied {files} file(s) with the {backend} backend",
            files = report.files,
            backend = backend.name()
        ));
        Ok(())
    }
}

impl Step for Materialise {
    fn key(&self) -> String {
        String::from("clone")
    }

    fn apply(&self) -> Result<Output> {
        let destination = work(&self.destination)?;
        if destination.is_dir() {
            if mark_of(destination).exists() {
                self.progress.line("carrying on with the clone the last attempt made");
            } else {
                self.progress.line("the base directory is already there");
            }
            return Ok(nothing());
        }
        let parent = self.destination.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
        self.sweep();
        let scratch = self.scratch();
        self.progress.line(&format!("building from {}", self.origin.describe()));
        match &self.origin {
            Origin::Remote { url } => {
                git::clone(url, &scratch)?;
            }
            Origin::Checkout { path } => {
                git::clone(path, &scratch)?;
            }
            Origin::Neighbour { path, .. } => self.copy(path, &scratch)?,
        }
        Git::open(&scratch)?.scrub(&scrub::Options::default())?;
        mark(&self.destination)?;
        std::fs::rename(&scratch, &self.destination).map_err(Error::io(&scratch))?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        self.sweep();
        remove(&legacy_of(&self.destination))?;
        remove(&self.destination)?;
        let mark = mark_of(&self.destination);
        if mark.is_file() {
            std::fs::remove_file(&mark).map_err(Error::io(&mark))?;
        }
        Ok(())
    }
}

struct Checkout {
    /// The base.
    destination: PathBuf,
    /// The commit it is keyed to.
    commit: CommitId,
    /// The checkout that asked for the base, for objects the remote does not have.
    objects: PathBuf,
    /// Where the step says what it is doing.
    progress: Arc<dyn Reporter>,
}

impl Checkout {
    fn reach(&self, git: &Git) -> Result<()> {
        let rev = self.commit.as_str();
        if git.has_commit(rev)? {
            return Ok(());
        }
        self.progress.line("fetching the commit the base is keyed to");
        if git.fetch(ORIGIN).is_ok() && git.has_commit(rev)? {
            return Ok(());
        }
        self.progress.line("the remote does not have it; taking the objects from the checkout");
        git.fetch_from(&self.objects, rev)?;
        if git.has_commit(rev)? {
            return Ok(());
        }
        Err(Error::BaseCommitMissing { commit: rev.to_owned() })
    }
}

impl Step for Checkout {
    fn key(&self) -> String {
        String::from("checkout")
    }

    fn apply(&self) -> Result<Output> {
        let git = Git::open(work(&self.destination)?)?;
        self.reach(&git)?;
        self.progress.line(&format!("checking out {}", self.commit));
        git.checkout_detached(self.commit.as_str())?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

struct Tool {
    /// Where it runs.
    destination: PathBuf,
    /// What the step is called in the journal. One install step per package manager,
    /// so the name carries which manager it belongs to.
    name: String,
    /// Whose install this is; `None` for the warm build.
    manager: Option<PackageManager>,
    /// The program and its arguments.
    argv: Vec<String>,
    /// Variables it needs on top of the ones it inherits.
    env: Vec<(String, String)>,
    /// The progress line it writes before it runs.
    note: String,
    /// Where the step says what it is doing.
    progress: Arc<dyn Reporter>,
}

impl Step for Tool {
    fn key(&self) -> String {
        self.name.clone()
    }

    fn apply(&self) -> Result<Output> {
        self.progress.line(&self.note);
        let dir = work(&self.destination)?;
        match self.manager {
            Some(manager) => install(dir, manager, &self.argv, &self.env)?,
            None => run(dir, &self.argv, &self.env)?,
        }
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        Ok(())
    }
}

struct Promote {
    /// Where the base goes.
    destination: PathBuf,
    /// Where the step says what it is doing.
    progress: Arc<dyn Reporter>,
}

impl Step for Promote {
    fn key(&self) -> String {
        String::from("promote")
    }

    fn apply(&self) -> Result<Output> {
        let destination = work(&self.destination)?;
        if !destination.is_dir() {
            return Err(Error::BaseGone { path: destination.to_path_buf() });
        }
        let mark = mark_of(destination);
        if !mark.exists() {
            return Ok(nothing());
        }
        std::fs::remove_file(&mark).map_err(Error::io(&mark))?;
        self.progress.line("the base is built");
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        if !self.destination.is_dir() || mark_of(&self.destination).exists() {
            return Ok(());
        }
        mark(&self.destination)
    }
}

pub(crate) fn run(dir: &Path, argv: &[String], env: &[(String, String)]) -> Result<()> {
    let Some((program, rest)) = argv.split_first() else {
        return Ok(());
    };
    let output = capture(Some(dir), program, rest, env)?;
    if output.status.success() {
        return Ok(());
    }
    Err(failed(dir, program, rest, &output, Vec::new()))
}

fn failed(
    dir: &Path,
    program: &str,
    args: &[String],
    output: &std::process::Output,
    put_back: Vec<PathBuf>,
) -> Error {
    Error::Tool {
        program: program.to_owned(),
        args: args.to_vec(),
        dir: dir.to_path_buf(),
        code: output.status.code(),
        put_back,
        output: Box::new(crate::error::Streams {
            stdout: tail(&output.stdout),
            stderr: tail(&output.stderr),
        }),
    }
}

pub(crate) fn install(
    dir: &Path,
    manager: PackageManager,
    argv: &[String],
    env: &[(String, String)],
) -> Result<()> {
    let Some((program, rest)) = argv.split_first() else {
        return Ok(());
    };
    let output = capture(Some(dir), program, rest, env)?;
    let put_back = restore_tracked(dir)?;
    let tool = manager.program().to_owned();
    if output.status.success() {
        if put_back.is_empty() {
            return Ok(());
        }
        return Err(Error::InstallWroteTracked { tool, paths: put_back, dir: dir.to_path_buf() });
    }
    if let Some(sentence) = disagreement(manager, &output) {
        let lockfile = super::pin::lockfile_of(manager, dir)
            .map_or_else(|| manager.lockfiles()[0].to_owned(), |name| name.display().to_string());
        return Err(Error::LockfileMismatch {
            tool,
            lockfile,
            manifest: manager.manifest().to_owned(),
            sentence,
        });
    }
    Err(failed(dir, program, rest, &output, put_back))
}

fn restore_tracked(dir: &Path) -> Result<Vec<PathBuf>> {
    let git = Git::open(dir)?;
    let changed = git.changed_tracked()?;
    if !changed.is_empty() {
        git.reset_to_head()?;
    }
    Ok(changed)
}

fn disagreement(manager: PackageManager, output: &std::process::Output) -> Option<String> {
    let phrases = manager.lockfile_disagrees();
    let (stdout, stderr) =
        (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    [&stdout, &stderr]
        .into_iter()
        .flat_map(|stream| stream.lines())
        .find(|line| phrases.iter().any(|phrase| line.contains(phrase)))
        .map(|line| line.trim().to_owned())
}

fn capture(
    dir: Option<&Path>,
    program: &str,
    args: &[String],
    env: &[(String, String)],
) -> Result<std::process::Output> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().map_err(|source| Error::ToolSpawn { program: program.to_owned(), source })
}

fn tail(stream: &[u8]) -> String {
    let text = String::from_utf8_lossy(stream);
    let text = text.trim_end();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

/// This host, as [`pin`](super::pin) asks about it.
pub struct ThisHost;

impl super::pin::Host for ThisHost {
    fn on_path(&self, program: &str) -> bool {
        super::pin::on_path(program)
    }

    fn version(&self, program: &str) -> Option<String> {
        let asked = [String::from("--version")];
        let output = capture(None, program, &asked, &[]).ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        text.lines().next().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty())
    }
}

fn remove(path: &Path) -> Result<()> {
    remove_tree(path)
}

/// Installing dependencies, as one package manager spells it: frozen to `lockfile` when
/// the project carries one, plain when it carries none.
#[must_use]
pub fn install_argv(
    manager: PackageManager,
    lockfile: Option<&Path>,
    pinned_major: Option<u32>,
) -> Vec<String> {
    let program = manager.program().to_owned();
    let words: &[&str] = match (manager, lockfile) {
        (PackageManager::Pip, _) => {
            return vec![
                format!("{VENV}/bin/{program}"),
                String::from("install"),
                String::from("-r"),
                String::from(PIP_REQUIREMENTS),
            ];
        }
        (PackageManager::Cargo, Some(_)) => &["fetch", "--locked"],
        (PackageManager::Cargo, None) => &["fetch"],
        (PackageManager::Uv, Some(_)) => &["sync", "--frozen"],
        (PackageManager::Uv, None) => &["sync"],
        (PackageManager::Npm, Some(_)) => &["ci"],
        (PackageManager::Pnpm | PackageManager::Bun, Some(_)) => &["install", "--frozen-lockfile"],
        (PackageManager::Yarn, Some(_)) if pinned_major == Some(1) => {
            &["install", "--frozen-lockfile"]
        }
        (PackageManager::Yarn, Some(_)) => &["install", "--immutable"],
        (
            PackageManager::Npm
            | PackageManager::Pnpm
            | PackageManager::Bun
            | PackageManager::Yarn
            | PackageManager::Poetry,
            _,
        ) => &["install"],
    };
    std::iter::once(program).chain(words.iter().map(|word| (*word).to_owned())).collect()
}

/// The file `pip` is handed. The same name the recipe reads `pip` out of
/// (`crate::recipe::infer::package_manager`), so the file that says the manager is
/// there is the file it installs from.
pub const PIP_REQUIREMENTS: &str = "requirements.txt";

/// The project's build command as an argument list, when a warm build was asked for.
#[must_use]
pub fn warm_argv(recipe: &Recipe, warm: bool) -> Vec<String> {
    if !warm {
        return Vec::new();
    }
    recipe.commands.build.as_ref().and_then(|line| argv(line.as_str())).unwrap_or_default()
}

const SHELL_SYNTAX: &[char] = &[
    '|', '&', ';', '<', '>', '(', ')', '$', '`', '\\', '"', '\'', '*', '?', '[', ']', '{', '}',
    '~', '#', '!', '\n',
];

fn argv(line: &str) -> Option<Vec<String>> {
    if line.contains(SHELL_SYNTAX) {
        return None;
    }
    let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
    (!words.is_empty()).then_some(words)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Install, argv, install_argv, runnable, tools, warm_argv};
    use crate::model::recipe::{CommandLine, PackageManager, Recipe};
    use crate::substrate::pin::Site;

    fn recipe(managers: &[PackageManager], build: Option<&str>) -> Recipe {
        let mut recipe = Recipe { package_manager: managers.to_vec(), ..Recipe::default() };
        recipe.commands.build = build.map(|line| CommandLine::parse(line).unwrap());
        recipe
    }

    #[test]
    fn each_package_manager_installs_in_its_own_words() {
        assert_eq!(install_argv(PackageManager::Pnpm, None, None), ["pnpm", "install"]);
        assert_eq!(install_argv(PackageManager::Cargo, None, None), ["cargo", "fetch"]);
        assert_eq!(install_argv(PackageManager::Uv, None, None), ["uv", "sync"]);
        assert_eq!(
            install_argv(PackageManager::Pip, None, None),
            [".venv/bin/pip", "install", "-r", "requirements.txt"],
            "pip is run out of the environment the build made, and handed its file"
        );
    }

    #[test]
    fn a_project_with_a_lockfile_installs_frozen_to_it() {
        let frozen = |manager: PackageManager| {
            let name = manager.lockfiles()[0];
            install_argv(manager, Some(Path::new(name)), None)
        };
        assert_eq!(frozen(PackageManager::Npm), ["npm", "ci"]);
        assert_eq!(frozen(PackageManager::Pnpm), ["pnpm", "install", "--frozen-lockfile"]);
        assert_eq!(frozen(PackageManager::Yarn), ["yarn", "install", "--immutable"], "Berry");
        assert_eq!(
            install_argv(PackageManager::Yarn, Some(Path::new("yarn.lock")), Some(1)),
            ["yarn", "install", "--frozen-lockfile"],
            "Yarn 1.x ignores --immutable and saves the lockfile"
        );
        assert_eq!(
            install_argv(PackageManager::Yarn, Some(Path::new("yarn.lock")), Some(4)),
            ["yarn", "install", "--immutable"]
        );
        assert_eq!(frozen(PackageManager::Bun), ["bun", "install", "--frozen-lockfile"]);
        assert_eq!(frozen(PackageManager::Uv), ["uv", "sync", "--frozen"]);
        assert_eq!(frozen(PackageManager::Cargo), ["cargo", "fetch", "--locked"]);
        assert_eq!(frozen(PackageManager::Poetry), ["poetry", "install"], "no frozen form");
        assert_eq!(
            frozen(PackageManager::Pip),
            [".venv/bin/pip", "install", "-r", "requirements.txt"],
            "pip is already frozen to the file it is handed"
        );
    }

    #[test]
    fn an_install_with_no_lockfile_says_so_in_its_line() {
        let plain = Install {
            manager: PackageManager::Pnpm,
            prepare: Vec::new(),
            argv: vec![String::from("pnpm"), String::from("install")],
            env: Vec::new(),
            at: Site::Base,
            lockfile: None,
        };
        let frozen = Install { lockfile: Some(PathBuf::from("pnpm-lock.yaml")), ..plain.clone() };
        let note = |install: &Install| {
            tools(std::slice::from_ref(install), Path::new("/base"), &[]).remove(0).note
        };
        assert_eq!(
            note(&plain),
            "installing dependencies with no lockfile to hold them to: pnpm install"
        );
        assert_eq!(note(&frozen), "installing dependencies from pnpm-lock.yaml: pnpm install");
    }

    #[test]
    fn a_program_inside_the_base_is_run_by_its_whole_path() {
        let base = Path::new("/state/b/ABCD1234");
        let inside = runnable(&install_argv(PackageManager::Pip, None, None), base);
        assert_eq!(inside[0], "/state/b/ABCD1234/.venv/bin/pip");
        assert_eq!(&inside[1..], ["install", "-r", "requirements.txt"]);

        let named = runnable(&install_argv(PackageManager::Pnpm, None, None), base);
        assert_eq!(named, ["pnpm", "install"], "a name is for the path to find");
        assert!(runnable(&[], base).is_empty(), "an empty list has no program to resolve");
    }

    #[test]
    fn a_warm_build_runs_only_when_it_was_asked_for() {
        let recipe = recipe(&[PackageManager::Pnpm], Some("pnpm run build"));
        assert_eq!(warm_argv(&recipe, false), [] as [String; 0]);
        assert_eq!(warm_argv(&recipe, true), ["pnpm", "run", "build"]);
    }

    #[test]
    fn a_base_runs_no_install_whose_output_the_homes_never_receive() {
        let moved = Install {
            manager: PackageManager::Pnpm,
            prepare: Vec::new(),
            argv: vec![String::from("pnpm"), String::from("install")],
            env: Vec::new(),
            at: Site::Home { output: PathBuf::from("node_modules") },
            lockfile: None,
        };
        let kept = Install { at: Site::Base, ..moved.clone() };

        let names = |install: &Install| -> Vec<String> {
            tools(std::slice::from_ref(install), Path::new("/base"), &[])
                .into_iter()
                .map(|step| step.name)
                .collect()
        };
        assert_eq!(names(&kept), ["install.pnpm", "warm"]);
        assert_eq!(names(&moved), ["warm"], "the base would write what no home reads");
    }

    #[test]
    fn a_command_line_written_for_a_shell_is_not_run() {
        assert_eq!(argv("pnpm run build"), Some(vec!["pnpm".into(), "run".into(), "build".into()]));
        assert_eq!(argv("pnpm build && pnpm test"), None);
        assert_eq!(argv("VAR=1 pnpm build > log"), None);
        assert_eq!(argv("   "), None);
    }
}
