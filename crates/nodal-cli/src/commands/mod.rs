//! One file per command: read the arguments, call `nodal-core`, print the result.

mod lifecycle;
mod project;
mod setup;
mod unit;

pub use self::lifecycle::{approve, done, gc, merge, reclaim};
pub use self::project::{base, claude_code, doctor, init, mcp};
pub use self::setup::{shell_init, uninstall, upgrade};
pub use self::unit::{adopt, cd, context, env, explain, handoff, ls, new, ps, run, shell, show};

/// Write a rendered answer to standard output.
///
/// # Errors
/// [`nodal_core::Error::Io`] when standard output refused them.
pub fn emit(text: &str) -> nodal_core::Result<()> {
    use std::io::Write as _;

    std::io::stdout().write_all(text.as_bytes()).map_err(nodal_core::Error::io("<stdout>"))
}
