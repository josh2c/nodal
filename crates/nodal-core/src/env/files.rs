//! The activation files: `.nodal/env`, `.envrc`, `.nodal/manifest.toml`.

use std::path::{Path, PathBuf};

use crate::env::{Activation, secrets};
use crate::lifecycle::Step;
use crate::lifecycle::step::{Output, nothing};
use crate::model::manifest::Origin;
use crate::model::{EnvName, Manifest};
use crate::{Error, Result};

/// The per-unit directory inside a home.
pub const DIR: &str = ".nodal";

/// The dotenv file, relative to a home.
pub const ENV: &str = ".nodal/env";

/// The direnv file, relative to a home.
pub const ENVRC: &str = ".envrc";

/// The manifest, relative to a home.
pub const MANIFEST: &str = ".nodal/manifest.toml";

/// The unit's memory, relative to a home: what `nodal show` writes again each time it
/// is asked, and what an agent reads to learn what the unit is for and what its
/// siblings changed. It sits at the top of the home rather than inside `.nodal/`
/// because it is written for a person and for an agent to open, and both of them look
/// there first.
pub const WORKUNIT: &str = "WORKUNIT.md";

/// The whole of `.envrc`: what the home is, then what the person entering it has.
pub const ENVRC_CONTENTS: &str = "dotenv .nodal/env\neval \"$(nodal env --export)\"\n";

/// The mode `.nodal/env` is created with in a home outside the state root.
pub const ENV_MODE: u32 = secrets::OWNER_ONLY;

/// The paths a home's activation writes: the [`Kind::Activation`] rows of [`WRITTEN`].
pub const PATHS: &[&str] = &[ENV, ENVRC, MANIFEST];

/// The marker `.git/info/exclude` carries, so a reader can see which lines are Nodal's.
pub const EXCLUDE_MARKER: &str = "# nodal";

/// What one file Nodal writes into a home is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The three files that deliver the environment: [`ENV`], [`ENVRC`], [`MANIFEST`].
    Activation,
    /// The one line that says whose home this is: `.nodal/id`.
    Marker,
    /// The compiled memory, [`WORKUNIT`].
    Memory,
    /// A vendor file carrying one line that names the memory: `CLAUDE.md`, `AGENTS.md`.
    Pointer,
    /// The Claude Code settings a session in this home reads.
    ClaudeSettings,
}

/// What [`remove`] does about one of Nodal's files when it leaves a home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// The whole file.
    Whole,
    /// Nothing. Another step owns it: the marker goes with
    /// [`crate::lifecycle::marker::remove`], which runs first.
    Nothing,
    /// The one line [`crate::context::pointer`] wrote.
    PointerLine,
    /// The hooks Nodal wrote ([`crate::adapters::settings`]).
    NodalHooks,
}

/// When Nodal tells Git to leave one of its own files alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hidden {
    /// Whenever the home has one. Nodal is the only writer of these names.
    Always,
    /// Only where Nodal made the file. A file of that name which was already in the
    /// home is the person's own, and its place in `git status` stays theirs to decide.
    WhenNodalMadeIt,
}

/// One file Nodal writes into a home, and the rules that hold for it.
#[derive(Debug, Clone, Copy)]
pub struct Written {
    /// Where it sits, relative to the home. Slash-separated, as Git names a path.
    pub path: &'static str,
    /// What it is for.
    pub kind: Kind,
    /// The line `.git/info/exclude` carries for it. Several files share one line:
    /// everything under `.nodal/` is covered by `/.nodal/`.
    pub exclude: &'static str,
    /// When that line is written.
    pub hidden: Hidden,
    /// How much of the file [`remove`] takes back out of a home Nodal is leaving.
    pub removed: Taken,
    /// Whether an untracked file of this name is Nodal's rather than a person's work
    /// ([`crate::lifecycle::uniqueness`]).
    pub own: bool,
}

/// Every file Nodal writes into a home: one table, and the one rule that holds for all
/// of them.
pub const WRITTEN: &[Written] = &[
    Written {
        path: ENV,
        kind: Kind::Activation,
        exclude: "/.nodal/",
        hidden: Hidden::Always,
        removed: Taken::Whole,
        own: true,
    },
    Written {
        path: ENVRC,
        kind: Kind::Activation,
        exclude: "/.envrc",
        hidden: Hidden::Always,
        removed: Taken::Whole,
        own: true,
    },
    Written {
        path: MANIFEST,
        kind: Kind::Activation,
        exclude: "/.nodal/",
        hidden: Hidden::Always,
        removed: Taken::Whole,
        own: true,
    },
    Written {
        path: crate::lifecycle::marker::FILE,
        kind: Kind::Marker,
        exclude: "/.nodal/",
        hidden: Hidden::Always,
        removed: Taken::Nothing,
        own: true,
    },
    Written {
        path: WORKUNIT,
        kind: Kind::Memory,
        exclude: "/WORKUNIT.md",
        hidden: Hidden::Always,
        removed: Taken::Whole,
        own: true,
    },
    Written {
        path: "CLAUDE.md",
        kind: Kind::Pointer,
        exclude: "/CLAUDE.md",
        hidden: Hidden::WhenNodalMadeIt,
        removed: Taken::PointerLine,
        own: false,
    },
    Written {
        path: "AGENTS.md",
        kind: Kind::Pointer,
        exclude: "/AGENTS.md",
        hidden: Hidden::WhenNodalMadeIt,
        removed: Taken::PointerLine,
        own: false,
    },
    Written {
        path: crate::adapters::settings::FILE,
        kind: Kind::ClaudeSettings,
        exclude: "/.claude/settings.json",
        hidden: Hidden::WhenNodalMadeIt,
        removed: Taken::NodalHooks,
        own: true,
    },
];

/// The row of [`WRITTEN`] for `path`, when Nodal writes a file of that name.
#[must_use]
pub fn row(path: &str) -> Option<&'static Written> {
    WRITTEN.iter().find(|written| written.path == path)
}

/// Every row of one kind, in the order [`WRITTEN`] states them.
pub fn of_kind(kind: Kind) -> impl Iterator<Item = &'static Written> {
    WRITTEN.iter().filter(move |written| written.kind == kind)
}

/// Whether an untracked file at `path` is one Nodal wrote rather than a person's work.
#[must_use]
pub fn is_own(path: &Path) -> bool {
    WRITTEN.iter().filter(|written| written.own).any(|written| Path::new(written.path) == path)
}

/// What the project tracks, of the names in [`WRITTEN`], in the checkout at `home`.
#[must_use]
pub fn tracked_of(home: &Path) -> Tracks {
    if !home.join(".git").exists() {
        return Tracks::Known(Vec::new());
    }
    let paths: Vec<&str> = WRITTEN.iter().map(|written| written.path).collect();
    match crate::git::Git::at(home).tracked(&paths) {
        Ok(tracked) => Tracks::Known(tracked),
        Err(error) => Tracks::Unknown(format!("git could not be asked what it tracks: {error}")),
    }
}

/// The answer [`tracked_of`] gives, including the answer that there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tracks {
    /// The paths of [`WRITTEN`] this checkout tracks. Empty means it tracks none.
    Known(Vec<PathBuf>),
    /// Git could not be asked, and why.
    Unknown(String),
}

impl Tracks {
    /// Whether Nodal may write the file at `path`.
    #[must_use]
    pub fn may_write(&self, path: &str) -> bool {
        match self {
            Self::Known(tracked) => !tracked.iter().any(|held| held == Path::new(path)),
            Self::Unknown(_) => false,
        }
    }

    /// Whether the project tracks the file at `path`. An unanswered question is not a
    /// claim that it does.
    #[must_use]
    pub fn tracks(&self, path: &str) -> bool {
        match self {
            Self::Known(tracked) => tracked.iter().any(|held| held == Path::new(path)),
            Self::Unknown(_) => false,
        }
    }

    /// Why the question could not be answered, when it could not be.
    #[must_use]
    pub fn cause(&self) -> Option<&str> {
        match self {
            Self::Known(_) => None,
            Self::Unknown(cause) => Some(cause),
        }
    }

    /// One note per file Nodal left alone, in the words a person can act on.
    #[must_use]
    pub fn left_alone(&self, path: &str) -> String {
        match self.cause() {
            Some(cause) => format!("{path}: {cause}, so nodal did not write in it"),
            None => format!("the project tracks {path}, so nodal did not write in it"),
        }
    }
}

/// Write the activation files into `home`, and say which of them were left alone.
///
/// # Errors
/// [`Error::Io`] if a file or directory cannot be written, and
/// [`Error::ManifestEncode`] if the manifest cannot be rendered as TOML.
pub fn write(home: &Path, activation: &Activation, manifest: &Manifest) -> Result<Vec<String>> {
    let tracks = tracked_of(home);
    let mut notes = Vec::new();
    let directory = home.join(DIR);
    std::fs::create_dir_all(&directory).map_err(Error::io(&directory))?;
    for written in of_kind(Kind::Activation) {
        if !tracks.may_write(written.path) {
            notes.push(tracks.left_alone(written.path));
            continue;
        }
        let path = home.join(written.path);
        match written.path {
            ENV => write_env(&path, home, &dotenv(activation))?,
            ENVRC => write_text(&path, ENVRC_CONTENTS)?,
            _ => write_text(&path, &render_manifest(manifest)?)?,
        }
    }
    Ok(notes)
}

/// Take everything Nodal writes into a home back out of it, leaving the home itself.
///
/// # Errors
/// [`Error::Io`] if a file that is there cannot be removed.
pub fn remove(home: &Path) -> Result<()> {
    let tracks = tracked_of(home);
    for written in WRITTEN {
        let path = home.join(written.path);
        let mine = tracks.may_write(written.path);
        match written.removed {
            Taken::Whole if mine => delete(&path)?,
            Taken::PointerLine if mine => unpoint(&path)?,
            Taken::NodalHooks if mine => unhook(&path)?,
            _ => {}
        }
    }
    tidy(&home.join(DIR))?;
    tidy(&home.join(crate::adapters::settings::DIR))
}

/// Add the always-hidden lines of [`WRITTEN`] to `git_dir/info/exclude`, once.
///
/// # Errors
/// [`Error::Io`] if the file cannot be read or written.
pub fn hide(git_dir: &Path) -> Result<bool> {
    Ok(!exclude(git_dir, &lines(Hidden::Always))?.is_empty())
}

fn lines(hidden: Hidden) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = Vec::new();
    for written in WRITTEN.iter().filter(|written| written.hidden == hidden) {
        if !found.contains(&written.exclude) {
            found.push(written.exclude);
        }
    }
    found
}

/// Tell a repository to leave `lines` alone, and say which of them it did not already.
///
/// # Errors
/// [`Error::Io`] if the file cannot be read or written.
pub fn exclude<'a>(git_dir: &Path, lines: &[&'a str]) -> Result<Vec<&'a str>> {
    let info = git_dir.join("info");
    let path = info.join("exclude");
    if missing_excludes(&read_exclude(&path)?, lines).1.is_empty() {
        return Ok(Vec::new());
    }
    let _guard =
        crate::context::atomic::FileLock::acquire(&git_dir.join("nodal").join("exclude.lock"))?;
    let existing = read_exclude(&path)?;
    let (marked, adding) = missing_excludes(&existing, lines);
    if adding.is_empty() {
        return Ok(adding);
    }
    std::fs::create_dir_all(&info).map_err(Error::io(&info))?;
    let mut text = existing;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !marked {
        text.push_str(EXCLUDE_MARKER);
        text.push('\n');
    }
    for line in &adding {
        text.push_str(line);
        text.push('\n');
    }
    crate::context::atomic::write(&path, &text)?;
    Ok(adding)
}

fn read_exclude(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(Error::io(path)(error)),
    }
}

fn missing_excludes<'a>(existing: &str, lines: &[&'a str]) -> (bool, Vec<&'a str>) {
    let present: Vec<&str> = existing.lines().map(str::trim_end).collect();
    let has = |wanted: &str| present.contains(&wanted);
    let adding = lines.iter().copied().filter(|line| !has(line)).collect();
    (has(EXCLUDE_MARKER), adding)
}

/// Take every line [`WRITTEN`] names out of `git_dir/info/exclude` again.
///
/// # Errors
/// [`Error::Io`] if the file is there and cannot be read or written.
pub fn unhide(git_dir: &Path) -> Result<bool> {
    let path = git_dir.join("info").join("exclude");
    if !path.exists() {
        return Ok(false);
    }
    let _guard =
        crate::context::atomic::FileLock::acquire(&git_dir.join("nodal").join("exclude.lock"))?;
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::io(&path)(error)),
    };
    let kept: Vec<&str> = existing
        .lines()
        .filter(|line| line.trim_end() != EXCLUDE_MARKER)
        .filter(|line| !WRITTEN.iter().any(|written| written.exclude == line.trim_end()))
        .collect();
    if kept.len() == existing.lines().count() {
        return Ok(false);
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    crate::context::atomic::write(&path, &text)?;
    Ok(true)
}

/// The dotenv rendering: what `.nodal/env` holds and what direnv reads.
#[must_use]
pub fn dotenv(activation: &Activation) -> String {
    let mut text = String::from(HEADER);
    for var in activation.vars.iter().filter(|var| !is_a_persons_own(var)) {
        text.push_str(var.name().as_str());
        text.push('=');
        text.push('"');
        text.push_str(&escape_dotenv(var.expose()));
        text.push_str("\"\n");
    }
    text
}

/// Whether a variable's value came from the secrets file of whoever ran the command.
#[must_use]
pub fn is_a_persons_own(var: &crate::env::EnvVar) -> bool {
    var.origin() == Origin::Machine
}

/// The shell rendering: what `nodal env --export` prints for a script to `eval`.
#[must_use]
pub fn export(activation: &Activation) -> String {
    render_export(activation.vars.iter().map(|var| (var.name().as_str(), var.expose())))
}

/// The same rendering, over the pairs read back out of a home's `.nodal/env`.
#[must_use]
pub fn export_lines(pairs: &[(EnvName, String)]) -> String {
    render_export(pairs.iter().map(|(name, value)| (name.as_str(), value.as_str())))
}

fn render_export<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut text = String::new();
    for (name, value) in pairs {
        text.push_str("export ");
        text.push_str(name);
        text.push_str("='");
        text.push_str(&value.replace('\'', "'\\''"));
        text.push_str("'\n");
    }
    text
}

/// Read a home's `.nodal/env` back as name and value pairs.
///
/// # Errors
/// [`Error::Io`] if the file cannot be read.
pub fn read_dotenv(home: &Path) -> Result<Vec<(EnvName, String)>> {
    let path = home.join(ENV);
    let text = std::fs::read_to_string(&path).map_err(Error::io(&path))?;
    Ok(parse_dotenv(&text))
}

fn parse_dotenv(text: &str) -> Vec<(EnvName, String)> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .filter_map(|(name, value)| Some((EnvName::parse(name.trim()).ok()?, unescape(value))))
        .collect()
}

fn unescape(value: &str) -> String {
    let inner = value.trim().trim_start_matches('"').trim_end_matches('"');
    let mut text = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            text.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => text.push('\n'),
            Some(escaped) => text.push(escaped),
            None => text.push('\\'),
        }
    }
    text
}

/// The home `start` is in: the nearest directory at or above it with a manifest.
///
/// # Errors
/// [`Error::NotAHome`] when no directory above `start` has one.
pub fn find_home(start: &Path) -> Result<PathBuf> {
    for directory in start.ancestors() {
        if directory.join(MANIFEST).is_file() {
            return Ok(directory.to_path_buf());
        }
    }
    Err(Error::NotAHome { path: PathBuf::from(start) })
}

/// Read a home's manifest.
///
/// # Errors
/// [`Error::Io`] if the file cannot be read, and [`Error::Recipe`] if it is not a
/// manifest.
pub fn read_manifest(home: &Path) -> Result<Manifest> {
    let path = home.join(MANIFEST);
    let text = std::fs::read_to_string(&path).map_err(Error::io(&path))?;
    toml::from_str(&text).map_err(|source| Error::Recipe { path, source: Box::new(source) })
}

const HEADER: &str = "# Written by nodal. Edits are lost the next time the unit is \
                      activated.\n# It holds no secret: your own values go in \
                      ~/.config/nodal/secrets.env and are resolved when you enter.\n";

fn escape_dotenv(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' | '"' | '$' | '`' => {
                text.push('\\');
                text.push(character);
            }
            '\n' => text.push_str("\\n"),
            other => text.push(other),
        }
    }
    text
}

fn render_manifest(manifest: &Manifest) -> Result<String> {
    toml::to_string_pretty(manifest).map_err(|source| Error::ManifestEncode { source })
}

fn write_text(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).map_err(Error::io(path))
}

fn delete(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::io(path)(error)),
    }
}

fn tidy(directory: &Path) -> Result<()> {
    if std::fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_none()) {
        std::fs::remove_dir(directory).map_err(Error::io(directory))?;
    }
    Ok(())
}

fn unpoint(path: &Path) -> Result<()> {
    let Some(text) = read_if_there(path)? else { return Ok(()) };
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim_start().starts_with(crate::context::pointer::MARK))
        .collect();
    if kept.len() == text.lines().count() {
        return Ok(());
    }
    if kept.iter().all(|line| line.trim().is_empty()) {
        return delete(path);
    }
    let mut left = kept.join("\n");
    left.push('\n');
    write_text(path, &left)
}

fn unhook(path: &Path) -> Result<()> {
    use crate::adapters::settings;
    let Some(text) = read_if_there(path)? else { return Ok(()) };
    let Some(left) = settings::remove(&text, &crate::adapters::claude_code::hooks()) else {
        return Ok(());
    };
    if settings::is_empty(&left) {
        return delete(path);
    }
    write_text(path, &left)
}

fn read_if_there(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(path)(error)),
    }
}

fn write_env(path: &Path, home: &Path, text: &str) -> Result<()> {
    write_at(path, text, crate::workspace::shared::env_mode(home))
}

#[cfg(unix)]
fn write_at(path: &Path, text: &str, mode: u32) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(Error::io(path))?;
    file.write_all(text.as_bytes()).map_err(Error::io(path))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(Error::io(path))
}

#[cfg(not(unix))]
fn write_at(path: &Path, text: &str, _mode: u32) -> Result<()> {
    write_text(path, text)
}

/// Writing a home's activation files as one step of an operation.
pub struct WriteFiles {
    /// The home the files are written into.
    pub home: PathBuf,
    /// The variables and the report.
    pub activation: Activation,
    /// The manifest that goes beside them.
    pub manifest: Manifest,
}

impl Step for WriteFiles {
    fn key(&self) -> String {
        String::from("env.write-files")
    }

    fn apply(&self) -> Result<Output> {
        write(&self.home, &self.activation, &self.manifest)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        remove(&self.home)
    }
}

/// Telling a home's repository to leave Nodal's own files alone, as one step.
pub struct Hide {
    /// The home whose repository is told.
    pub home: PathBuf,
}

impl Step for Hide {
    fn key(&self) -> String {
        String::from("git.hide")
    }

    fn apply(&self) -> Result<Output> {
        hide(&exclude_dir(&self.home)?)?;
        Ok(nothing())
    }

    fn undo(&self) -> Result<()> {
        unhide(&exclude_dir(&self.home)?).map(drop)
    }
}

/// The directory whose `info/exclude` Git reads for the checkout at `home`.
///
/// # Errors
/// [`Error::NotARepository`] when the home is not a checkout, and whatever Git
/// reported.
pub fn exclude_dir(home: &Path) -> Result<PathBuf> {
    Ok(crate::git::Git::open(home)?.layout()?.common_dir)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{dotenv, escape_dotenv, export, hide, unhide};
    use crate::env::{Activation, EnvVar, secrets};
    use crate::model::{EnvName, Missing, Origin, Want};

    fn activation() -> Activation {
        let var = |name: &str, value: &str| {
            EnvVar::new(
                EnvName::parse(name).unwrap(),
                Origin::Generated,
                secrets::Value::new(value),
            )
        };
        Activation {
            vars: vec![var("PORT", "3011"), var("SESSION_SECRET", "a $b `c` \"d\" 'e'")],
            missing: vec![Missing {
                name: EnvName::parse("RESEND_API_KEY").unwrap(),
                want: Want::Secret,
            }],
        }
    }

    #[test]
    fn the_dotenv_form_quotes_what_a_reader_would_otherwise_expand() {
        let text = dotenv(&activation());
        assert!(text.contains("PORT=\"3011\"\n"), "{text}");
        assert!(text.contains(r#"SESSION_SECRET="a \$b \`c\` \"d\" 'e'""#), "{text}");
    }

    #[test]
    fn the_export_form_quotes_what_a_shell_would_otherwise_interpret() {
        let text = export(&activation());
        assert!(text.contains("export PORT='3011'\n"), "{text}");
        assert!(text.contains(r#"export SESSION_SECRET='a $b `c` "d" '\''e'\'''"#), "{text}");
    }

    #[test]
    fn a_newline_in_a_value_stays_on_one_line_of_the_dotenv_file() {
        assert_eq!(escape_dotenv("one\ntwo"), "one\\ntwo");
    }

    #[test]
    fn hiding_and_unhiding_leave_what_a_person_wrote_untouched() {
        let git_dir = tempfile::tempdir().unwrap();
        let path = git_dir.path().join("info").join("exclude");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let theirs = "# their own rules\n/scratch\n";
        std::fs::write(&path, theirs).unwrap();

        assert!(hide(git_dir.path()).unwrap(), "the lines were added");
        assert!(!hide(git_dir.path()).unwrap(), "adding them twice adds nothing");
        let hidden = std::fs::read_to_string(&path).unwrap();
        assert!(hidden.contains("/.nodal/"), "{hidden}");

        assert!(unhide(git_dir.path()).unwrap(), "the lines were removed");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        assert!(!unhide(git_dir.path()).unwrap(), "removing them twice removes nothing");
    }

    #[test]
    fn unhiding_a_repository_that_was_never_hidden_changes_nothing() {
        let git_dir = tempfile::tempdir().unwrap();
        assert!(!unhide(git_dir.path()).unwrap());
    }
}
