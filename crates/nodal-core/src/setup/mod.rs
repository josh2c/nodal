//! Install and remove the shell integration, and say how to upgrade this binary.

mod parts;

pub use crate::setup::parts::{channel, plan, rc, shims};

pub use crate::setup::channel::Channel;
