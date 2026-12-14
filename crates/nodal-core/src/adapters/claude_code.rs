//! The Claude Code integration: four hooks, and what each of them is allowed to assume.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;

use crate::adapters::settings::{self, Hook, Scope};
use crate::env::files;
use crate::lifecycle::marker;
use crate::lifecycle::ops::new::{self, Request};
use crate::model::{
    Actor, ActorKind, ActorName, EnvId, Epistemic, EventKind, Objective, Slug, UnitId,
};
use crate::store::{Store, environments, events};
use crate::{Error, Result, context, recipe, substrate};

/// What the provider hook prints when it cannot answer with a unit home.
pub const REFUSED: &str = "./nodal-worktree-create-refused";

/// The line that hides the settings file Nodal writes into a home, in the form
/// `.git/info/exclude` takes: anchored at the top of the tree, so a `.claude/` a
/// project keeps somewhere else is not covered by it.
pub const EXCLUDE: &str = "/.claude/settings.json";

/// Where Claude Code keeps the worktrees it makes for itself, under a project root.
pub const DEFAULT_WORKTREES: &str = ".claude/worktrees";

const UNNAMED: &str = "session";

const NAMES: usize = 100;

/// The name of the provider event.
pub const WORKTREE_CREATE: &str = "WorktreeCreate";

/// The name of the event that fires when a session begins.
pub const SESSION_START: &str = "SessionStart";

/// The name of the event that fires when a session ends.
pub const STOP: &str = "Stop";

/// The name of the event that was registered and never seen to fire.
pub const WORKTREE_REMOVE: &str = "WorktreeRemove";

const CREATE_TIMEOUT: u32 = 900;

const TAIL_LINES: usize = 4096;

const AGENT: &str = "claude-code";

const SEPARATORS: [char; 2] = ['/', '\\'];

/// The payload Claude Code sends on standard input.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Payload {
    /// The event Claude Code says it is firing.
    pub hook_event_name: String,
    /// The directory the event is about: the project for a creation, the unit home for
    /// everything after it.
    pub cwd: PathBuf,
    /// The handle Claude derived from the opening prompt. `WorktreeCreate` only.
    pub name: String,
    /// The session's transcript. Empty in the desktop application.
    pub transcript_path: String,
    /// The session's last message, which the command line sends and the desktop does
    /// not.
    pub last_assistant_message: String,
}

impl Payload {
    /// The payload on `reader`, or an empty one when there is nothing to read.
    ///
    /// # Errors
    /// [`Error::Io`] when standard input cannot be read.
    pub fn read(mut reader: impl std::io::Read) -> Result<Self> {
        let mut text = String::new();
        reader.read_to_string(&mut text).map_err(Error::io("<stdin>"))?;
        Ok(serde_json::from_str(&text).unwrap_or_default())
    }

    /// The handle to give the unit, when the payload carries one Nodal can use.
    #[must_use]
    pub fn slug(&self) -> Option<Slug> {
        Slug::parse(self.name.trim()).ok()
    }

    /// What the unit is for, as far as anything here knows.
    #[must_use]
    pub fn objective(&self) -> Option<Objective> {
        Objective::parse(self.name.trim()).ok()
    }
}

/// The hooks `nodal init` installs, in the order they are written.
#[must_use]
pub fn hooks() -> Vec<Hook> {
    vec![
        Hook {
            event: WORKTREE_CREATE,
            command: format!(
                "if command -v nodal >/dev/null 2>&1; then exec nodal claude-code \
                 worktree-create; fi; echo 'nodal: not on PATH, so no unit was made for this \
                 session' >&2; echo '{REFUSED}'; exit 1"
            ),
            timeout: Some(CREATE_TIMEOUT),
        },
        observer(SESSION_START, "session-start"),
        observer(STOP, "stop"),
        observer(WORKTREE_REMOVE, "worktree-remove"),
    ]
}

fn observer(event: &'static str, verb: &str) -> Hook {
    Hook {
        event,
        command: format!(
            "if command -v nodal >/dev/null 2>&1; then exec nodal claude-code {verb}; fi"
        ),
        timeout: None,
    }
}

/// Whether Claude Code would accept `path` as the directory to work in.
#[must_use]
pub fn acceptable(path: &Path) -> bool {
    let text = path.to_string_lossy();
    path.is_absolute() && !text.split(SEPARATORS).any(|part| part == "." || part == "..")
}

/// `WorktreeCreate`: make the unit Claude is about to work in, and answer with its home.
///
/// # Errors
/// [`Error::InvalidValue`] when the directory that was made is not a path Claude would
/// accept, and whatever the create or the worktree itself reported.
pub fn worktree_create(store: &mut Store, payload: &Payload) -> Result<PathBuf> {
    let root = project_root(payload);
    if let Some((home, _)) = new::containing_home(store.conn(), &root)? {
        return answer(home);
    }
    if recipe::load(&root)?.file.is_none() {
        return default_worktree(&root, payload);
    }
    let request = Request {
        source: root.clone(),
        objective: payload.objective(),
        objective_epistemic: Epistemic::Observed,
        name: payload.slug(),
        parent_branch: None,
        hooks: true,
        carry: false,
    };
    let progress: Arc<dyn substrate::Reporter> = substrate::sink(false);
    let report = new::create(store, &request, &progress)?;
    let unit = report.unit.id;
    let environment = report
        .unit
        .environment
        .ok_or_else(|| refusal(String::from("the unit was made without a home")))?;
    let home = answer(environment.home)?;
    let subject = (unit, Some(environment.id));
    furnish(store, &home, subject);
    told(
        store,
        subject,
        EventKind::Attached,
        Epistemic::Observed,
        String::from("claude code took this home for a session"),
    );
    Ok(home)
}

fn answer(home: PathBuf) -> Result<PathBuf> {
    if acceptable(&home) {
        return Ok(home);
    }
    Err(refusal(format!("{} is not a path Claude Code would accept", home.display())))
}

fn furnish(store: &Store, home: &Path, subject: (UnitId, Option<EnvId>)) {
    let causes = match context::refresh_at(store.conn(), home) {
        Ok(report) => {
            context::report_notes(&report);
            report.notes.into_iter().map(|note| note.cause).collect()
        }
        Err(error) => {
            let cause = format!("the home could not be furnished: {error}");
            eprintln!("nodal: context: {cause}");
            vec![cause]
        }
    };
    for cause in causes {
        told(store, subject, EventKind::Note, Epistemic::Observed, cause);
    }
}

/// Put the settings a session will read into `home`, and say what could not be done.
///
/// # Errors
/// [`Error::Io`] when the project's file cannot be read or the home's cannot be
/// written, and [`Error::InvalidValue`] when the project's file is not a JSON object.
pub fn carry_settings(
    root: &Path,
    home: &Path,
    git: &crate::git::Git,
    tracks: &files::Tracks,
) -> Result<Vec<String>> {
    let path = home.join(settings::FILE);
    if !tracks.may_write(settings::FILE) {
        let held = read(&path)?;
        if tracks.tracks(settings::FILE) && !settings::holds_hooks(&held) {
            return Ok(vec![hookless()]);
        }
        return Ok(tracks.cause().map(|_| tracks.left_alone(settings::FILE)).into_iter().collect());
    }
    let mut notes = Vec::new();
    let held = read(&path)?;
    notes.extend(hide(git));
    if held.is_empty() {
        let (text, note) = settings_for(root)?;
        notes.extend(note);
        let directory = home.join(settings::DIR);
        std::fs::create_dir_all(&directory).map_err(Error::io(&directory))?;
        context::atomic::write_in_home(home, &path, &text)?;
    } else if !settings::holds_hooks(&held) {
        notes.push(hookless());
    }
    Ok(notes)
}

fn hookless() -> String {
    format!(
        "{} in this home declares none of nodal's hooks, so nothing observes this session \
         starting or stopping and this unit records only what a command writes. Commit the \
         hooks, or run `nodal init --claude-hooks` to put them in your own settings.",
        settings::FILE
    )
}

fn settings_for(root: &Path) -> Result<(String, Option<String>)> {
    let held = read(&settings::path(root))?;
    if held.trim().is_empty() {
        return Ok((settings::add("", &hooks())?.unwrap_or_default(), None));
    }
    if settings::holds_hooks(&held) {
        return Ok((held, None));
    }
    Ok((held, Some(hookless())))
}

fn hide(git: &crate::git::Git) -> Option<String> {
    let hidden = git.layout().and_then(|layout| files::exclude(&layout.common_dir, &[EXCLUDE]));
    hidden.err().map(|error| {
        format!("info/exclude: {error}; {} will show in git status in this home", settings::FILE)
    })
}

fn told(
    store: &Store,
    subject: (UnitId, Option<EnvId>),
    kind: EventKind,
    epistemic: Epistemic,
    body: String,
) {
    if let Err(error) = record(store, subject, kind, epistemic, body) {
        eprintln!("nodal: the unit's log could not be written: {error}");
    }
}

fn record(
    store: &Store,
    subject: (UnitId, Option<EnvId>),
    kind: EventKind,
    epistemic: Epistemic,
    body: String,
) -> Result<()> {
    let line = events::Line { actor: claude()?, kind, epistemic, body };
    events::note_as(store.conn(), subject, line, &[])
}

/// `SessionStart`: the memory of the unit the session is starting in, when it is in one.
///
/// # Errors
/// [`Error::Io`] when the home carries a memory that cannot be read.
pub fn session_start(payload: &Payload) -> Result<Option<String>> {
    let home = &payload.cwd;
    if marker::read(home)?.is_none() {
        return Ok(None);
    }
    let file = home.join(context::FILE);
    match std::fs::read_to_string(&file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(&file)(error)),
    }
}

/// `Stop`: record what the session said last as a handoff somebody stated.
///
/// # Errors
/// [`Error::Store`] when the event cannot be written.
pub fn stop(store: &Store, payload: &Payload) -> Result<bool> {
    let Some(unit) = marker::read(&payload.cwd)? else { return Ok(false) };
    let Some(message) = last_message(payload) else { return Ok(false) };
    record(
        store,
        (unit, environment_at(store, unit, &payload.cwd)?),
        EventKind::Handoff,
        Epistemic::Stated,
        message,
    )?;
    Ok(true)
}

/// `WorktreeRemove`: note that a session let go of a home, and remove nothing.
///
/// # Errors
/// [`Error::Store`] when the event cannot be written.
pub fn worktree_remove(store: &Store, payload: &Payload) -> Result<bool> {
    let Some(unit) = marker::read(&payload.cwd)? else { return Ok(false) };
    record(
        store,
        (unit, environment_at(store, unit, &payload.cwd)?),
        EventKind::Detached,
        Epistemic::Observed,
        String::from("claude code let go of this home; the unit was left as it is"),
    )?;
    Ok(true)
}

fn environment_at(store: &Store, unit: UnitId, cwd: &Path) -> Result<Option<EnvId>> {
    Ok(environments::latest_for_unit(store.conn(), unit)?
        .filter(|environment| environment.home == cwd)
        .map(|environment| environment.id))
}

fn project_root(payload: &Payload) -> PathBuf {
    if payload.cwd.as_os_str().is_empty() { PathBuf::from(".") } else { payload.cwd.clone() }
}

fn claude() -> Result<Actor> {
    Ok(Actor { kind: ActorKind::Agent, name: ActorName::parse(AGENT)? })
}

fn refusal(why: String) -> Error {
    Error::InvalidValue { kind: "claude code worktree", value: why }
}

fn default_worktree(root: &Path, payload: &Payload) -> Result<PathBuf> {
    let Ok(git) = crate::git::Git::open(root) else { return work_in_place(root) };
    let top = git.top_level()?;
    let wanted = payload.slug().map_or_else(|| String::from(UNNAMED), |slug| slug.to_string());
    let directory = top.join(DEFAULT_WORKTREES);
    let name = free_name(&git, &directory, &wanted)?;
    let home = answer(directory.join(&name))?;
    if let Some(parent) = home.parent() {
        std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
    }
    git.add_worktree(&home, &name)?;
    eprintln!(
        "nodal: {} has no {}, so this session was given the worktree claude code makes for \
         itself; run `nodal init` there to get a unit instead",
        top.display(),
        recipe::FILE_NAME
    );
    Ok(home)
}

fn work_in_place(root: &Path) -> Result<PathBuf> {
    let here = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    eprintln!(
        "nodal: {} is not a git repository, so there is no worktree to make; this session \
         works where it started",
        here.display()
    );
    answer(here)
}

fn free_name(git: &crate::git::Git, directory: &Path, wanted: &str) -> Result<String> {
    for attempt in 1..=NAMES {
        let name = if attempt == 1 { wanted.to_owned() } else { format!("{wanted}-{attempt}") };
        if !directory.join(&name).exists() && !git.branch_exists(&name)? {
            return Ok(name);
        }
    }
    Err(refusal(format!("{} already holds {NAMES} worktrees called {wanted}", directory.display())))
}

fn last_message(payload: &Payload) -> Option<String> {
    let sent = payload.last_assistant_message.trim();
    if !sent.is_empty() {
        return Some(sent.to_owned());
    }
    let path = payload.transcript_path.trim();
    if path.is_empty() {
        return None;
    }
    last_in_transcript(Path::new(path))
}

fn last_in_transcript(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut found = None;
    for line in BufReader::new(file).lines().take(TAIL_LINES) {
        let Ok(line) = line else { break };
        let Ok(record) = serde_json::from_str::<Spoken>(&line) else { continue };
        if let Some(text) = record.text() {
            found = Some(text);
        }
    }
    found
}

#[derive(Debug, Deserialize)]
struct Spoken {
    /// What kind of record it is. An answer is `assistant`.
    #[serde(rename = "type", default)]
    kind: String,
    /// Whether the record belongs to a sub-agent rather than to the session itself.
    #[serde(rename = "isSidechain", default)]
    sidechain: bool,
    /// Where the text is.
    #[serde(default)]
    message: Option<Spoke>,
}

impl Spoken {
    fn text(self) -> Option<String> {
        if self.kind != "assistant" || self.sidechain {
            return None;
        }
        let blocks = self.message?.content;
        let text: Vec<String> = blocks.into_iter().filter_map(|block| block.text).collect();
        let joined = text.join("\n").trim().to_owned();
        (!joined.is_empty()).then_some(joined)
    }
}

#[derive(Debug, Deserialize)]
struct Spoke {
    /// Its blocks. Text blocks are the only ones read.
    #[serde(default)]
    content: Vec<Said>,
}

#[derive(Debug, Deserialize)]
struct Said {
    /// Its text, which only a text block has.
    #[serde(default)]
    text: Option<String>,
}

/// What an install of the hooks did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The settings file that was written.
    pub path: PathBuf,
    /// Which file it was: the person's own, or the project's.
    pub scope: Scope,
    /// The events it now answers, in the order they were written.
    pub events: Vec<&'static str>,
    /// Whether the install made the file.
    pub created: bool,
}

/// Write Nodal's hooks into the settings file at `path`.
///
/// # Errors
/// [`Error::InvalidValue`] when the settings file is not a JSON object, and
/// [`Error::Io`] when it cannot be read or written.
pub fn install(path: &Path, scope: Scope) -> Result<Option<Installed>> {
    let before = read(path)?;
    let hooks = hooks();
    let Some(after) = settings::add(&before, &hooks)? else { return Ok(None) };
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(Error::io(directory))?;
    }
    std::fs::write(path, after).map_err(Error::io(path))?;
    Ok(Some(Installed {
        path: path.to_path_buf(),
        scope,
        events: hooks.iter().map(|hook| hook.event).collect(),
        created: before.is_empty(),
    }))
}

/// Take Nodal's hooks out of the settings file at `path`.
///
/// # Errors
/// [`Error::Io`] when the file cannot be read, written or removed.
pub fn uninstall(path: &Path) -> Result<bool> {
    let before = read(path)?;
    let Some(after) = settings::remove(&before, &hooks()) else { return Ok(false) };
    if !settings::is_empty(&after) {
        std::fs::write(path, after).map_err(Error::io(path))?;
        return Ok(true);
    }
    std::fs::remove_file(path).map_err(Error::io(path))?;
    if let Some(directory) = path.parent() {
        drop(std::fs::remove_dir(directory));
    }
    Ok(true)
}

/// The settings file's text, or nothing at all when there is no file.
///
/// # Errors
/// [`Error::Io`] when the file is there and cannot be read.
pub fn read(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(Error::io(path)(error)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail by panicking")]

    use std::path::Path;

    use super::{
        Payload, REFUSED, SESSION_START, STOP, WORKTREE_CREATE, WORKTREE_REMOVE, acceptable, hooks,
        last_message,
    };
    use crate::adapters::settings::MARKER;

    const DESKTOP_CREATE: &str = r#"{"session_id":"65c3d11f-676b-40d3-962a-d4f001021ba4","transcript_path":"","cwd":"/Users/dev/project","hook_event_name":"WorktreeCreate","name":"say-hi-6fac65"}"#;

    const DESKTOP_START: &str = r#"{"session_id":"8e18d129-e9d9-4893-b8dc-429739268683","transcript_path":"","cwd":"/Users/dev/project-wt-60452","hook_event_name":"SessionStart","source":"startup"}"#;

    #[test]
    fn the_payload_the_desktop_sends_is_read_for_what_it_carries() {
        let payload: Payload = serde_json::from_str(DESKTOP_CREATE).unwrap();
        assert_eq!(payload.hook_event_name, WORKTREE_CREATE);
        assert_eq!(payload.cwd, Path::new("/Users/dev/project"));
        assert_eq!(payload.slug().unwrap().as_str(), "say-hi-6fac65");
        assert_eq!(payload.objective().unwrap().as_str(), "say-hi-6fac65");
        assert!(payload.transcript_path.is_empty(), "the desktop sends no transcript");
    }

    #[test]
    fn a_payload_with_a_field_nodal_has_never_seen_is_still_read() {
        let payload: Payload =
            serde_json::from_str(r#"{"cwd":"/tmp/x","name":"a-slug","invented":42}"#).unwrap();
        assert_eq!(payload.cwd, Path::new("/tmp/x"));
        assert_eq!(payload.slug().unwrap().as_str(), "a-slug");
    }

    #[test]
    fn a_payload_that_is_not_json_is_an_empty_payload_and_not_a_panic() {
        let payload = Payload::read("not json".as_bytes()).unwrap();
        assert!(payload.cwd.as_os_str().is_empty());
        assert!(payload.slug().is_none());
    }

    #[test]
    fn the_refusal_is_a_path_claude_code_would_not_accept() {
        assert!(!acceptable(Path::new(REFUSED)), "the refusal would be taken for a directory");
    }

    #[test]
    fn only_an_absolute_path_with_no_dot_segment_is_answered_with() {
        assert!(acceptable(Path::new("/home/dev/.nodal/p/e/01J")));
        assert!(!acceptable(Path::new("home/dev/unit")));
        assert!(!acceptable(Path::new("/home/dev/../dev/unit")));
        assert!(!acceptable(Path::new("/home/dev/./unit")));
        assert!(!acceptable(Path::new("")));
    }

    #[test]
    fn every_installed_command_names_nodal_and_no_path_of_this_machine() {
        let installed = hooks();
        let events: Vec<&str> = installed.iter().map(|hook| hook.event).collect();
        assert_eq!(events, vec![WORKTREE_CREATE, SESSION_START, STOP, WORKTREE_REMOVE]);
        for hook in &installed {
            assert!(hook.command.contains(MARKER), "{}", hook.command);
            let absolute: Vec<&str> = hook
                .command
                .split(|character: char| character.is_whitespace() || character == '>')
                .filter(|token| token.starts_with('/'))
                .collect();
            assert_eq!(
                absolute,
                vec!["/dev/null"],
                "a command names a directory of this machine: {}",
                hook.command
            );
            assert!(hook.command.contains("command -v nodal"), "{}", hook.command);
        }
    }

    #[test]
    fn only_the_provider_answers_when_nodal_is_missing() {
        let installed = hooks();
        let provider = &installed[0];
        assert!(provider.command.contains(REFUSED), "{}", provider.command);
        assert!(provider.timeout.is_some(), "a create may have to build a base first");
        for observer in &installed[1..] {
            assert!(!observer.command.contains(REFUSED), "{}", observer.command);
            assert!(!observer.command.contains("exit 1"), "{}", observer.command);
        }
    }

    #[test]
    fn the_last_message_comes_from_the_payload_when_the_payload_carries_one() {
        let payload = Payload {
            last_assistant_message: String::from("  the parser still fails on two-digit years  "),
            ..Payload::default()
        };
        assert_eq!(
            last_message(&payload).unwrap(),
            "the parser still fails on two-digit years",
            "the message was not trimmed"
        );
    }

    #[test]
    fn a_session_that_sent_neither_a_message_nor_a_transcript_is_not_recorded() {
        let payload: Payload = serde_json::from_str(DESKTOP_START).unwrap();
        assert!(last_message(&payload).is_none(), "the desktop's silence became a handoff");
    }

    #[test]
    fn the_last_thing_the_session_said_is_read_out_of_a_transcript() {
        let directory = tempfile::TempDir::new().unwrap();
        let file = directory.path().join("session.jsonl");
        std::fs::write(
            &file,
            "{\"type\":\"user\",\"message\":{\"content\":\"do the thing\"}}\n\
             {\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"first\"}]}}\n\
             {\"type\":\"assistant\",\"isSidechain\":true,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"a subagent\"}]}}\n\
             not a line of json\n\
             {\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"last\"}]}}\n",
        )
        .unwrap();
        let payload = Payload { transcript_path: file.display().to_string(), ..Payload::default() };
        assert_eq!(last_message(&payload).unwrap(), "last");
    }

    #[test]
    fn a_transcript_that_is_not_there_is_silence_and_not_a_failure() {
        let payload = Payload {
            transcript_path: String::from("/nowhere/at/all.jsonl"),
            ..Payload::default()
        };
        assert!(last_message(&payload).is_none());
    }
}
