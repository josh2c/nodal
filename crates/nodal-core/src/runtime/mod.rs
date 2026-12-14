//! Activation and entry: how a person, a terminal and an agent get into a unit.

pub mod attribute;
pub mod lock;
pub mod ls;
mod ops;
pub mod processes;
pub mod stop;
pub mod verdict;

pub use crate::runtime::ops::{
    actor, entry, explain, handoff, init, ps, run, sessions, shell, shells, show,
};

pub use crate::runtime::shells::Shell;
