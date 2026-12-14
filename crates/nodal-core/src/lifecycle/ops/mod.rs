//! One file per lifecycle operation: what its plan is, and how it is rebuilt.

pub mod adopt;
pub mod done;
pub mod gc;
pub mod merge;
pub mod new;
pub mod reclaim;

use crate::lifecycle::Rebuild;

/// Every operation this build can rebuild an interrupted run of.
#[must_use]
pub fn rebuilders() -> Vec<&'static dyn Rebuild> {
    vec![
        &new::New,
        &adopt::Adopt,
        &merge::Merge,
        &reclaim::Reclaim,
        &crate::substrate::build::BaseBuild,
    ]
}
