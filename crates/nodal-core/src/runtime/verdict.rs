//! The reading behind `nodal` in a repository Nodal has never seen.

use std::path::{Path, PathBuf};

use crate::Result;
use crate::doctor::{branches, intent, size};
use crate::engine::{default_workers, parallel_map};
use crate::git::integration::Integration;
use crate::git::{Git, Oid};
use crate::model::{ProjectName, Timestamp};
use crate::output::view::verdict::{Behind, RowKind, Verdict, WorktreeRow};
use crate::{Error, git};

/// Read the checkout at `root` and say what each of its other worktrees would cost to
/// lose.
///
/// # Errors
/// [`Error::Git`] when the repository's own record of its worktrees could not be read.
/// That is the one failure that ends the answer, because without the record there are
/// no rows to print.
pub fn read(
    root: &Path,
    sessions: Option<&Path>,
    project: Option<ProjectName>,
    now: Timestamp,
) -> Result<Verdict> {
    let git = Git::open(root)?;
    let resolved = git.toplevel().unwrap_or_else(|_| root.to_path_buf());
    let base = branches::base_of(&git).unwrap_or_default();
    let base_moved_at = base.as_deref().and_then(|name| git::refs::last_moved(&resolved, name));
    let seen = git.seen_on_remotes().unwrap_or_default();
    let against = (base.as_deref(), seen.as_slice());
    let others: Vec<_> =
        git.worktrees()?.into_iter().filter(|registered| registered.path != resolved).collect();
    let inspected = parallel_map(&others, default_workers(), |registered| {
        let mut local_notes = Vec::new();
        let entry = row(&resolved, registered, against, sessions, &mut local_notes);
        (entry, local_notes)
    });
    let mut rows = Vec::with_capacity(inspected.len());
    let mut notes = Vec::new();
    for (entry, local_notes) in inspected {
        rows.push(entry);
        notes.extend(local_notes);
    }
    order(&mut rows);
    Ok(Verdict { checkout: resolved, project, now, base, base_moved_at, rows, notes })
}

/// Put the worktrees a person has to deal with at the top.
pub fn order(rows: &mut [WorktreeRow]) {
    rows.sort_by(|left, right| {
        let key = |row: &WorktreeRow| {
            (
                !row.holds_unique_work(),
                row.done.is_integrated(),
                std::cmp::Reverse(row.behind.as_ref().map_or(0, |behind| behind.commits)),
            )
        };
        key(left).cmp(&key(right)).then_with(|| left.name.cmp(&right.name))
    });
}

fn row(
    root: &Path,
    registered: &git::worktree::Registered,
    against: (Option<&str>, &[Oid]),
    sessions: Option<&Path>,
    notes: &mut Vec<String>,
) -> WorktreeRow {
    let mut row = blank(display_name(root, &registered.path), registered);

    if let Some(reason) = &registered.locked {
        row.note = Some(locked_note(reason));
        return row;
    }
    let measured = size::measure(&registered.path);
    row.bytes = Some(measured.bytes);
    row.partial = !measured.complete;
    row.made_at = made_at(&registered.path);

    if let Some(reason) = &registered.prunable {
        row.note = Some(prunable_note(reason));
        return row;
    }
    match Git::open(&registered.path) {
        Ok(open) => state(&mut row, &open, against, notes),
        Err(error) => {
            row.note = Some(String::from("not a checkout"));
            notes.push(format!("{}: {error}", row.name));
        }
    }
    row.intent = sessions.and_then(|config| intent::recover(config, &registered.path));
    row
}

fn display_name(root: &Path, path: &Path) -> String {
    if let Ok(inside) = path.strip_prefix(root) {
        return inside.display().to_string();
    }
    if let Some(beside) = root.parent().and_then(|above| path.strip_prefix(above).ok()) {
        return format!("../{}", beside.display());
    }
    path.display().to_string()
}

fn blank(name: String, registered: &git::worktree::Registered) -> WorktreeRow {
    WorktreeRow {
        kind: RowKind::Worktree,
        name,
        path: registered.path.clone(),
        branch: registered.branch.clone(),
        intent: None,
        done: Integration::Unknown,
        unpushed: None,
        uncommitted: 0,
        behind: None,
        bytes: None,
        partial: false,
        made_at: None,
        note: None,
    }
}

fn locked_note(reason: &str) -> String {
    match reason.trim() {
        "" => String::from("locked"),
        stated => format!("locked ({stated})"),
    }
}

fn prunable_note(reason: &str) -> String {
    match reason.trim() {
        "" => String::from(crate::doctor::worktrees::PRUNABLE),
        stated => format!("{} ({stated})", crate::doctor::worktrees::PRUNABLE),
    }
}

fn state(
    row: &mut WorktreeRow,
    git: &Git,
    against: (Option<&str>, &[Oid]),
    notes: &mut Vec<String>,
) {
    let (base, seen) = against;
    match git.count_outside("HEAD", seen) {
        Ok(kept) => row.unpushed = Some(u32::try_from(kept).unwrap_or(u32::MAX)),
        Err(error) => notes.push(format!("{}: {error}", row.name)),
    }
    match git.status() {
        Ok(status) => {
            row.uncommitted = u32::try_from(status.uncommitted().count()).unwrap_or(u32::MAX);
        }
        Err(error) => notes.push(format!("{}: {error}", row.name)),
    }
    let Some(base) = base else {
        return;
    };
    match git.standing(base) {
        Ok(standing) => {
            row.done = standing.integration;
            row.behind = Some(Behind {
                commits: standing.divergence.behind,
                reference: base.to_owned(),
                upstream: base.contains('/'),
            });
        }
        Err(error) => notes.push(format!("{}: {error}", row.name)),
    }
}

fn made_at(path: &Path) -> Option<Timestamp> {
    let modified = std::fs::symlink_metadata(path.join(".git")).ok()?.modified().ok()?;
    let seconds = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Timestamp::from_unix_seconds(i64::try_from(seconds).ok()?).ok()
}

/// The checkout a directory is in, when Git knows one.
///
/// # Errors
/// Nothing. A directory Git does not know is `None`.
#[must_use]
pub fn checkout_at(path: &Path) -> Option<PathBuf> {
    Git::open(path).and_then(|git| git.toplevel()).ok()
}

/// The error a directory that is neither a project nor a checkout gets.
#[must_use]
pub fn nowhere(path: &Path) -> Error {
    Error::ProjectNotFound { path: path.to_path_buf() }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
mod tests {
    use std::path::PathBuf;

    use super::order;
    use crate::git::integration::{Integration, Reason};
    use crate::output::view::verdict::{Behind, RowKind, WorktreeRow};

    fn row(name: &str, done: Integration, unpushed: Option<u32>, behind: u32) -> WorktreeRow {
        WorktreeRow {
            kind: RowKind::Worktree,
            name: String::from(name),
            path: PathBuf::from(name),
            branch: None,
            intent: None,
            done,
            unpushed,
            uncommitted: 0,
            behind: Some(Behind {
                commits: behind,
                reference: String::from("main"),
                upstream: false,
            }),
            bytes: Some(0),
            partial: false,
            made_at: None,
            note: None,
        }
    }

    fn names(rows: &[WorktreeRow]) -> Vec<&str> {
        rows.iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn a_worktree_holding_work_nothing_else_has_is_first_even_when_it_is_done() {
        let mut rows = vec![
            row("far-behind", Integration::Open, Some(0), 90),
            row("holds-work", Integration::Integrated(Reason::Absorbed), Some(1), 0),
        ];
        order(&mut rows);
        assert_eq!(names(&rows), ["holds-work", "far-behind"]);
    }

    #[test]
    fn done_and_empty_worktrees_sink_to_the_bottom() {
        let done = Integration::Integrated(Reason::Ancestor);
        let mut rows = vec![
            row("finished", done, Some(0), 0),
            row("open-a-little", Integration::Open, Some(0), 1),
            row("also-finished", done, Some(0), 40),
        ];
        order(&mut rows);
        assert_eq!(names(&rows), ["open-a-little", "also-finished", "finished"]);
    }

    #[test]
    fn among_the_unfinished_the_one_the_base_has_moved_furthest_under_is_first() {
        let mut rows = vec![
            row("near", Integration::Open, Some(0), 2),
            row("far", Integration::Open, Some(0), 40),
            row("middle", Integration::Open, Some(0), 9),
        ];
        order(&mut rows);
        assert_eq!(names(&rows), ["far", "middle", "near"]);
    }

    #[test]
    fn two_readings_of_one_checkout_print_one_list() {
        let mut first = vec![
            row("beta", Integration::Open, Some(0), 3),
            row("alpha", Integration::Open, Some(0), 3),
        ];
        let mut second = vec![
            row("alpha", Integration::Open, Some(0), 3),
            row("beta", Integration::Open, Some(0), 3),
        ];
        order(&mut first);
        order(&mut second);
        assert_eq!(names(&first), names(&second));
        assert_eq!(names(&first), ["alpha", "beta"]);
    }
}
