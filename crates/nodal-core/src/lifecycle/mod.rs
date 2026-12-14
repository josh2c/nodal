//! Operations: run a plan, and clean up after one that never finished.

pub mod assess;
pub mod hooks;
pub mod kernel;
pub mod ops;
mod support;
pub mod uniqueness;
pub mod witness;

pub use crate::lifecycle::support::{
    complete, guard, identity, idle, journal, marker, owner, states, step, template,
};

use crate::lifecycle::journal::{Operation, State, StepRecord, StepState};
use crate::lifecycle::owner::{Liveness, Owner};
use crate::model::{OperationId, Timestamp};
use crate::store::Store;
use crate::{Error, Result};

pub use crate::lifecycle::step::{Commit, Output, Outputs, Plan, Recovery, Step, nothing};

/// What a finished run of a plan left behind, for the caller that started it.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    /// Which run this was, as the journal names it.
    pub id: OperationId,
    /// The ref the home was committed to before the first step, when a record was
    /// taken ([`record`]). The report of an operation that moves or removes a home
    /// names it, so a person is told where the home as it was can be read back.
    pub record: Option<String>,
    /// What every step of it produced.
    pub outputs: Outputs,
    /// What the registry write itself produced, which is [`nothing`] for the
    /// operations whose report needs nothing of it.
    pub committed: Output,
}

/// How an interrupted operation's plan is found again.
pub trait Rebuild {
    /// Journal operation kind handled by this rebuilder.
    fn kind(&self) -> &'static str;

    /// Reconstruct the [`Plan`] for `record`.
    ///
    /// # Errors
    /// Returns an error if the stored parameters cannot be rebuilt.
    fn rebuild(&self, record: &Operation) -> Result<Plan>;
}

/// What [`resolve`] did about one unfinished operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Its process is still running it. Nothing was done.
    InProgress,
    /// It belongs to another machine, which is the only one that can undo its work.
    Elsewhere,
    /// Its steps were undone and nothing it did is left.
    RolledBack {
        /// The keys undone, in the order they were undone.
        undone: Vec<String>,
    },
    /// Its remaining steps were applied and its registry write committed.
    Resumed {
        /// The keys applied to finish it, in order.
        applied: Vec<String>,
    },
    /// No [`Rebuild`] in the table claims its kind, so its plan cannot be rebuilt.
    /// Left as it is, and reported every time until a build that knows it comes along.
    Unknown,
    /// Its plan could not be rebuilt from what the journal kept. Left as it is: one
    /// operation this build cannot read must not stop the others being cleaned up.
    Unresolved {
        /// Why the plan could not be rebuilt, rendered.
        why: String,
    },
    /// An undo failed. Something it did is still out there; the message says what.
    Failed {
        /// The step whose undo failed.
        key: String,
        /// Why it failed, rendered, because the operation carries on past it.
        why: String,
    },
}

impl Action {
    /// A word for the report.
    #[must_use]
    pub const fn verb(&self) -> &'static str {
        match self {
            Self::InProgress => "in progress",
            Self::Elsewhere => "on another host",
            Self::RolledBack { .. } => "rolled back",
            Self::Resumed { .. } => "resumed",
            Self::Unknown => "unrecognised",
            Self::Unresolved { .. } => "could not be rebuilt",
            Self::Failed { .. } => "could not be undone",
        }
    }
}

/// One unfinished operation and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// Which run.
    pub id: OperationId,
    /// Which operation it was.
    pub kind: String,
    /// What it acted on.
    pub subject: String,
    /// What was done about it.
    pub action: Action,
}

impl core::fmt::Display for Resolution {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({}) was interrupted and {}", self.kind, self.subject, self.action.verb())?;
        match &self.action {
            Action::RolledBack { undone } if !undone.is_empty() => {
                write!(f, ": {}", undone.join(", "))
            }
            Action::Resumed { applied } if !applied.is_empty() => {
                write!(f, ": {}", applied.join(", "))
            }
            Action::Failed { key, why } => write!(f, ": {key}: {why}"),
            Action::Unresolved { why } => write!(f, ": {why}"),
            _ => Ok(()),
        }
    }
}

/// Run a plan: apply every step, then write the registry rows in one transaction.
///
/// # Errors
/// [`Error::OperationStep`] when a step failed, [`Error::OperationUndo`] when the undo
/// that followed it also failed, and [`Error::Store`] when the journal or the final
/// write could not be made.
pub fn run(store: &mut Store, plan: &Plan) -> Result<Done> {
    let id = OperationId::from_ulid(ulid::Ulid::new());
    let owner = Owner::current();
    journal::start(store.conn(), id, plan, &owner, Timestamp::now())?;
    let recorded = match record(plan, id) {
        Ok(recorded) => recorded,
        Err(why) => {
            close(store.conn(), id, plan.kind, State::Failed)?;
            return Err(why);
        }
    };
    let mut outputs = Outputs::new();
    for (position, step) in plan.steps.iter().enumerate() {
        let position = position_of(position)?;
        mark(store, id, (position, &step.key()), StepState::Applying, None)?;
        match step.apply() {
            Ok(output) => {
                mark(store, id, (position, &step.key()), StepState::Applied, Some(&output))?;
                outputs.record(step.key(), output);
            }
            Err(source) => {
                let failure = Error::OperationStep {
                    operation: id,
                    kind: plan.kind,
                    key: step.key(),
                    source: Box::new(source),
                };
                if plan.recovery == Recovery::Resume {
                    keep(store, id, (position, &step.key()), &failure)?;
                    return Err(failure);
                }
                undo_applied(store, id, plan)?;
                return Err(failure);
            }
        }
    }
    match commit(store, id, plan, &outputs) {
        Ok(committed) => Ok(Done { id, record: recorded, outputs, committed }),
        Err(source) => {
            undo_applied(store, id, plan)?;
            Err(source)
        }
    }
}

fn record(plan: &Plan, id: OperationId) -> Result<Option<String>> {
    let Some(records) = &plan.records else { return Ok(None) };
    if !records.home.is_dir() {
        return Ok(None);
    }
    let Ok(git) = crate::git::Git::open(&records.home) else { return Ok(None) };
    let reference = crate::git::refs::pre(&records.unit.to_string(), &id.to_string());
    let message = format!("nodal: the home before {}", plan.kind);
    Ok(git.snapshot(&reference, &message)?.map(|_| reference))
}

fn keep(store: &mut Store, id: OperationId, step: (u32, &str), why: &Error) -> Result<()> {
    let reported = serde_json::json!({ "failed": why.to_string() });
    mark(store, id, step, StepState::Applying, Some(&reported))?;
    close(store.conn(), id, KEPT_KIND, State::Failed)
}

const KEPT_KIND: &str = "operation";

/// Carry on with a run that a failed step left behind.
///
/// # Errors
/// [`Error::OperationVanished`] when the run is no longer there to be reopened, and
/// whatever the steps and the commit report.
pub fn retry(store: &mut Store, id: OperationId, plan: &Plan) -> Result<Done> {
    reopen(store.conn(), id, plan.kind)?;
    let done = applied_keys(store, id)?;
    let mut outputs = journal::outputs(store.conn(), id)?;
    for (position, step) in plan.steps.iter().enumerate() {
        let position = position_of(position)?;
        if done.contains(&(position, step.key())) {
            continue;
        }
        mark(store, id, (position, &step.key()), StepState::Applying, None)?;
        match step.apply() {
            Ok(output) => {
                mark(store, id, (position, &step.key()), StepState::Applied, Some(&output))?;
                outputs.record(step.key(), output);
            }
            Err(source) => {
                let failure = Error::OperationStep {
                    operation: id,
                    kind: plan.kind,
                    key: step.key(),
                    source: Box::new(source),
                };
                keep(store, id, (position, &step.key()), &failure)?;
                return Err(failure);
            }
        }
    }
    let committed = commit(store, id, plan, &outputs)?;
    Ok(Done { id, record: None, outputs, committed })
}

fn reopen(conn: &rusqlite::Connection, id: OperationId, kind: &'static str) -> Result<()> {
    let owner = Owner::current();
    let changed = crate::store::row::write(
        conn,
        "UPDATE operation SET state = 'running', ended_at = NULL, host = ?, pid = ? \
         WHERE id = ? AND state = 'failed'",
        rusqlite::params![owner.host.as_str(), owner.pid, id.to_string()],
    )?;
    if changed == 1 {
        return Ok(());
    }
    Err(Error::OperationVanished { operation: id, kind })
}

fn commit(store: &mut Store, id: OperationId, plan: &Plan, outputs: &Outputs) -> Result<Output> {
    let path = store.path().to_path_buf();
    let tx = store.transaction()?;
    let committed = (plan.commit)(&tx, outputs)?;
    close(&tx, id, plan.kind, State::Committed)?;
    tx.commit().map_err(|source| Error::Store { path, source: Box::new(source) })?;
    Ok(committed)
}

/// Report every unfinished operation and resolve the ones that are ours to resolve.
///
/// # Errors
/// [`Error::Store`] when the journal could not be read or written. A single operation
/// that could not be undone is a [`Action::Failed`] in the returned list rather than an
/// error, so one stuck operation does not stop the others being cleaned up.
pub fn resolve(store: &mut Store, rebuilders: &[&dyn Rebuild]) -> Result<Vec<Resolution>> {
    let here = Owner::current();
    let unfinished = journal::unfinished(store.conn())?;
    let mut resolutions = Vec::with_capacity(unfinished.len());
    for record in unfinished {
        let action = match record.owner().state(&here) {
            Liveness::Running => Action::InProgress,
            Liveness::Elsewhere => Action::Elsewhere,
            Liveness::Gone => take_over(store, &record, rebuilders)?,
        };
        resolutions.push(Resolution {
            id: record.id,
            kind: record.kind,
            subject: record.subject,
            action,
        });
    }
    Ok(resolutions)
}

fn take_over(store: &mut Store, record: &Operation, rebuilders: &[&dyn Rebuild]) -> Result<Action> {
    let Some(rebuilder) = rebuilders.iter().find(|entry| entry.kind() == record.kind) else {
        return Ok(Action::Unknown);
    };
    let plan = match rebuilder.rebuild(record) {
        Ok(plan) => plan,
        Err(why) => return Ok(Action::Unresolved { why: why.to_string() }),
    };
    match record.recovery {
        Recovery::RollBack => roll_back(store, record.id, &plan),
        Recovery::Resume => resume(store, record.id, &plan),
    }
}

fn roll_back(store: &mut Store, id: OperationId, plan: &Plan) -> Result<Action> {
    match undo_steps(store, id, plan)? {
        Undone::All(undone) => {
            close(store.conn(), id, plan.kind, State::RolledBack)?;
            Ok(Action::RolledBack { undone })
        }
        Undone::Stopped { key, why } => {
            close(store.conn(), id, plan.kind, State::Failed)?;
            Ok(Action::Failed { key, why })
        }
    }
}

fn resume(store: &mut Store, id: OperationId, plan: &Plan) -> Result<Action> {
    let done = applied_keys(store, id)?;
    let mut outputs = journal::outputs(store.conn(), id)?;
    let mut applied = Vec::new();
    for (position, step) in plan.steps.iter().enumerate() {
        let position = position_of(position)?;
        if done.contains(&(position, step.key())) {
            continue;
        }
        mark(store, id, (position, &step.key()), StepState::Applying, None)?;
        let output = match step.apply() {
            Ok(output) => output,
            Err(source) => {
                return Err(Error::OperationStep {
                    operation: id,
                    kind: plan.kind,
                    key: step.key(),
                    source: Box::new(source),
                });
            }
        };
        mark(store, id, (position, &step.key()), StepState::Applied, Some(&output))?;
        outputs.record(step.key(), output);
        applied.push(step.key());
    }
    commit(store, id, plan, &outputs)?;
    Ok(Action::Resumed { applied })
}

fn applied_keys(store: &Store, id: OperationId) -> Result<Vec<(u32, String)>> {
    Ok(journal::steps(store.conn(), id)?
        .into_iter()
        .filter(|step| step.state == StepState::Applied)
        .map(|step| (step.position, step.key))
        .collect())
}

enum Undone {
    /// Every step that may have acted was undone; here are their keys.
    All(Vec<String>),
    /// One undo failed, and the ones before it in the reverse order were done.
    Stopped {
        /// The step that would not come back.
        key: String,
        /// Why, rendered.
        why: String,
    },
}

fn undo_steps(store: &mut Store, id: OperationId, plan: &Plan) -> Result<Undone> {
    let acted = acted_positions(store, id)?;
    let mut undone = Vec::new();
    for (position, step) in plan.steps.iter().enumerate().rev() {
        let position = position_of(position)?;
        if !acted.iter().any(|record| record.position == position) {
            continue;
        }
        if let Err(source) = step.undo() {
            return Ok(Undone::Stopped { key: step.key(), why: source.to_string() });
        }
        mark(store, id, (position, &step.key()), StepState::Undone, None)?;
        undone.push(step.key());
    }
    Ok(Undone::All(undone))
}

fn acted_positions(store: &Store, id: OperationId) -> Result<Vec<StepRecord>> {
    Ok(journal::steps(store.conn(), id)?
        .into_iter()
        .filter(|step| step.state.may_have_acted())
        .collect())
}

fn undo_applied(store: &mut Store, id: OperationId, plan: &Plan) -> Result<()> {
    match undo_steps(store, id, plan)? {
        Undone::All(_) => {
            close(store.conn(), id, plan.kind, State::RolledBack)?;
            Ok(())
        }
        Undone::Stopped { key, why } => {
            close(store.conn(), id, plan.kind, State::Failed)?;
            Err(Error::OperationUndo { operation: id, kind: plan.kind, key, why })
        }
    }
}

fn close(
    conn: &rusqlite::Connection,
    id: OperationId,
    kind: &'static str,
    state: State,
) -> Result<()> {
    if journal::finish(conn, id, state, Timestamp::now())? {
        return Ok(());
    }
    Err(Error::OperationVanished { operation: id, kind })
}

fn mark(
    store: &Store,
    id: OperationId,
    step: (u32, &str),
    state: StepState,
    output: Option<&Output>,
) -> Result<()> {
    let (position, key) = step;
    let record = StepRecord {
        position,
        key: key.to_owned(),
        state,
        output: output.filter(|output| !output.is_null()).cloned(),
        updated_at: Timestamp::now(),
    };
    journal::mark_step(store.conn(), id, &record)
}

fn position_of(index: usize) -> Result<u32> {
    u32::try_from(index).map_err(|_| Error::StoreEncode { kind: "step position" })
}
