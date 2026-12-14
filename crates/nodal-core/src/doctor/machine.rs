//! `nodal doctor --machine`: every repository under the roots, grouped by remote.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::Result;
use crate::doctor::origin::normalize;
use crate::doctor::scan::{self, Avoid};
use crate::doctor::unique::{CloneReading, Subject};
use crate::doctor::{Registry, inspect, unique};
use crate::engine::{default_workers, parallel_map};
use crate::model::Timestamp;
use crate::output::view::doctor::Note;
use crate::output::view::machine::{CloneRow, Group, IgnoredDir, MachineReport, Skip, Walked};
use crate::store::environments;

/// How many directory levels the walk descends when the caller does not say.
pub const DEFAULT_DEPTH: usize = scan::DEFAULT_DEPTH;

/// What the machine survey reads.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// Directories to walk. Each is resolved before it is entered.
    pub roots: &'a [PathBuf],
    /// Directory levels under each root.
    pub depth: usize,
    /// Nodal's state directory, which the walk does not enter.
    pub state_dir: &'a Path,
}

/// Read every repository under the roots and group them by remote.
///
/// # Errors
/// [`crate::Error::Store`] when the registry could not be read.
pub fn survey(
    registry: &Registry<'_>,
    request: &Request<'_>,
    now: Timestamp,
) -> Result<MachineReport> {
    let started = Instant::now();
    let (avoid, mut skipped) = avoid_of(registry, request)?;
    skipped.extend(registry.note().into_iter().map(note_as_skip));
    let roots: Vec<PathBuf> = request.roots.iter().map(|root| scan::resolve(root)).collect();
    let found = scan::walk(&roots, request.depth, &avoid);
    skipped.extend(found.skipped);
    let mut entries = found.entries;
    let links = inspect::Links::default();
    let inspected = parallel_map(&found.repositories, default_workers(), |repository| {
        inspect::one(&repository.path, &links)
    });
    let mut rows = Vec::with_capacity(inspected.len());
    for (repository, outcome) in found.repositories.into_iter().zip(inspected) {
        match outcome {
            Ok(item) => {
                entries += item.entries;
                rows.push((item.row, item.reading));
            }
            Err(error) => skipped.push(Skip::new(&repository.path, unread(&repository, &error))),
        }
    }
    let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(MachineReport {
        now,
        roots,
        depth: request.depth,
        walked: Walked { entries, millis },
        skipped,
        groups: groups(rows),
    })
}

fn avoid_of(registry: &Registry<'_>, request: &Request<'_>) -> Result<(Vec<Avoid>, Vec<Skip>)> {
    let mut avoid = vec![Avoid {
        path: scan::resolve(request.state_dir),
        why: String::from("nodal's state directory"),
    }];
    if let Some(conn) = registry.connection() {
        for environment in environments::list_all(conn)? {
            avoid.push(Avoid {
                path: scan::resolve(&environment.home),
                why: String::from("a unit's home"),
            });
        }
    }
    Ok((avoid, Vec::new()))
}

fn unread(repository: &scan::Repository, error: &crate::Error) -> String {
    let said = match error {
        crate::Error::NotARepository { .. } => String::from("Git finds no repository there"),
        other => other.to_string(),
    };
    format!("taken for a clone because {}, and {said}", repository.sign.describe())
}

fn note_as_skip(note: Note) -> Skip {
    Skip::new(note.source, note.why)
}

fn groups(rows: Vec<(CloneRow, CloneReading)>) -> Vec<Group> {
    let mut grouped: BTreeMap<String, Vec<(CloneRow, CloneReading)>> = BTreeMap::new();
    for row in rows {
        grouped.entry(key_of(&row.0)).or_default().push(row);
    }
    let mut groups: Vec<Group> =
        grouped.into_iter().map(|(name, rows)| group(name, rows)).collect();
    groups.sort_by(|left, right| {
        right.bytes.cmp(&left.bytes).then_with(|| left.name.cmp(&right.name))
    });
    groups
}

fn key_of(row: &CloneRow) -> String {
    row.origin.as_deref().map_or_else(|| row.path.display().to_string(), normalize)
}

fn group(name: String, mut entries: Vec<(CloneRow, CloneReading)>) -> Group {
    entries.sort_by(|left, right| {
        right.0.bytes.cmp(&left.0.bytes).then_with(|| left.0.path.cmp(&right.0.path))
    });
    let subjects: Vec<Subject> = entries
        .iter()
        .map(|(row, reading)| Subject { path: row.path.clone(), reading: reading.clone() })
        .collect();
    for ((row, _), proof) in entries.iter_mut().zip(unique::prove(&subjects)) {
        row.unpushed = proof.off_remote;
        row.only_copy = proof.only_copy;
        row.unchecked = proof.unchecked;
        row.witnesses = proof.witnesses;
    }
    let repositories: Vec<CloneRow> = entries.into_iter().map(|(row, _)| row).collect();
    totals(name, repositories)
}

fn totals(name: String, repositories: Vec<CloneRow>) -> Group {
    let unpushed: usize = repositories.iter().filter_map(|row| row.unpushed).sum();
    let dirty = repositories.iter().filter(|row| row.dirty > 0).count();
    let unchecked = repositories.iter().filter(|row| row.unchecked.is_some()).count();
    let unwitnessed =
        repositories.iter().filter(|row| row.unpushed.is_none() && row.unchecked.is_none()).count();
    let unique_commits: usize = repositories.iter().filter_map(|row| row.only_copy).sum();
    let unique_clones =
        repositories.iter().filter(|row| row.only_copy.is_some_and(|only| only > 0)).count();
    Group {
        name,
        clones: repositories.len(),
        unpushed,
        unwitnessed,
        dirty,
        bytes: distinct_bytes(&repositories),
        ignored: fold_ignored(&repositories),
        committed: repositories.iter().filter_map(|row| row.committed).max(),
        nothing_unique: unchecked == 0 && unique_commits == 0 && dirty == 0,
        unique_clones,
        unique_commits,
        unchecked,
        repositories,
    }
}

fn distinct_bytes(repositories: &[CloneRow]) -> u64 {
    let total: u64 = repositories.iter().map(|row| row.bytes).sum();
    let repeated: u64 = repositories.iter().map(|row| row.repeated).sum();
    total.saturating_sub(repeated)
}

fn fold_ignored(rows: &[CloneRow]) -> Vec<IgnoredDir> {
    let mut sums: BTreeMap<String, u64> = BTreeMap::new();
    for row in rows {
        for dir in &row.ignored {
            let entry = sums.entry(dir.path.clone()).or_default();
            *entry = entry.saturating_add(dir.bytes).saturating_sub(dir.repeated);
        }
    }
    let mut dirs: Vec<IgnoredDir> =
        sums.into_iter().map(|(path, bytes)| IgnoredDir::new(path, bytes)).collect();
    dirs.sort_by(|left, right| {
        right.bytes.cmp(&left.bytes).then_with(|| left.path.cmp(&right.path))
    });
    dirs.truncate(3);
    dirs
}
