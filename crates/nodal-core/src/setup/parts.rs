//! Consolidated submodules for `crates/nodal-core/src/setup`.

/// How this copy of Nodal was installed, and the one command that upgrades it.
pub mod channel {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    /// The channel a copy of Nodal came from.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Channel {
        /// `cargo install`, which puts the binary in Cargo's own bin directory.
        Cargo,
        /// Homebrew, which puts it in a cellar and links it onto the path.
        Homebrew,
        /// The system package manager, which puts it in a system bin directory.
        System,
        /// A binary a person put where they wanted it. The release archive, a copy into
        /// `~/bin`, a build from source.
        Binary,
    }

    const CARGO: [&str; 2] = [".cargo", "bin"];

    const CELLAR: &str = "Cellar";

    const BREW_PREFIXES: [&str; 3] =
        ["/opt/homebrew/bin", "/usr/local/Homebrew", "/home/linuxbrew/.linuxbrew"];

    const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

    struct Manager {
        /// The `ID` or `ID_LIKE` field of `/etc/os-release` that names this family.
        id: &'static str,
        /// What a person types.
        command: &'static str,
    }

    const MANAGERS: &[Manager] = &[
        Manager { id: "arch", command: "sudo pacman -Syu nodal" },
        Manager {
            id: "debian",
            command: "sudo apt update && sudo apt install --only-upgrade nodal",
        },
        Manager {
            id: "ubuntu",
            command: "sudo apt update && sudo apt install --only-upgrade nodal",
        },
        Manager { id: "fedora", command: "sudo dnf upgrade nodal" },
        Manager { id: "rhel", command: "sudo dnf upgrade nodal" },
        Manager { id: "alpine", command: "sudo apk upgrade nodal" },
    ];

    const UNKNOWN_MANAGER: &str = "upgrade the nodal package with this system's package manager";

    /// Where a release archive is published. Printed, never fetched.
    pub const RELEASES: &str = "https://github.com/josh2c/nodal/releases";

    /// What Nodal knows about how it was installed.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Install {
        /// The channel that put the binary where it is.
        pub channel: Channel,
        /// The binary that is running.
        pub path: PathBuf,
        /// The one command that upgrades this copy.
        pub command: String,
    }

    /// Read this machine: where the running binary is, and which package family it is on.
    #[must_use]
    pub fn read() -> Install {
        let path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("nodal"));
        let os_release = std::fs::read_to_string("/etc/os-release").ok();
        describe(
            &path,
            std::env::var_os("CARGO_HOME").map(PathBuf::from).as_deref(),
            os_release.as_deref(),
        )
    }

    /// The whole answer for a binary at `path`, with `cargo_home` and the contents of
    /// `/etc/os-release` as they were read.
    #[must_use]
    pub fn describe(path: &Path, cargo_home: Option<&Path>, os_release: Option<&str>) -> Install {
        let channel = of(path, cargo_home);
        Install { channel, path: path.to_path_buf(), command: command(channel, os_release) }
    }

    /// Which channel a binary at `path` came from.
    #[must_use]
    pub fn of(path: &Path, cargo_home: Option<&Path>) -> Channel {
        if in_cargo(path, cargo_home) {
            return Channel::Cargo;
        }
        if in_homebrew(path) {
            return Channel::Homebrew;
        }
        if path.parent().is_some_and(|parent| SYSTEM.iter().any(|owned| parent == Path::new(owned)))
        {
            return Channel::System;
        }
        Channel::Binary
    }

    /// The command that upgrades a copy from `channel`.
    #[must_use]
    pub fn command(channel: Channel, os_release: Option<&str>) -> String {
        match channel {
            Channel::Cargo => String::from("cargo install nodal --force"),
            Channel::Homebrew => String::from("brew upgrade nodal"),
            Channel::System => manager(os_release).to_owned(),
            Channel::Binary => format!("download the release for this platform from {RELEASES}"),
        }
    }

    fn in_cargo(path: &Path, cargo_home: Option<&Path>) -> bool {
        if cargo_home.is_some_and(|home| path.starts_with(home.join("bin"))) {
            return true;
        }
        path.parent().is_some_and(|parent| {
            let segments: Vec<_> = parent.iter().collect();
            segments.windows(CARGO.len()).any(|pair| pair == CARGO.map(std::ffi::OsStr::new))
        })
    }

    fn in_homebrew(path: &Path) -> bool {
        path.iter().any(|segment| segment == CELLAR)
            || BREW_PREFIXES.iter().any(|prefix| path.starts_with(prefix))
    }

    fn manager(os_release: Option<&str>) -> &'static str {
        let Some(text) = os_release else { return UNKNOWN_MANAGER };
        for field in ["ID", "ID_LIKE"] {
            for name in values(text, field) {
                if let Some(found) = MANAGERS.iter().find(|manager| manager.id == name) {
                    return found.command;
                }
            }
        }
        UNKNOWN_MANAGER
    }

    fn values<'a>(text: &'a str, field: &str) -> Vec<&'a str> {
        text.lines()
            .filter_map(|line| line.strip_prefix(field)?.strip_prefix('='))
            .flat_map(|value| value.trim_matches(['"', '\'']).split_whitespace())
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use std::path::Path;

        use super::{Channel, RELEASES, command, describe, of};

        #[test]
        fn a_binary_in_cargos_bin_directory_is_a_cargo_install() {
            let path = Path::new("/home/dev/.cargo/bin/nodal");
            assert_eq!(of(path, None), Channel::Cargo);
            assert_eq!(command(Channel::Cargo, None), "cargo install nodal --force");
        }

        #[test]
        fn a_cargo_home_somewhere_else_is_still_a_cargo_install() {
            let path = Path::new("/opt/rust/bin/nodal");
            assert_eq!(of(path, Some(Path::new("/opt/rust"))), Channel::Cargo);
        }

        #[test]
        fn a_binary_in_a_cellar_is_a_homebrew_install_and_not_a_system_one() {
            for path in ["/usr/local/Cellar/nodal/0.1.0/bin/nodal", "/opt/homebrew/bin/nodal"] {
                assert_eq!(of(Path::new(path), None), Channel::Homebrew, "{path}");
            }
            assert_eq!(command(Channel::Homebrew, None), "brew upgrade nodal");
        }

        #[test]
        fn a_binary_in_a_system_directory_names_that_systems_package_manager() {
            assert_eq!(of(Path::new("/usr/bin/nodal"), None), Channel::System);
            assert_eq!(command(Channel::System, Some("ID=arch\n")), "sudo pacman -Syu nodal");
            assert!(command(Channel::System, Some("ID=ubuntu\n")).contains("apt"));
            assert!(command(Channel::System, Some("ID=\"fedora\"\n")).contains("dnf"));
        }

        #[test]
        fn a_derivative_that_declares_its_parent_gets_the_parents_command() {
            let text = "ID=cachyos\nID_LIKE=arch\n";
            assert_eq!(command(Channel::System, Some(text)), "sudo pacman -Syu nodal");
        }

        #[test]
        fn a_system_nodal_does_not_know_is_told_to_use_its_own_package_manager() {
            let told = command(Channel::System, Some("ID=plan9\n"));
            assert!(told.contains("package manager"), "{told}");
            assert!(!told.contains("sudo"), "and it guesses no command: {told}");
        }

        #[test]
        fn a_binary_a_person_placed_is_pointed_at_the_release_page() {
            let install = describe(Path::new("/home/dev/bin/nodal"), None, None);
            assert_eq!(install.channel, Channel::Binary);
            assert!(install.command.contains(RELEASES), "{}", install.command);
        }

        #[test]
        fn every_channel_answers_with_one_command_and_never_with_nothing() {
            for channel in [Channel::Cargo, Channel::Homebrew, Channel::System, Channel::Binary] {
                assert!(!command(channel, None).is_empty(), "{channel:?} has no command");
            }
        }
    }
}

/// `nodal uninstall`: what it would take away, and taking it away.
pub mod plan {
    use std::path::{Path, PathBuf};

    use crate::adapters::{claude_code, mcp, settings};
    use crate::lifecycle::assess;
    use crate::lifecycle::uniqueness::{Finding, Uniqueness};
    use crate::lifecycle::witness::Checkout;
    use crate::model::Timestamp;
    use crate::output::view::setup::{Installed, Item, Kind, Uninstall};
    use crate::runtime::shells::Shell;
    use crate::setup::{rc, shims};
    use crate::store::{Store, environments, projects, units};
    use crate::{Error, Result, recipe};

    /// What an uninstall was asked to do.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Request {
        /// Nodal's state directory.
        pub state: PathBuf,
        /// The person's own directory, which the start-up files are under.
        pub home: PathBuf,
        /// Whether the state directory goes as well.
        pub state_too: bool,
        /// Whether a home that holds work only it has may be removed anyway.
        pub force: bool,
        /// The project the command was run in, when it was run in one.
        pub project: Option<PathBuf>,
    }

    /// The project directory `start` is in, found by the recipe at its root.
    #[must_use]
    pub fn project_at(start: &Path) -> Option<PathBuf> {
        start
            .ancestors()
            .find(|directory| directory.join(recipe::FILE_NAME).is_file())
            .map(Path::to_path_buf)
    }

    /// Install the integration for one shell: write the script, add the block.
    ///
    /// # Errors
    /// [`Error::Io`] when the script, the start-up file or its directory cannot be written.
    pub fn install(state: &Path, home: &Path, shell: Shell, binary: &Path) -> Result<Installed> {
        let shim = shims::write(state, shell, binary)?;
        let rc = shell.rc_path(home);
        if let Some(parent) = rc.parent() {
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
        }
        let (before, created) = match std::fs::read_to_string(&rc) {
            Ok(text) => (text, false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), true),
            Err(error) => return Err(Error::io(&rc)(error)),
        };
        let added = match rc::add(&before, shell, &shim, created) {
            Some(text) => {
                std::fs::write(&rc, text).map_err(Error::io(&rc))?;
                true
            }
            None => false,
        };
        Ok(Installed { shell: shell.name().to_owned(), shim, rc, added })
    }

    /// Read the machine and say what an uninstall would take away.
    ///
    /// # Errors
    /// [`Error::Io`] when a start-up file exists and cannot be read.
    pub fn survey(request: &Request) -> Result<Uninstall> {
        let mut items = Vec::new();
        let mut notes = Vec::new();
        for shell in shims::shells() {
            let file = shell.rc_path(&request.home);
            if let Some(only) = block_in(&file)? {
                let detail = if only {
                    format!("the whole file; it holds the {} block and nothing else", shell.name())
                } else {
                    format!("the {} block, and nothing else in the file", shell.name())
                };
                items.push(Item { kind: Kind::RcBlock, path: file, detail });
            }
        }
        for file in shims::installed(&request.state) {
            let detail = file
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            items.push(Item { kind: Kind::Shim, path: file, detail });
        }
        claude_items(request, &mut items, &mut notes);
        let findings = if request.state_too {
            state_item(request, &mut items, &mut notes)
        } else {
            Vec::new()
        };
        Ok(Uninstall {
            now: Timestamp::now(),
            items,
            findings,
            forced: request.force,
            applied: false,
            notes,
        })
    }

    /// Take away exactly what the plan lists.
    ///
    /// # Errors
    /// [`Error::Io`] when a file cannot be written or removed, and
    /// [`Error::InvalidValue`] when the plan is one the survey refused.
    pub fn apply(plan: &Uninstall) -> Result<Uninstall> {
        if !plan.is_permitted() {
            return Err(Error::InvalidValue {
                kind: "uninstall",
                value: uniqueness_message(&plan.findings),
            });
        }
        for item in &plan.items {
            match item.kind {
                Kind::RcBlock => strip_block(&item.path)?,
                Kind::Shim => remove_file(&item.path)?,
                Kind::ClaudeHooks => drop(claude_code::uninstall(&item.path)?),
                Kind::ToolServer => drop(mcp::uninstall(&item.path)?),
                Kind::State => remove_tree(&item.path)?,
            }
        }
        tidy_shims(plan)?;
        Ok(Uninstall { applied: true, ..plan.clone() })
    }

    fn tidy_shims(plan: &Uninstall) -> Result<()> {
        let Some(shim) = plan.items.iter().find(|item| item.kind == Kind::Shim) else {
            return Ok(());
        };
        let Some(state) = shim.path.parent().and_then(Path::parent) else { return Ok(()) };
        shims::tidy(state).map(|_| ())
    }

    fn block_in(file: &Path) -> Result<Option<bool>> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io(file)(error)),
        };
        let made = rc::made_the_file(&text);
        Ok(rc::remove(&text).map(|kept| made && kept.is_empty()))
    }

    fn strip_block(file: &Path) -> Result<()> {
        let text = std::fs::read_to_string(file).map_err(Error::io(file))?;
        let made = rc::made_the_file(&text);
        let Some(kept) = rc::remove(&text) else { return Ok(()) };
        if made && kept.is_empty() {
            return remove_file(file);
        }
        std::fs::write(file, kept).map_err(Error::io(file))
    }

    fn remove_file(path: &Path) -> Result<()> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io(path)(error)),
        }
    }

    fn remove_tree(path: &Path) -> Result<()> {
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io(path)(error)),
        }
    }

    fn claude_items(request: &Request, items: &mut Vec<Item>, notes: &mut Vec<String>) {
        match settings_files(request, notes) {
            Ok(found) => items.extend(found),
            Err(error) => notes.push(format!(
                "the registry could not be read, so no project was checked: {error}"
            )),
        }
    }

    fn settings_files(request: &Request, notes: &mut Vec<String>) -> Result<Vec<Item>> {
        let mut found = Vec::new();
        found.extend(hooked(&settings::user_path(&request.home), notes));
        for root in project_roots(&request.state, request.project.as_deref())? {
            found.extend(hooked(&settings::path(&root), notes));
            found.extend(declared(&mcp::path(&root), notes));
        }
        for (home, _) in homes(&request.state)? {
            if crate::env::files::tracked_of(&home).tracks(settings::FILE) {
                continue;
            }
            found.extend(hooked(&settings::path(&home), notes));
        }
        Ok(found)
    }

    fn declared(path: &Path, notes: &mut Vec<String>) -> Option<Item> {
        match mcp::declared(path) {
            Ok(true) => Some(Item {
                kind: Kind::ToolServer,
                path: path.to_path_buf(),
                detail: String::from("the nodal tool server this project declares"),
            }),
            Ok(false) => None,
            Err(error) => {
                notes.push(format!(
                    "{} could not be read, so it was not checked: {error}",
                    path.display()
                ));
                None
            }
        }
    }

    fn hooked(path: &Path, notes: &mut Vec<String>) -> Option<Item> {
        let text = match claude_code::read(path) {
            Ok(text) => text,
            Err(error) => {
                notes.push(format!(
                    "{} could not be read, so it was not checked: {error}",
                    path.display()
                ));
                return None;
            }
        };
        settings::holds_hooks(&text).then(|| Item {
            kind: Kind::ClaudeHooks,
            path: path.to_path_buf(),
            detail: kept(&text),
        })
    }

    fn project_roots(state: &Path, here: Option<&Path>) -> Result<Vec<PathBuf>> {
        let registry = state.join("registry.db");
        let mut roots: Vec<PathBuf> = if registry.is_file() {
            let store = Store::open(&registry)?;
            projects::list(store.conn())?.into_iter().map(|project| project.root).collect()
        } else {
            Vec::new()
        };
        if let Some(root) = here
            && !roots.contains(&root.to_path_buf())
        {
            roots.push(root.to_path_buf());
        }
        Ok(roots)
    }

    fn kept(text: &str) -> String {
        let others = settings::other_events(text);
        if others.is_empty() {
            return String::from("the hooks nodal wrote, and nothing else in the file");
        }
        format!("the hooks nodal wrote; {} stays", others.join(crate::output::human::JOIN))
    }

    fn state_item(
        request: &Request,
        items: &mut Vec<Item>,
        notes: &mut Vec<String>,
    ) -> Vec<Uniqueness> {
        if !request.state.is_dir() {
            return Vec::new();
        }
        let homes = match homes(&request.state) {
            Ok(found) => found,
            Err(error) => {
                notes.push(format!(
                    "the registry could not be read, so no home was checked: {error}"
                ));
                Vec::new()
            }
        };
        let findings = homes
            .iter()
            .filter_map(|(home, project)| unique_work(home, project.as_deref()))
            .collect();
        items.push(Item {
            kind: Kind::State,
            path: request.state.clone(),
            detail: format!("the registry and {}", plural(homes.len(), "unit home", "unit homes")),
        });
        findings
    }

    fn homes(state: &Path) -> Result<Vec<(PathBuf, Option<PathBuf>)>> {
        let registry = state.join("registry.db");
        if !registry.is_file() {
            return Ok(Vec::new());
        }
        let store = Store::open(&registry)?;
        let conn = store.conn();
        let mut found = Vec::new();
        for environment in environments::list_all(conn)? {
            if !environment.managed || !environment.home.is_dir() {
                continue;
            }
            let root = units::get(conn, environment.unit_id)?
                .and_then(|unit| projects::get(conn, unit.project_id).ok().flatten())
                .map(|project| project.root);
            found.push((environment.home, root));
        }
        Ok(found)
    }

    fn unique_work(home: &Path, project: Option<&Path>) -> Option<Uniqueness> {
        let checkout = project.map(Checkout::read);
        let input = assess::Input::refusal(home, checkout.as_ref(), &[]);
        let assessment = assess::assess(&input).ok()?;
        if assessment.verdict(Vec::new(), Timestamp::now()).safe() {
            return None;
        }
        Some(Uniqueness { home: home.to_path_buf(), findings: assessment.findings() })
    }

    fn uniqueness_message(findings: &[Uniqueness]) -> String {
        let named: Vec<String> = findings
            .iter()
            .map(|answer| {
                format!("{}: {}", answer.home.display(), Finding::summarise(&answer.findings))
            })
            .collect();
        format!(
            "{} holds work that exists nowhere else; pass --force to remove it anyway ({})",
            plural(findings.len(), "one home", "more than one home"),
            named.join("; ")
        )
    }

    fn plural(count: usize, one: &str, many: &str) -> String {
        format!("{count} {}", if count == 1 { one } else { many })
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use tempfile::TempDir;

        use super::{Request, apply, survey};
        use crate::output::view::setup::Kind;
        use crate::runtime::shells::Shell;
        use crate::setup::shims;

        struct Machine {
            /// The person's own directory.
            home: TempDir,
            /// Nodal's state directory.
            state: TempDir,
        }

        impl Machine {
            fn new() -> Self {
                Self { home: TempDir::new().unwrap(), state: TempDir::new().unwrap() }
            }

            fn request(&self, state_too: bool) -> Request {
                Request {
                    state: self.state.path().to_path_buf(),
                    home: self.home.path().to_path_buf(),
                    state_too,
                    force: false,
                    project: None,
                }
            }

            fn install(&self, shell: Shell, before: &str) -> std::path::PathBuf {
                let file = shell.rc_path(self.home.path());
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, before).unwrap();
                let done = super::install(
                    self.state.path(),
                    self.home.path(),
                    shell,
                    Path::new("/opt/nodal"),
                )
                .unwrap();
                assert!(done.added, "the install did nothing");
                file
            }

            fn install_into_no_file(&self, shell: Shell) -> std::path::PathBuf {
                let done = super::install(
                    self.state.path(),
                    self.home.path(),
                    shell,
                    Path::new("/opt/nodal"),
                )
                .unwrap();
                assert!(done.added, "the install did nothing");
                done.rc
            }
        }

        #[test]
        fn a_machine_with_nothing_installed_has_nothing_to_do() {
            let machine = Machine::new();
            let plan = survey(&machine.request(false)).unwrap();
            assert!(plan.is_empty(), "{plan:?}");
            assert!(plan.is_permitted());
        }

        #[test]
        fn every_installed_thing_is_one_item_a_person_can_read() {
            let machine = Machine::new();
            machine.install(Shell::Bash, "PS1='$ '\n");
            machine.install(Shell::Zsh, "");
            let plan = survey(&machine.request(true)).unwrap();
            let kinds: Vec<Kind> = plan.items.iter().map(|item| item.kind).collect();
            assert_eq!(
                kinds,
                vec![Kind::RcBlock, Kind::RcBlock, Kind::Shim, Kind::Shim, Kind::State],
                "{plan:?}"
            );
            assert!(plan.items.iter().all(|item| !item.detail.is_empty()), "{plan:?}");
        }

        #[test]
        fn the_state_directory_goes_only_when_it_was_asked_for() {
            let machine = Machine::new();
            machine.install(Shell::Bash, "PS1='$ '\n");
            let plan = survey(&machine.request(false)).unwrap();
            assert!(plan.items.iter().all(|item| item.kind != Kind::State), "{plan:?}");
            assert!(machine.state.path().is_dir(), "and it is still there afterwards");
        }

        #[test]
        fn a_start_up_file_the_install_made_is_removed_rather_than_left_empty() {
            let machine = Machine::new();
            let file = machine.install_into_no_file(Shell::Bash);
            apply(&survey(&machine.request(false)).unwrap()).unwrap();
            assert!(!file.exists(), "an install that made the file left a nought-byte one behind");
        }

        #[test]
        fn an_empty_start_up_file_that_was_already_there_is_still_there_and_still_empty() {
            let machine = Machine::new();
            let file = machine.install(Shell::Bash, "");
            apply(&survey(&machine.request(false)).unwrap()).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "", "a file of the person's went");
        }

        #[test]
        fn a_start_up_file_is_byte_identical_after_an_install_and_an_uninstall() {
            for before in ["PS1='$ '\n", "PS1='$ '", "", "# one\n\n# two\n"] {
                let machine = Machine::new();
                let file = machine.install(Shell::Bash, before);
                apply(&survey(&machine.request(false)).unwrap()).unwrap();
                assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "{before:?}");
            }
        }

        #[test]
        fn an_uninstall_that_ran_leaves_nothing_for_a_second_one() {
            let machine = Machine::new();
            machine.install(Shell::Fish, "set -g fish_greeting\n");
            let done = apply(&survey(&machine.request(false)).unwrap()).unwrap();
            assert!(done.applied);
            assert!(survey(&machine.request(false)).unwrap().is_empty());
            assert!(
                !shims::directory(machine.state.path()).exists(),
                "the scripts directory outlived the last script in it"
            );
        }

        #[test]
        fn removing_the_state_directory_takes_everything_under_it() {
            let machine = Machine::new();
            std::fs::write(machine.state.path().join("hooks.toml"), "").unwrap();
            machine.install(Shell::Bash, "PS1='$ '\n");
            let plan = survey(&machine.request(true)).unwrap();
            apply(&plan).unwrap();
            assert!(!machine.state.path().exists());
        }
    }
}

/// The lines Nodal writes into a start-up file, and the rule that removes them again.
pub mod rc {
    use std::path::Path;

    use crate::runtime::shells::Shell;

    /// The first line of the block.
    pub const BEGIN: &str = "# >>> nodal >>>";

    /// The last line of the block.
    pub const END: &str = "# <<< nodal <<<";

    const NOTE: &str = "# Written by `nodal shell-init --install`. `nodal uninstall` removes it.";

    const NOTE_CREATED: &str = "# Written by `nodal shell-init --install`, which made this file. `nodal uninstall` \
         removes the file.";

    /// The block for `shell`, loading the shim at `shim`.
    #[must_use]
    pub fn block(shell: Shell, shim: &Path, created: bool) -> String {
        let path = shim.to_string_lossy();
        let load = match shell {
            Shell::Bash | Shell::Zsh => {
                format!("[ -f '{}' ] && . '{}'", posix(&path), posix(&path))
            }
            Shell::Fish => format!("test -f '{}'; and source '{}'", fish(&path), fish(&path)),
        };
        let note = if created { NOTE_CREATED } else { NOTE };
        format!("\n{BEGIN}\n{note}\n{load}\n{END}\n")
    }

    /// Whether the block in `text` says the install made this start-up file.
    #[must_use]
    pub fn made_the_file(text: &str) -> bool {
        find(text).is_some_and(|range| text[range].contains("which made this file"))
    }

    /// Where the block is in `text`, as the byte range removal takes.
    #[must_use]
    pub fn find(text: &str) -> Option<std::ops::Range<usize>> {
        let begin = line_start(text, text.find(BEGIN)?);
        let end = text[begin..].find(END).map(|offset| begin + offset)?;
        let after = text[end..].find('\n').map_or(text.len(), |offset| end + offset + 1);
        Some(begin.saturating_sub(1)..after)
    }

    /// `text` with the block for `shell` appended, or `None` when it already holds one.
    #[must_use]
    pub fn add(text: &str, shell: Shell, shim: &Path, created: bool) -> Option<String> {
        if find(text).is_some() {
            return None;
        }
        Some(format!("{text}{}", block(shell, shim, created)))
    }

    /// `text` with the block removed, or `None` when it holds none.
    #[must_use]
    pub fn remove(text: &str) -> Option<String> {
        let range = find(text)?;
        let mut kept = String::with_capacity(text.len());
        kept.push_str(&text[..range.start]);
        kept.push_str(&text[range.end..]);
        Some(kept)
    }

    fn line_start(text: &str, at: usize) -> usize {
        text[..at].rfind('\n').map_or(0, |newline| newline + 1)
    }

    fn posix(text: &str) -> String {
        text.replace('\'', "'\\''")
    }

    fn fish(text: &str) -> String {
        text.replace('\\', "\\\\").replace('\'', "\\'")
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use super::{BEGIN, END, add, block, made_the_file, remove};
        use crate::runtime::shells::Shell;

        fn shim() -> &'static Path {
            Path::new("/home/dev/.nodal/shims/nodal.bash")
        }

        fn round_trip(before: &str) -> String {
            let installed = add(before, Shell::Bash, shim(), false).unwrap();
            assert!(installed.contains(BEGIN) && installed.contains(END), "{installed}");
            remove(&installed).unwrap()
        }

        #[test]
        fn a_file_is_byte_identical_after_an_install_and_an_uninstall() {
            for before in [
                "",
                "\n",
                "PS1='$ '\n",
                "PS1='$ '",
                "# a comment\n\n\nexport PATH=/usr/bin\n",
                "alias ll='ls -l'\n\n",
            ] {
                assert_eq!(round_trip(before), before, "{before:?} did not survive the round trip");
            }
        }

        #[test]
        fn a_block_says_whether_the_install_made_the_file_it_is_in() {
            let made = add("", Shell::Bash, shim(), true).unwrap();
            assert!(made_the_file(&made), "{made}");
            let joined = add("PS1='$ '\n", Shell::Bash, shim(), false).unwrap();
            assert!(!made_the_file(&joined), "{joined}");
            assert!(!made_the_file("PS1='$ '\n"), "a file with no block was never made by nodal");
        }

        #[test]
        fn a_file_that_holds_the_block_is_not_given_a_second_one() {
            let once = add("PS1='$ '\n", Shell::Bash, shim(), false).unwrap();
            assert!(add(&once, Shell::Bash, shim(), false).is_none());
        }

        #[test]
        fn a_file_that_holds_no_block_is_left_alone() {
            assert!(remove("PS1='$ '\n").is_none());
        }

        #[test]
        fn lines_a_person_added_after_the_block_stay_where_they_are() {
            let installed = add("first\n", Shell::Bash, shim(), false).unwrap();
            let later = format!("{installed}last\n");
            assert_eq!(remove(&later).unwrap(), "first\nlast\n");
        }

        #[test]
        fn the_block_evaluates_nothing_and_names_the_file_it_loads() {
            for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
                let text = block(shell, shim(), false);
                assert!(!text.contains("eval"), "{text}");
                assert!(!text.contains("$("), "{text}");
                assert!(text.contains("/home/dev/.nodal/shims/nodal.bash"), "{text}");
            }
        }

        #[test]
        fn a_path_that_holds_a_quote_is_quoted_and_not_interpreted() {
            let odd = Path::new("/home/o'dell/.nodal/shims/nodal.bash");
            assert!(block(Shell::Bash, odd, false).contains(r"o'\''dell"));
            assert!(block(Shell::Fish, odd, false).contains(r"o\'dell"));
        }
    }
}

/// The shell script on disk: where it goes, how it is written, how it is removed.
pub mod shims {
    use std::path::{Path, PathBuf};

    use crate::runtime::init;
    use crate::runtime::shells::Shell;
    use crate::{Error, Result};

    /// The directory the scripts go in, under the state directory.
    pub const DIRECTORY_NAME: &str = "shims";

    /// The scripts directory inside `state`.
    #[must_use]
    pub fn directory(state: &Path) -> PathBuf {
        state.join(DIRECTORY_NAME)
    }

    /// Where one shell's script goes.
    #[must_use]
    pub fn path(state: &Path, shell: Shell) -> PathBuf {
        directory(state).join(format!("nodal.{}", shell.name()))
    }

    /// Write the script for `shell`, with `binary` as the program it calls.
    ///
    /// # Errors
    /// [`Error::Io`] when the directory or the file cannot be written.
    pub fn write(state: &Path, shell: Shell, binary: &Path) -> Result<PathBuf> {
        let directory = directory(state);
        std::fs::create_dir_all(&directory).map_err(Error::io(&directory))?;
        let file = path(state, shell);
        std::fs::write(&file, init::script(shell, binary)).map_err(Error::io(&file))?;
        Ok(file)
    }

    /// Every shell script that is on this machine now, in the order shells are supported
    /// for.
    #[must_use]
    pub fn installed(state: &Path) -> Vec<PathBuf> {
        shells()
            .filter_map(|shell| Some(path(state, shell)).filter(|file| file.is_file()))
            .collect()
    }

    /// Remove one shell's script. `Ok(false)` when there was none.
    ///
    /// # Errors
    /// [`Error::Io`] when the file is there and cannot be removed.
    pub fn remove(state: &Path, shell: Shell) -> Result<bool> {
        let file = path(state, shell);
        if !file.exists() {
            return Ok(false);
        }
        std::fs::remove_file(&file).map_err(Error::io(&file))?;
        Ok(true)
    }

    /// Remove the scripts directory once it holds no script.
    ///
    /// # Errors
    /// [`Error::Io`] when the directory is empty and cannot be removed.
    pub fn tidy(state: &Path) -> Result<bool> {
        let directory = directory(state);
        let Ok(mut entries) = std::fs::read_dir(&directory) else { return Ok(false) };
        if entries.next().is_some() {
            return Ok(false);
        }
        std::fs::remove_dir(&directory).map_err(Error::io(&directory))?;
        Ok(true)
    }

    /// Every shell Nodal writes a script for.
    pub fn shells() -> impl Iterator<Item = Shell> {
        [Shell::Bash, Shell::Zsh, Shell::Fish].into_iter()
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use tempfile::TempDir;

        use super::{installed, path, remove, tidy, write};
        use crate::runtime::shells::Shell;

        #[test]
        fn a_script_is_written_where_the_start_up_file_will_look_for_it() {
            let state = TempDir::new().unwrap();
            let file = write(state.path(), Shell::Bash, Path::new("/opt/nodal/bin/nodal")).unwrap();
            assert_eq!(file, path(state.path(), Shell::Bash));
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains("/opt/nodal/bin/nodal"), "{text}");
            assert_eq!(installed(state.path()), vec![file]);
        }

        #[test]
        fn removing_the_last_script_takes_the_directory_with_it() {
            let state = TempDir::new().unwrap();
            write(state.path(), Shell::Zsh, Path::new("/opt/nodal/bin/nodal")).unwrap();
            assert!(remove(state.path(), Shell::Zsh).unwrap());
            assert!(!remove(state.path(), Shell::Zsh).unwrap(), "removing twice is not an error");
            assert!(tidy(state.path()).unwrap());
            assert_eq!(installed(state.path()), [] as [std::path::PathBuf; 0]);
        }

        #[test]
        fn a_directory_that_holds_something_else_is_left_alone() {
            let state = TempDir::new().unwrap();
            write(state.path(), Shell::Fish, Path::new("/opt/nodal/bin/nodal")).unwrap();
            let mine = super::directory(state.path()).join("mine.sh");
            std::fs::write(&mine, "# not nodal's\n").unwrap();
            assert!(remove(state.path(), Shell::Fish).unwrap());
            assert!(!tidy(state.path()).unwrap());
            assert!(mine.is_file());
        }
    }
}
