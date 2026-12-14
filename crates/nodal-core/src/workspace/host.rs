//! Consolidated submodules for `crates/nodal-core/src/workspace`.

/// Where Nodal keeps its state, and where a unit's home goes inside it.
pub mod home {
    use std::path::{Path, PathBuf};

    use crate::model::{BaseId, EnvId, ProjectName, Slug};
    use crate::{Error, Result};

    /// The environment variable that moves the state directory, as `NODAL_STORE` moves the
    /// registry inside it.
    pub const DIRECTORY_VAR: &str = "NODAL_HOME";

    const DIRECTORY_NAME: &str = ".nodal";

    const REGISTRY_NAME: &str = "registry.db";

    const ENVIRONMENTS: &str = "e";

    const BASES: &str = "b";

    const TRASH: &str = "trash";

    /// How many characters of an environment's identifier name its home.
    pub const SEGMENT_LEN: usize = 8;

    /// Where Nodal keeps its state on this machine.
    ///
    /// # Errors
    /// [`Error::NoHomeDirectory`] when neither [`DIRECTORY_VAR`] nor a home directory says
    /// where it should be.
    pub fn directory() -> Result<PathBuf> {
        if let Some(moved) = std::env::var_os(DIRECTORY_VAR).filter(|value| !value.is_empty()) {
            return Ok(PathBuf::from(moved));
        }
        let home = user_directory().ok_or(Error::NoHomeDirectory { variable: DIRECTORY_VAR })?;
        Ok(home.join(DIRECTORY_NAME))
    }

    /// The person's own directory, as the operating system publishes it.
    ///
    /// # Errors
    /// [`Error::NoHomeDirectory`] when the platform's own variable does not say where it is.
    pub fn user() -> Result<PathBuf> {
        user_directory().ok_or(Error::NoHomeDirectory { variable: DIRECTORY_VAR })
    }

    /// The variable that moves the person's own configuration directory.
    pub const CONFIG_VAR: &str = "XDG_CONFIG_HOME";

    const CONFIG_NAME: &str = ".config";

    const CONFIG_SUBDIR: &str = "nodal";

    /// Where this person keeps their own Nodal configuration: `~/.config/nodal`.
    ///
    /// # Errors
    /// [`Error::NoHomeDirectory`] when nothing says where the person's own directory is.
    pub fn config() -> Result<PathBuf> {
        if let Some(moved) = std::env::var_os(CONFIG_VAR).filter(|value| !value.is_empty()) {
            return Ok(PathBuf::from(moved).join(CONFIG_SUBDIR));
        }
        Ok(user()?.join(CONFIG_NAME).join(CONFIG_SUBDIR))
    }

    /// The registry's default path: `registry.db` in the state directory.
    ///
    /// # Errors
    /// As [`directory`].
    pub fn registry() -> Result<PathBuf> {
        Ok(directory()?.join(REGISTRY_NAME))
    }

    /// The directory a project's bases live in, under the state directory.
    ///
    /// # Errors
    /// As [`directory`].
    pub fn bases(project: &ProjectName) -> Result<PathBuf> {
        Ok(bases_in_directory(&directory()?, project))
    }

    /// The same directory, under a state directory the caller names.
    #[must_use]
    pub fn bases_in_directory(root: &Path, project: &ProjectName) -> PathBuf {
        root.join(project_segment(project)).join(BASES)
    }

    /// Where one base lives. Named by the same eight characters a home is, and for the
    /// same reason: every base of a project has a path of one length, so a cache that
    /// recorded the path it was installed at can be repaired in place.
    #[must_use]
    pub fn for_base(root: &Path, project: &ProjectName, base: BaseId) -> PathBuf {
        bases_in_directory(root, project).join(base_segment(base))
    }

    /// The segment that names one base.
    #[must_use]
    pub fn base_segment(base: BaseId) -> String {
        tail(&base.to_string())
    }

    /// The directory a project's reclaimed homes are moved to, under the state directory.
    ///
    /// # Errors
    /// As [`directory`].
    pub fn trash(project: &ProjectName) -> Result<PathBuf> {
        Ok(trash_in_directory(&directory()?, project))
    }

    /// The same directory, under a state directory the caller names.
    #[must_use]
    pub fn trash_in_directory(root: &Path, project: &ProjectName) -> PathBuf {
        root.join(project_segment(project)).join(TRASH)
    }

    /// Where one reclaimed home is put: `<root>/<project>/trash/<id>`, named by the same
    /// eight characters the live home was.
    #[must_use]
    pub fn trashed(root: &Path, project: &ProjectName, environment: EnvId) -> PathBuf {
        trash_in_directory(root, project).join(segment(environment))
    }

    /// The same path, under a state directory the caller names. This is what a plan keeps,
    /// so that a run rebuilt in another process places the home where the first one did.
    #[must_use]
    pub fn in_directory(root: &Path, project: &ProjectName, environment: EnvId) -> PathBuf {
        root.join(project_segment(project)).join(ENVIRONMENTS).join(segment(environment))
    }

    /// The directory segment a project's homes sit under.
    #[must_use]
    pub fn project_segment(project: &ProjectName) -> String {
        slugify(project.as_str()).map_or_else(|| String::from("project"), |slug| slug.to_string())
    }

    /// The segment that names one materialisation.
    #[must_use]
    pub fn segment(environment: EnvId) -> String {
        tail(&environment.to_string())
    }

    fn tail(text: &str) -> String {
        text[text.len().saturating_sub(SEGMENT_LEN)..].to_owned()
    }

    fn slugify(text: &str) -> Option<Slug> {
        let mut slug = String::with_capacity(text.len());
        for character in text.chars() {
            if character.is_ascii_alphanumeric() {
                slug.extend(character.to_lowercase());
            } else if !slug.ends_with('-') {
                slug.push('-');
            }
        }
        Slug::parse(slug.trim_matches('-')).ok()
    }

    #[cfg(unix)]
    fn user_directory() -> Option<PathBuf> {
        std::env::var_os("HOME").filter(|value| !value.is_empty()).map(PathBuf::from)
    }

    #[cfg(not(unix))]
    fn user_directory() -> Option<PathBuf> {
        std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()).map(PathBuf::from)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use super::{ENVIRONMENTS, SEGMENT_LEN, in_directory, project_segment, segment, slugify};
        use crate::model::{BaseId, EnvId, ProjectName};

        fn environment(last: char) -> EnvId {
            format!("01J8Z6H000000000000000000{last}").parse().unwrap()
        }

        fn project(name: &str) -> ProjectName {
            ProjectName::parse(name).unwrap()
        }

        #[test]
        fn every_home_of_a_project_has_a_path_of_the_same_length() {
            let root = Path::new("/home/u/.nodal");
            let one = in_directory(root, &project("storefront"), environment('1'));
            let two = in_directory(root, &project("storefront"), environment('Z'));
            assert_ne!(one, two);
            assert_eq!(one.as_os_str().len(), two.as_os_str().len());
            assert!(one.ends_with(Path::new(ENVIRONMENTS).join(segment(environment('1')))));
        }

        #[test]
        fn a_home_is_named_by_the_random_end_of_the_identifier() {
            let text = environment('7').to_string();
            assert_eq!(segment(environment('7')), text[text.len() - SEGMENT_LEN..]);
        }

        #[test]
        fn a_base_is_never_inside_the_directory_homes_are_reclaimed_from() {
            let root = Path::new("/home/u/.nodal");
            let name = project("storefront");
            let base: BaseId = "01J8Z6H000000000000000000B".parse().unwrap();
            let path = super::for_base(root, &name, base);
            assert!(path.starts_with(super::bases_in_directory(root, &name)));
            assert!(
                !path.starts_with(in_directory(root, &name, environment('1')).parent().unwrap())
            );
            assert_eq!(
                path.as_os_str().len(),
                in_directory(root, &name, environment('1')).as_os_str().len(),
                "a base path and a home path are the same length"
            );
        }

        #[test]
        fn a_reclaimed_home_keeps_its_name_and_leaves_the_live_homes() {
            let root = Path::new("/home/u/.nodal");
            let name = project("storefront");
            let live = in_directory(root, &name, environment('1'));
            let gone = super::trashed(root, &name, environment('1'));
            assert_ne!(live, gone);
            assert_eq!(live.file_name(), gone.file_name());
            assert!(gone.starts_with(super::trash_in_directory(root, &name)));
            assert!(!gone.starts_with(live.parent().unwrap()));
        }

        #[test]
        fn a_project_name_becomes_one_directory_segment() {
            assert_eq!(project_segment(&project("Storefront Web")), "storefront-web");
            assert_eq!(project_segment(&project("api/v2")), "api-v2");
            assert_eq!(project_segment(&project("...")), "project");
        }

        #[test]
        fn a_slug_never_leads_or_trails_with_a_dash() {
            assert_eq!(slugify(" leading and trailing ").unwrap().as_str(), "leading-and-trailing");
            assert!(slugify("///").is_none());
        }
    }
}

/// Permissions and timestamps, carried from an entry to its copy.
pub mod meta {
    use std::fs::Metadata;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use crate::error::{Error, Result};

    /// Give `destination` the permissions `metadata` records. Links have no permissions of
    /// their own on the platforms Nodal runs on, so a link is left alone.
    ///
    /// # Errors
    /// [`Error::Io`] when the mode could not be set.
    pub fn permissions(destination: &Path, metadata: &Metadata) -> Result<()> {
        std::fs::set_permissions(destination, metadata.permissions())
            .map_err(Error::io(destination))
    }

    /// Open `destination` for writing, keeping every other permission `metadata` records.
    ///
    /// # Errors
    /// [`Error::Io`] when the mode could not be set.
    pub fn writable(destination: &Path, metadata: &Metadata) -> Result<()> {
        use std::os::unix::fs::PermissionsExt as _;

        const OWNER_WRITE: u32 = 0o200;

        let opened = std::fs::Permissions::from_mode(metadata.mode() | OWNER_WRITE);
        std::fs::set_permissions(destination, opened).map_err(Error::io(destination))
    }

    /// Give `destination` the access and modification times `metadata` records, without
    /// following a link.
    ///
    /// # Errors
    /// [`Error::Io`] when the times could not be set.
    pub fn times(destination: &Path, metadata: &Metadata) -> Result<()> {
        let times = [
            stamp(metadata.atime(), metadata.atime_nsec()),
            stamp(metadata.mtime(), metadata.mtime_nsec()),
        ];
        let path =
            std::ffi::CString::new(destination.as_os_str().as_bytes()).map_err(|_| Error::Io {
                path: destination.to_path_buf(),
                source: std::io::Error::from(std::io::ErrorKind::InvalidInput),
            })?;
        // SAFETY: the path is a NUL-terminated C string that outlives the call, and the
        // array holds the two values `utimensat` reads.
        let answer = unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                path.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if answer == 0 {
            return Ok(());
        }
        Err(Error::Io { path: destination.to_path_buf(), source: std::io::Error::last_os_error() })
    }

    #[allow(clippy::useless_conversion, reason = "the width of both fields is per target")]
    fn stamp(seconds: i64, nanoseconds: i64) -> libc::timespec {
        // SAFETY: `timespec` is a plain C structure of integers, for which every byte
        // pattern is a value; both fields are set before it is read.
        let mut time: libc::timespec = unsafe { std::mem::zeroed() };
        time.tv_sec = libc::time_t::try_from(seconds).unwrap_or_default();
        time.tv_nsec = nanoseconds.try_into().unwrap_or_default();
        time
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        use super::{permissions, times};

        #[test]
        fn a_copy_keeps_the_mode_and_the_modification_time() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("source");
            let destination = directory.path().join("destination");
            std::fs::write(&source, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(&destination, "#!/bin/sh\n").unwrap();
            let metadata = std::fs::symlink_metadata(&source).unwrap();
            permissions(&destination, &metadata).unwrap();
            times(&destination, &metadata).unwrap();
            let copied = std::fs::symlink_metadata(&destination).unwrap();
            assert_eq!(copied.permissions().mode() & 0o777, 0o755);
            assert_eq!(
                (copied.mtime(), copied.mtime_nsec()),
                (metadata.mtime(), metadata.mtime_nsec())
            );
        }
    }
}

/// Removing a tree that was made to be read.
pub mod remove {
    use std::path::Path;

    use crate::error::{Error, Result};

    /// Remove a directory and everything under it, including content that denies writes.
    ///
    /// # Errors
    /// [`Error::Io`] naming the path that could not be removed, when it could not be
    /// removed after its directories were opened.
    pub fn tree(path: &Path) -> Result<()> {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => unlock(path),
        }
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io(path)(error)),
        }
    }

    #[cfg(unix)]
    fn unlock(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        const OWNER: u32 = 0o700;

        let Ok(metadata) = std::fs::symlink_metadata(path) else { return };
        if !metadata.is_dir() {
            return;
        }
        let mode = metadata.permissions().mode();
        if mode & OWNER != OWNER {
            let opened = std::fs::Permissions::from_mode(mode | OWNER);
            drop(std::fs::set_permissions(path, opened));
        }
        let Ok(entries) = std::fs::read_dir(path) else { return };
        for entry in entries.flatten() {
            unlock(&entry.path());
        }
    }

    #[cfg(not(unix))]
    fn unlock(_path: &Path) {}

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::os::unix::fs::PermissionsExt as _;

        use super::tree;

        fn mode(path: &std::path::Path, bits: u32) {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
        }

        #[test]
        fn a_tree_that_denies_every_write_is_still_removed() {
            let directory = tempfile::tempdir().unwrap();
            let home = directory.path().join("home");
            let store = home.join("vendor/store");
            std::fs::create_dir_all(&store).unwrap();
            std::fs::write(store.join("library"), "bytes").unwrap();
            mode(&store.join("library"), 0o444);
            mode(&store, 0o555);
            mode(&home.join("vendor"), 0o555);

            assert!(std::fs::remove_dir_all(&home).is_err(), "the plain removal is refused");
            tree(&home).unwrap();
            assert!(!home.exists());
        }

        #[test]
        fn a_directory_that_cannot_even_be_entered_is_removed() {
            let directory = tempfile::tempdir().unwrap();
            let home = directory.path().join("home");
            let shut = home.join("shut");
            std::fs::create_dir_all(&shut).unwrap();
            std::fs::write(shut.join("file"), "bytes").unwrap();
            mode(&shut, 0o000);

            tree(&home).unwrap();
            assert!(!home.exists());
        }

        #[test]
        fn a_link_out_of_the_tree_is_removed_and_what_it_points_at_is_not() {
            let directory = tempfile::tempdir().unwrap();
            let outside = directory.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("kept"), "bytes").unwrap();
            mode(&outside, 0o555);

            let home = directory.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
            mode(&home, 0o555);

            tree(&home).unwrap();
            assert!(!home.exists());
            assert!(outside.join("kept").exists(), "the tree the link pointed at is untouched");

            mode(&outside, 0o755);
        }

        #[test]
        fn a_tree_that_is_not_there_is_already_gone() {
            let directory = tempfile::tempdir().unwrap();
            tree(&directory.path().join("never-made")).unwrap();
        }
    }
}

/// Shared mode: one registry for every person on a host, and the modes that allow it.
pub mod shared {
    use std::path::{Path, PathBuf};

    use crate::{Error, Result};

    /// The mode a shared state root is set to: the owner and the group may write, and the
    /// setgid bit hands the group to everything created under it.
    pub const ROOT_MODE: u32 = 0o2775;

    /// The mode the registry and its two sidecar files are set to on a shared host.
    pub const REGISTRY_MODE: u32 = 0o660;

    /// The umask Nodal runs under on a shared host: nothing masked from the group.
    pub const UMASK: u32 = 0o002;

    /// The suffixes SQLite gives the two files it writes beside the database in WAL mode.
    pub const SIDECARS: [&str; 2] = ["-wal", "-shm"];

    /// The mode `.nodal/env` is given in a home the state root does not hold.
    pub const ENV_OWNER_ONLY: u32 = 0o600;

    /// The mode `.nodal/env` is given in a home under a shared state root.
    pub const ENV_SHARED: u32 = 0o660;

    /// Whether this host keeps one registry for several accounts.
    #[cfg(unix)]
    #[must_use]
    pub fn is_shared(root: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt as _;

        std::fs::metadata(root)
            .is_ok_and(|meta| meta.is_dir() && meta.permissions().mode() & SETGID != 0)
    }

    /// A host with no Unix modes keeps one registry per account.
    #[cfg(not(unix))]
    #[must_use]
    pub fn is_shared(_root: &Path) -> bool {
        false
    }

    #[cfg(unix)]
    const SETGID: u32 = 0o2000;

    /// Bring this process and the registry files into line with the root's own mode.
    pub fn adopt(registry: &Path) {
        let Some(root) = registry.parent() else { return };
        if !is_shared(root) {
            return;
        }
        set_umask();
        relax(registry);
        for suffix in SIDECARS {
            relax(&sidecar(registry, suffix));
        }
    }

    /// The path of one of SQLite's sidecar files beside `registry`.
    #[must_use]
    pub fn sidecar(registry: &Path, suffix: &str) -> PathBuf {
        let mut name = registry.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name)
    }

    /// The mode `.nodal/env` is created with for a home at `home`.
    #[must_use]
    pub fn env_mode(home: &Path) -> u32 {
        let Ok(root) = crate::workspace::home::directory() else { return ENV_OWNER_ONLY };
        if home.starts_with(&root) && is_shared(&root) { ENV_SHARED } else { ENV_OWNER_ONLY }
    }

    #[cfg(unix)]
    fn relax(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        if !path.exists() {
            return;
        }
        drop(std::fs::set_permissions(path, std::fs::Permissions::from_mode(REGISTRY_MODE)));
    }

    #[cfg(not(unix))]
    fn relax(_path: &Path) {}

    #[cfg(unix)]
    const UMASK_MODE: libc::mode_t = 0o002;

    #[cfg(unix)]
    fn set_umask() {
        // SAFETY: `umask` takes a mode and returns the old one. It touches no memory.
        unsafe {
            libc::umask(UMASK_MODE);
        }
    }

    #[cfg(not(unix))]
    fn set_umask() {}

    /// A group on this host: the name a person typed and the number the kernel uses.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Group {
        /// What the person typed, for the line that reports what was done.
        pub name: String,
        /// The number the filesystem records.
        pub gid: u32,
    }

    /// The group called `name`, or the group whose number `name` is.
    ///
    /// # Errors
    /// [`Error::UnknownGroup`] when this host has no such group.
    #[cfg(unix)]
    pub fn group(name: &str) -> Result<Group> {
        if let Ok(gid) = name.parse::<u32>() {
            return Ok(Group { name: name.to_owned(), gid });
        }
        let Ok(text) = std::ffi::CString::new(name) else {
            return Err(Error::UnknownGroup { group: name.to_owned() });
        };
        // SAFETY: `getgrnam` reads the C string and returns a pointer into its own static
        // storage. The one field read out of it is copied before anything else is called.
        let gid = unsafe {
            let found = libc::getgrnam(text.as_ptr());
            if found.is_null() { None } else { Some((*found).gr_gid) }
        };
        gid.map(|gid| Group { name: name.to_owned(), gid })
            .ok_or_else(|| Error::UnknownGroup { group: name.to_owned() })
    }

    /// A host with no Unix groups has none to find.
    ///
    /// # Errors
    /// [`Error::UnknownGroup`], always.
    #[cfg(not(unix))]
    pub fn group(name: &str) -> Result<Group> {
        Err(Error::UnknownGroup { group: name.to_owned() })
    }

    /// What [`share`] did, so that the command can print it rather than guess.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Made {
        /// The state root.
        pub root: PathBuf,
        /// The group it now belongs to.
        pub group: Group,
        /// Whether this run created the directory.
        pub created: bool,
        /// The registry files whose mode this run set.
        pub relaxed: Vec<PathBuf>,
    }

    impl Made {
        /// One line per thing that was done, in the words a person can check with `ls`.
        #[must_use]
        pub fn lines(&self) -> Vec<String> {
            let mut said = vec![format!(
                "{verb} {root} as group {group}, mode {mode:o}",
                verb = if self.created { "created" } else { "set" },
                root = self.root.display(),
                group = self.group.name,
                mode = ROOT_MODE & 0o7777,
            )];
            for path in &self.relaxed {
                said.push(format!("set {path} to mode {REGISTRY_MODE:o}", path = path.display()));
            }
            said
        }
    }

    /// Make `root` a state root a group shares, and say what that took.
    ///
    /// # Errors
    /// [`Error::Io`] when the directory could not be created or its mode could not be set,
    /// and [`Error::GroupChange`] when the group could not be given to it.
    #[cfg(unix)]
    pub fn share(root: &Path, group: &Group) -> Result<Made> {
        use std::os::unix::fs::PermissionsExt as _;

        let created = !root.exists();
        std::fs::create_dir_all(root).map_err(Error::io(root))?;
        chown_group(root, group)?;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(ROOT_MODE))
            .map_err(Error::io(root))?;
        set_umask();
        let registry = root.join(crate::store::FILE_NAME);
        let mut relaxed = Vec::new();
        for path in std::iter::once(registry.clone())
            .chain(SIDECARS.into_iter().map(|suffix| sidecar(&registry, suffix)))
        {
            if !path.exists() {
                continue;
            }
            chown_group(&path, group)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(REGISTRY_MODE))
                .map_err(Error::io(&path))?;
            relaxed.push(path);
        }
        Ok(Made { root: root.to_path_buf(), group: group.clone(), created, relaxed })
    }

    /// A host with no Unix modes cannot be shared, and says so rather than half-doing it.
    ///
    /// # Errors
    /// [`Error::UnknownGroup`], always.
    #[cfg(not(unix))]
    pub fn share(_root: &Path, group: &Group) -> Result<Made> {
        Err(Error::UnknownGroup { group: group.name.clone() })
    }

    #[cfg(unix)]
    fn chown_group(path: &Path, group: &Group) -> Result<()> {
        use std::os::unix::ffi::OsStrExt as _;

        let Ok(text) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return Err(Error::GroupChange {
                path: path.to_path_buf(),
                group: group.name.clone(),
                why: String::from("the path cannot be given to a system call"),
            });
        };
        // SAFETY: `chown` reads the C string. `-1` as a uid is the documented way to say
        // that the owner is not being changed.
        let code = unsafe { libc::chown(text.as_ptr(), u32::MAX, group.gid) };
        if code == 0 {
            return Ok(());
        }
        Err(Error::GroupChange {
            path: path.to_path_buf(),
            group: group.name.clone(),
            why: std::io::Error::last_os_error().to_string(),
        })
    }

    #[cfg(test)]
    mod tests {
        #[test]
        #[cfg(unix)]
        fn the_umask_constant_and_the_mode_it_is_called_with_agree() {
            assert_eq!(u64::from(super::UMASK_MODE), u64::from(super::UMASK));
        }
    }
}
