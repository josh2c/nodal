//! `nodal done`: send the unit's work to the remote and put it up for review.

use std::path::PathBuf;

use rusqlite::Connection;

use crate::git::{Git, host, push, refs};
use crate::model::{
    EnvState, Environment, Epistemic, Event, EventId, EventKind, RefName, Timestamp, Unit,
    UnitStatus,
};
use crate::output::view::Done;
use crate::runtime::{actor, entry};
use crate::store::{Store, environments, events, units};
use crate::{Error, Result};

const SNAPSHOT_MESSAGE: &str = "nodal: work in progress at done";

const DEFAULT_REMOTE: &str = "origin";

/// What a person asked `nodal done` for.
#[derive(Debug, Clone)]
pub struct Request {
    /// The unit's handle, or nothing to mean the unit the working directory is in.
    pub target: Option<String>,
    /// The remote to push to, or nothing to let the repository decide.
    pub remote: Option<String>,
    /// Whether the work-in-progress snapshot goes too. `false` keeps it here.
    pub wip: bool,
    /// Where the command was run, which decides the unit when no target was given.
    pub cwd: PathBuf,
}

/// Push the unit's branch, and put it up for review.
///
/// # Errors
/// [`Error::UnitNotFound`] when no unit has that handle, [`Error::UnitNotMaterialized`]
/// or [`Error::AlreadyReclaimed`] when there is no home to push from,
/// [`Error::GitNoRemote`] and [`Error::GitRemoteAmbiguous`] when the repository does not
/// decide where a push goes, [`Error::Git`] when the push itself was refused, and
/// [`Error::Store`] when the registry could not be written.
pub fn done(store: &mut Store, request: &Request) -> Result<Done> {
    let unit = entry::unit_named(store.conn(), request.target.as_deref(), &request.cwd)?;
    let environment = home_of(store.conn(), &unit)?;
    let git = Git::open(&environment.home)?;
    let remote = chosen(&git, request.remote.as_deref())?;
    let sent = send(&git, &unit, &remote, request.wip)?;
    let now = Timestamp::now();
    record(store, &unit, &environment, &sent, now)?;
    Ok(report(&unit, &remote, &sent, git.remote_url(&remote)?.as_deref(), now))
}

struct Sent {
    /// The refs that went, in the order they were given to `git push`.
    names: Vec<String>,
    /// The work-in-progress ref, when the home had a commit to build one on. Local
    /// unless `sent` says otherwise.
    snapshot: Option<String>,
    /// Whether that ref was one of the refs the push carried.
    carried: bool,
}

fn send(git: &Git, unit: &Unit, remote: &str, wip: bool) -> Result<Sent> {
    let branch = format!("refs/heads/{}", unit.branch);
    let snapshot = git.snapshot(&refs::wip(&unit.id.to_string()), SNAPSHOT_MESSAGE)?;
    let snapshot = snapshot.map(|taken| taken.reference);
    let carried = snapshot.as_deref().filter(|_| wip);
    git.push(remote, &refspecs(&branch, carried))?;
    let mut names = vec![branch];
    names.extend(carried.map(str::to_owned));
    Ok(Sent { names, snapshot, carried: wip })
}

fn refspecs(branch: &str, snapshot: Option<&str>) -> Vec<String> {
    let mut specs = vec![push::same_name(branch)];
    specs.extend(snapshot.map(push::forced));
    specs
}

pub(super) fn chosen(git: &Git, asked: Option<&str>) -> Result<String> {
    if let Some(name) = asked {
        return Ok(name.to_owned());
    }
    let mut remotes = git.remotes()?;
    if remotes.iter().any(|name| name == DEFAULT_REMOTE) {
        return Ok(String::from(DEFAULT_REMOTE));
    }
    match remotes.len() {
        0 => Err(Error::GitNoRemote { repo: git.root().to_path_buf() }),
        1 => Ok(remotes.remove(0)),
        _ => Err(Error::GitRemoteAmbiguous { repo: git.root().to_path_buf(), remotes }),
    }
}

fn home_of(conn: &Connection, unit: &Unit) -> Result<Environment> {
    let environment = environments::latest_for_unit(conn, unit.id)?
        .ok_or_else(|| Error::UnitNotMaterialized { slug: unit.slug.to_string() })?;
    if environment.state == EnvState::Absent {
        return Err(Error::AlreadyReclaimed { slug: unit.slug.clone() });
    }
    Ok(environment)
}

fn record(
    store: &mut Store,
    unit: &Unit,
    environment: &Environment,
    sent: &Sent,
    now: Timestamp,
) -> Result<()> {
    let tx = store.transaction()?;
    units::update_status(&tx, unit.id, UnitStatus::Review, now)?;
    let mut refs = std::collections::BTreeMap::new();
    if let (Ok(name), Some(reference)) = (RefName::parse("wip"), &sent.snapshot) {
        refs.insert(name, reference.clone());
    }
    events::append(
        &tx,
        &Event {
            id: EventId::from_ulid(ulid::Ulid::new()),
            unit: unit.id,
            environment: Some(environment.id),
            ts: now,
            actor: actor::current()?,
            kind: EventKind::Sync,
            epistemic: Epistemic::Observed,
            body: format!("pushed {} for review", sent.names.join(" and ")),
            refs,
            raw_ref: None,
        },
    )?;
    tx.commit().map_err(crate::store::row::store_error(store.conn()))?;
    Ok(())
}

fn report(unit: &Unit, remote: &str, sent: &Sent, url: Option<&str>, now: Timestamp) -> Done {
    let web = url.and_then(host::web);
    let compare = url.and_then(|url| host::compare(url, unit.branch.as_str()));
    let mut notes = Vec::new();
    match (&sent.snapshot, sent.carried) {
        (None, _) => notes.push(String::from("the home has no commit yet, so no snapshot was taken")),
        (Some(reference), false) => notes.push(format!(
            "the work-in-progress snapshot stayed here at {reference}; `--wip` sends it, uncommitted files and all"
        )),
        (Some(_), true) => {}
    }
    Done {
        now,
        slug: unit.slug.clone(),
        branch: unit.branch.clone(),
        remote: remote.to_owned(),
        host: web.map(|web| web.host),
        pushed: sent.names.clone(),
        snapshot: sent.snapshot.clone().filter(|_| sent.carried),
        compare,
        status: UnitStatus::Review,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::refspecs;

    #[test]
    fn only_the_ref_nodal_owns_is_ever_forced() {
        let specs = refspecs("refs/heads/topic", Some("refs/nodal/01J/wip"));
        let forced: Vec<&String> = specs.iter().filter(|spec| spec.starts_with('+')).collect();
        assert_eq!(forced.len(), 1, "{specs:?}");
        assert!(forced[0].contains("refs/nodal/"), "{forced:?}");
    }

    #[test]
    fn a_home_with_no_snapshot_pushes_the_branch_and_nothing_else() {
        assert_eq!(refspecs("refs/heads/topic", None), ["refs/heads/topic:refs/heads/topic"]);
    }

    #[test]
    fn without_wip_the_branch_is_the_whole_of_what_goes() {
        assert_eq!(refspecs("refs/heads/topic", None), ["refs/heads/topic:refs/heads/topic"]);
        assert_eq!(refspecs("refs/heads/topic", Some("refs/nodal/01J/wip")).len(), 2);
    }
}
