//! `nodal doctor`: what this machine has left behind.

mod checks;
pub mod machine;
pub mod unique;

pub use crate::doctor::checks::{
    attribution, branches, caches, containers, databases, inspect, intent, onlyhere, origin, scan,
    size, trash, units, worktrees,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::Result;
use crate::git::Git;
use crate::model::{Project, Timestamp};
use crate::output::view::doctor::{Branches, Checkout, Doctor, Finding, Note};
use crate::paths;
use crate::services::docker::Docker;
use crate::store::projects;
use crate::workspace::home;
use crate::workspace::sharing::Sharing;

/// A registry a later Nodal wrote, and what a person does about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// The registry file that was refused.
    pub path: PathBuf,
    /// The schema version the file carries.
    pub found: u32,
    /// The schema version this binary knows.
    pub supported: u32,
    /// The one command that upgrades this copy of Nodal
    /// ([`crate::setup::channel`]).
    pub upgrade: String,
}

impl Mismatch {
    /// The note the report carries: what was read, and what to do about it.
    #[must_use]
    pub fn note(&self) -> Note {
        Note {
            source: String::from("store"),
            why: format!(
                "{} is at schema {}. this nodal knows schema {}. nothing in the registry was \
                 read. upgrade this nodal with: {}",
                self.path.display(),
                self.found,
                self.supported,
                self.upgrade
            ),
        }
    }
}

/// What doctor reads the registry with.
#[derive(Debug, Clone)]
pub enum Registry<'a> {
    /// The registry, at a schema this binary knows.
    Open(&'a Connection),
    /// The registry was written by a later Nodal, so none of it was read.
    TooNew(Mismatch),
}

impl Registry<'_> {
    /// The connection, when there is one to read.
    #[must_use]
    pub const fn connection(&self) -> Option<&Connection> {
        match self {
            Self::Open(conn) => Some(conn),
            Self::TooNew(_) => None,
        }
    }

    /// The note this registry adds to the report, when it adds one.
    #[must_use]
    pub fn note(&self) -> Option<Note> {
        match self {
            Self::Open(_) => None,
            Self::TooNew(mismatch) => Some(mismatch.note()),
        }
    }
}

/// Where a finding belongs: to the project the command was run in, or to another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// This project.
    Here,
    /// Another project. Names and sizes only.
    Elsewhere,
}

/// One project the registry knows, and where its root really is.
#[derive(Debug, Clone)]
pub struct Known {
    /// The row, for its name and its identifier.
    pub project: Project,
    /// Its root, resolved by [`paths::resolve`], which is what every comparison uses.
    pub root: PathBuf,
}

/// What doctor reads, gathered once so that each source is a function of its inputs.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    /// The top of the checkout the command was run in, when it was run in one.
    pub root: Option<PathBuf>,
    /// Every project the registry holds, with its root resolved.
    pub projects: Vec<Known>,
    /// The roots of every other project the registry knows.
    pub others: Vec<PathBuf>,
    /// Every path that belongs to another project: those roots, and the part of the
    /// state directory each of them owns.
    pub owned_elsewhere: Vec<PathBuf>,
    /// Where Nodal keeps its state, which is where databases and homes sit.
    pub state_dir: PathBuf,
    /// Where Claude Code keeps its session records, when this machine has them.
    pub sessions: Option<PathBuf>,
}

impl Scope {
    /// Which section a path belongs to.
    #[must_use]
    pub fn section(&self, path: &Path) -> Section {
        let path = paths::resolve(path);
        if self.owned_elsewhere.iter().any(|owned| path.starts_with(owned)) {
            Section::Elsewhere
        } else {
            Section::Here
        }
    }

    /// Whether a path is inside the checkout the command was run in.
    #[must_use]
    pub fn owns(&self, path: &Path) -> bool {
        let path = paths::resolve(path);
        self.root.as_ref().is_some_and(|root| path.starts_with(root))
    }
}

/// The three places doctor reads, named by the caller rather than by this module.
#[derive(Debug, Clone, Copy)]
pub struct Machine<'a> {
    /// The directory the command was run in.
    pub cwd: &'a Path,
    /// Where Nodal keeps its state on this machine.
    pub state_dir: &'a Path,
    /// Where Claude Code keeps its session records, when this machine has them.
    pub sessions: Option<&'a Path>,
    /// What Nodal recorded about sharing file blocks under the state root, and `None`
    /// where nothing recorded anything.
    pub sharing: Option<&'a Sharing>,
}

impl<'a> Machine<'a> {
    /// This machine: the two paths the caller knows, the session records where the
    /// tool that writes them puts them, and the recorded answer about the state root.
    #[must_use]
    pub fn here(
        cwd: &'a Path,
        state_dir: &'a Path,
        sessions: Option<&'a Path>,
        sharing: Option<&'a Sharing>,
    ) -> Self {
        Self { cwd, state_dir, sessions, sharing }
    }
}

/// Read this machine and say what it has left behind.
///
/// # Errors
/// [`crate::Error::Store`] when the registry could not be read, and whatever a Git or
/// Docker read reported that is not a condition of the machine.
pub fn survey(
    registry: &Registry<'_>,
    docker: &dyn Docker,
    machine: &Machine<'_>,
    now: Timestamp,
) -> Result<Doctor> {
    let conn = registry.connection();
    let scope = scope_of(conn, machine)?;
    let mut here = Vec::new();
    let mut elsewhere = Vec::new();
    let mut notes = Vec::new();

    let mut seen: BTreeMap<&PathBuf, unique::Read> = BTreeMap::new();
    for root in scope.root.iter().chain(&scope.others) {
        let section = scope.section(root);
        let read = seen.entry(root).or_insert_with(|| unique::seen(root));
        let found = worktrees::find(root, scope.sessions.as_deref(), section, read)?;
        push(&mut here, &mut elsewhere, section, found);
        push(&mut here, &mut elsewhere, section, caches::find(root, now));
    }
    if let Some(conn) = conn {
        let (found, said) = registered(conn, docker, &scope)?;
        notes.extend(said);
        for (section, finding) in found {
            push(&mut here, &mut elsewhere, section, vec![finding]);
        }
    }
    notes.extend(registry.note());
    let branches = match &scope.root {
        Some(root) => {
            let read = seen.entry(root).or_insert_with(|| unique::seen(root));
            branches::find(root, read, now)?
        }
        None => Branches::default(),
    };

    largest_first(&mut here);
    largest_first(&mut elsewhere);
    Ok(Doctor {
        now,
        checkout: checkout_of(&scope),
        state_root: machine.state_dir.to_path_buf(),
        sharing: machine.sharing.cloned(),
        trash: trash::count(machine.state_dir),
        here,
        elsewhere,
        branches,
        notes,
    })
}

type Registered = (Vec<(Section, Finding)>, Vec<Note>);

fn registered(conn: &Connection, docker: &dyn Docker, scope: &Scope) -> Result<Registered> {
    let (mut found, note) = containers::find(conn, docker, scope)?;
    found.extend(databases::find(conn, scope)?);
    found.extend(units::find(conn, scope)?);
    found.extend(onlyhere::find(conn, scope)?);
    Ok((found, note.into_iter().collect()))
}

fn push(
    here: &mut Vec<Finding>,
    elsewhere: &mut Vec<Finding>,
    section: Section,
    findings: Vec<Finding>,
) {
    match section {
        Section::Here => here.extend(findings),
        Section::Elsewhere => elsewhere.extend(plain(findings)),
    }
}

fn plain(findings: Vec<Finding>) -> Vec<Finding> {
    findings
        .into_iter()
        .map(|finding| Finding { state: Vec::new(), intent: None, ..finding })
        .collect()
}

fn largest_first(findings: &mut [Finding]) {
    findings.sort_by(|left, right| {
        right
            .bytes
            .unwrap_or(0)
            .cmp(&left.bytes.unwrap_or(0))
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.what.cmp(&right.what))
    });
}

fn scope_of(conn: Option<&Connection>, machine: &Machine<'_>) -> Result<Scope> {
    let state_dir = paths::resolve(machine.state_dir);
    let root =
        Git::open(machine.cwd).and_then(|git| git.toplevel()).ok().map(|top| paths::resolve(&top));
    let listed = match conn {
        Some(conn) => projects::list(conn)?,
        None => Vec::new(),
    };
    let projects: Vec<Known> = listed
        .into_iter()
        .map(|project| Known { root: paths::resolve(&project.root), project })
        .collect();
    let mut others = Vec::new();
    let mut owned_elsewhere = Vec::new();
    for known in &projects {
        if root.as_ref() == Some(&known.root) {
            continue;
        }
        owned_elsewhere.push(state_dir.join(home::project_segment(&known.project.name)));
        owned_elsewhere.push(known.root.clone());
        others.push(known.root.clone());
    }
    Ok(Scope {
        root,
        projects,
        others,
        owned_elsewhere,
        state_dir,
        sessions: machine.sessions.map(paths::resolve),
    })
}

fn checkout_of(scope: &Scope) -> Option<Checkout> {
    let root = scope.root.as_ref()?;
    let project = scope
        .projects
        .iter()
        .find(|known| &known.root == root)
        .map(|known| known.project.name.to_string());
    Some(Checkout { root: root.clone(), project })
}

/// A note about a source that could not answer.
#[must_use]
pub fn note(source: &str, why: String) -> Note {
    Note { source: source.to_owned(), why }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Mismatch, Registry};

    fn mismatch() -> Mismatch {
        Mismatch {
            path: PathBuf::from("/home/dev/.nodal/registry.db"),
            found: 7,
            supported: 6,
            upgrade: String::from("brew upgrade nodal"),
        }
    }

    #[test]
    fn the_note_says_what_was_not_read_and_what_to_do_about_it() {
        let note = mismatch().note();
        assert_eq!(note.source, "store");
        assert!(note.why.contains("/home/dev/.nodal/registry.db"), "{}", note.why);
        assert!(note.why.contains("schema 7"), "{}", note.why);
        assert!(note.why.contains("schema 6"), "{}", note.why);
        assert!(note.why.contains("brew upgrade nodal"), "{}", note.why);
    }

    #[test]
    fn a_registry_that_is_too_new_reads_as_no_registry_at_all() {
        let refused = Registry::TooNew(mismatch());
        assert!(refused.connection().is_none());
        assert!(refused.note().is_some());
    }
}
