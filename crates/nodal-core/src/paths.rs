//! Where a path really is.

use std::path::{Path, PathBuf};

/// A path with every symbolic link on it resolved, as far as it exists.
#[must_use]
pub fn resolve(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut head = path;
    loop {
        if let Ok(real) = head.canonicalize() {
            return rest.iter().rev().fold(real, |path, part| path.join(part));
        }
        match (head.file_name(), head.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                head = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use tempfile::TempDir;

    use super::resolve;

    #[test]
    fn a_path_that_does_not_exist_yet_still_resolves_its_existing_part() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("e").join("abcd1234");
        assert!(resolve(&missing).starts_with(dir.path().canonicalize().unwrap()));
        assert!(resolve(&missing).ends_with("e/abcd1234"));
    }
}
