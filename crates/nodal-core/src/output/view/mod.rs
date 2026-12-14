//! The read types: what a read command answers with.

pub mod unit;
mod views;

pub use crate::output::view::views::{
    adopt, approve, base, check, created, doctor, done, env, event, explain, init, machine, merge,
    ps, reclaim, setup, verdict,
};

pub use crate::output::view::adopt::{AdoptOutcome, AdoptedAll, AdoptedRow};
pub use crate::output::view::approve::{Approval, Approved};
pub use crate::output::view::base::{BaseBuild, BaseList, BaseRow, BaseSweep};
pub use crate::output::view::check::{Preflight, Preflights, Together};
pub use crate::output::view::created::{Arrival, Created};
pub use crate::output::view::doctor::{Checkout, Doctor, Finding, Kind, Note};
pub use crate::output::view::done::Done;
pub use crate::output::view::env::{EnvReport, VarLine};
pub use crate::output::view::event::EventLog;
pub use crate::output::view::explain::{
    Exclusion, Explained, Invalidation, Origin, PortLine, StandInLine,
};
pub use crate::output::view::init::InitReport;
pub use crate::output::view::machine::MachineReport;
pub use crate::output::view::merge::{Conflict, Merged, StageLine};
pub use crate::output::view::ps::Ps;
pub use crate::output::view::reclaim::{
    HeldBack, Idle, Leftover, Pruned, Reclaimed, Retired, Swept,
};
pub use crate::output::view::setup::{Installed, Uninstall, Upgrade};
pub use crate::output::view::unit::{
    Disk, EnvLine, Freshness, Holder, HolderState, Remote, Running, Snapshot, Taker, ToolSessions,
    UnitDetail, UnitList, UnitRow, Unknowable, Unmeasured, WorkTree,
};
pub use crate::output::view::verdict::{Behind, RowKind, Verdict, WorktreeRow};
