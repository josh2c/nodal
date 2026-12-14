//! The context compiler: a unit's memory, written from the project rather than told.

mod support;
pub mod survey;

pub use crate::context::support::{atomic, ledger, pointer, refresh, render};

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::Result;
use crate::adapters::claude_code;
use crate::engine::{default_workers, parallel_map};
use crate::git::Git;
use crate::model::Project;
use crate::output::notice::{self, Notice};
use crate::recipe;
use crate::runtime::entry;

/// The memory itself, relative to a unit's home.
pub const FILE: &str = "WORKUNIT.md";

/// What one compile wrote, and what it could not read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Every memory written, by path.
    pub written: Vec<PathBuf>,
    /// What a signal could not answer. A note is not a failure: the memory is still
    /// written, and it states which fact is missing and why.
    pub notes: Vec<Notice>,
}

/// Write the memory of every unit of `project` that has a home on this machine.
///
/// # Errors
/// [`crate::Error::Store`] when the registry could not be read. A home that could not be
/// written is a note, not a failure: the command that called this did its own work, and
/// losing the memory of one unit is not a reason to report that the work failed.
pub fn refresh(conn: &Connection, project: &Project) -> Result<Report> {
    let surveyed = survey::project(conn, project)?;
    let mut report = compile(project, &surveyed);
    report.notes.extend(surveyed.iter().flat_map(|subject| {
        subject.notes.iter().map(|cause| Notice::about(subject.unit.slug.to_string(), cause))
    }));
    Ok(report)
}

/// The same, from a survey the caller has already taken, writing each home in parallel.
#[must_use]
pub fn compile(project: &Project, surveyed: &[survey::Snapshot]) -> Report {
    let command = test_command(&project.root);
    let results = parallel_map(surveyed, default_workers(), |subject| {
        let home = subject.home.as_ref().map(|environment| &environment.home)?;
        if !home.is_dir() {
            return None;
        }
        let ledger = ledger::of(subject, surveyed);
        let text = render::memory(subject, &ledger, command.as_deref());
        let slug = subject.unit.slug.to_string();
        match write_home(home, &project.root, &text) {
            Ok(causes) => Some((
                Some(home.join(FILE)),
                causes.into_iter().map(|cause| Notice::about(slug.clone(), cause)).collect(),
            )),
            Err(error) => Some((None, vec![Notice::about(slug, error.to_string())])),
        }
    });
    let mut report = Report::default();
    for (written, notes) in results.into_iter().flatten() {
        if let Some(path) = written {
            report.written.push(path);
        }
        report.notes.extend(notes);
    }
    report
}

/// The same, for the project a path is in. A path in no project writes nothing.
///
/// # Errors
/// As [`refresh`].
pub fn refresh_at(conn: &Connection, path: &Path) -> Result<Report> {
    match entry::project_at(conn, path)? {
        Some(project) => refresh(conn, &project),
        None => Ok(Report::default()),
    }
}

fn write_home(home: &Path, root: &Path, text: &str) -> Result<Vec<String>> {
    let git = Git::at(home);
    let tracks = crate::env::files::tracked_of(home);
    let path = home.join(FILE);
    let memory_changed = !std::fs::read_to_string(&path).is_ok_and(|held| held == text);
    let settings_missing = tracks.may_write(crate::adapters::settings::FILE)
        && !std::fs::read_to_string(home.join(crate::adapters::settings::FILE))
            .is_ok_and(|s| !s.is_empty());
    let needs_lock = memory_changed || pointer::needs_write(home, &tracks) || settings_missing;
    let _guard = if needs_lock {
        crate::git::layout::dir(home)
            .map(|git_dir| {
                atomic::FileLock::acquire(&git_dir.join("nodal").join("context-write.lock"))
            })
            .transpose()?
    } else {
        None
    };
    if needs_lock && !std::fs::read_to_string(&path).is_ok_and(|held| held == text) {
        atomic::write_in_home(home, &path, text)?;
    }
    let pointed = pointer::write(home, &git, &tracks)?;
    let mut notes = pointed.notes;
    notes.extend(claude_code::carry_settings(root, home, &git, &tracks)?);
    Ok(notes)
}

fn test_command(root: &Path) -> Option<String> {
    let path = root.join(recipe::FILE_NAME);
    let text = std::fs::read_to_string(&path).ok()?;
    let parsed = recipe::parse::parse(&text, &path).ok()?;
    parsed.commands.test.map(|command| command.to_string())
}

/// Report what a compile could not read, on standard error.
pub fn report_notes(report: &Report) {
    for line in notice::collapse(&report.notes, "units") {
        eprintln!("nodal: context: {line}");
    }
}
