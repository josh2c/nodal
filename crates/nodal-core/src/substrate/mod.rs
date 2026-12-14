//! Substrate: the warm bases a unit home is a copy-on-write clone of.

pub mod bases;
pub mod build;
mod support;

pub use crate::substrate::support::{build_output, lru, pin, progress, provenance, tools, warmth};

pub use crate::substrate::bases::{Outcome, Request, ensure, evict, gc, list, pins, resolve};
pub use crate::substrate::build::{BaseBuild, Origin, Params};
pub use crate::substrate::lru::DEFAULT_KEEP;
pub use crate::substrate::pin::Install;
pub use crate::substrate::progress::{Collector, Reporter, Silent, Stderr, sink};
