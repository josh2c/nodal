//! Declaring the tool server to an agent, in the file an agent reads it from.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::settings;
use crate::{Error, Result};

/// The file a project declares its own servers in.
pub const FILE: &str = ".mcp.json";

/// The object the servers live under.
pub const CONTAINER: &str = "mcpServers";

/// What this server is called there.
pub const NAME: &str = "nodal";

/// Where the file of the project at `root` is.
#[must_use]
pub fn path(root: &Path) -> PathBuf {
    root.join(FILE)
}

/// What the declaration runs: the name on the search path, and the one argument that
/// makes it a server.
#[must_use]
pub fn entry() -> Value {
    json!({ "command": COMMAND, "args": ["mcp"] })
}

/// The program a declaration names.
pub const COMMAND: &str = "nodal";

/// Declare the server in the project at `root`, and answer with the file that changed.
///
/// # Errors
/// [`Error::InvalidValue`] when the file is not a JSON object, and [`Error::Io`] when it
/// cannot be read or written.
pub fn install(root: &Path) -> Result<Option<PathBuf>> {
    let file = path(root);
    let before = super::claude_code::read(&file)?;
    let Some(after) = settings::add_member(&before, CONTAINER, NAME, &entry())? else {
        return Ok(None);
    };
    std::fs::write(&file, after).map_err(Error::io(&file))?;
    Ok(Some(file))
}

/// Take the declaration out of the file at `file`.
///
/// # Errors
/// [`Error::Io`] when the file cannot be read, written or removed.
pub fn uninstall(file: &Path) -> Result<bool> {
    let before = super::claude_code::read(file)?;
    let Some(after) = settings::remove_member(&before, CONTAINER, NAME, &entry()) else {
        return Ok(false);
    };
    if settings::is_empty(&after) {
        std::fs::remove_file(file).map_err(Error::io(file))?;
        return Ok(true);
    }
    std::fs::write(file, after).map_err(Error::io(file))?;
    Ok(true)
}

/// Whether the file at `file` declares this server as Nodal wrote it.
///
/// # Errors
/// [`Error::Io`] when the file is there and cannot be read.
pub fn declared(file: &Path) -> Result<bool> {
    let text = super::claude_code::read(file)?;
    Ok(settings::holds_member(&text, CONTAINER, NAME, &entry()))
}

/// Read the file, so a caller can refuse before it writes anything.
///
/// # Errors
/// [`Error::InvalidValue`] when the file is not a JSON object, and [`Error::Io`] when it
/// cannot be read.
pub fn readable(root: &Path) -> Result<()> {
    let text = super::claude_code::read(&path(root))?;
    settings::parsed(&text)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{CONTAINER, NAME, entry};
    use crate::adapters::settings;

    #[test]
    fn what_is_written_comes_out_and_leaves_the_file_as_it_was() {
        let theirs =
            "{\n  \"mcpServers\": {\n    \"theirs\": {\n      \"command\": \"x\"\n    }\n  }\n}\n";
        for before in ["", "{}\n", theirs] {
            let after = settings::add_member(before, CONTAINER, NAME, &entry()).unwrap().unwrap();
            assert!(after.contains("\"nodal\""), "{after}");
            assert!(after.contains("\"mcp\""), "{after}");
            let back = settings::remove_member(&after, CONTAINER, NAME, &entry()).unwrap();
            assert_eq!(
                back,
                if before.is_empty() { String::from("{}\n") } else { before.to_owned() }
            );
        }
    }

    #[test]
    fn declaring_twice_is_declaring_once() {
        let once = settings::add_member("", CONTAINER, NAME, &entry()).unwrap().unwrap();
        assert!(settings::add_member(&once, CONTAINER, NAME, &entry()).unwrap().is_none());
    }

    #[test]
    fn the_declaration_names_no_path_of_this_machine() {
        let written = entry().to_string();
        assert!(written.contains("\"nodal\""), "{written}");
        assert!(!written.contains('/'), "the declaration carries a path: {written}");
    }
}
