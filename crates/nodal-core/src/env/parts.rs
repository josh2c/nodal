//! Consolidated submodules for `crates/nodal-core/src/env`.

/// Per-machine owner-only secrets file (`secrets.env`) and opaque secret [`Value`].
pub mod secrets {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use crate::model::EnvName;
    use crate::{Error, Result};

    /// The file a person keeps their own values in.
    pub const FILE_NAME: &str = "secrets.env";

    /// Where that file is, in the words a report and a message use: `~/.config/nodal/secrets.env`.
    pub const DISPLAY_PATH: &str = "~/.config/nodal/secrets.env";

    /// The variable that moves the per-machine file, for tests and for a second profile.
    pub const PATH_VAR: &str = "NODAL_SECRETS_FILE";

    /// The mode the per-machine file is created with, and the only mode it is read at:
    /// owner read and write, nothing for group or other.
    pub const OWNER_ONLY: u32 = 0o600;

    /// The permission bits that must be clear. Any of them means another account on this
    /// machine can read the file.
    pub const SHARED_BITS: u32 = 0o077;

    /// A secret value. Opaque by construction; see the module documentation.
    #[derive(Clone, PartialEq, Eq)]
    pub struct Value(String);

    /// What a redacted value renders as, wherever one is rendered.
    pub const REDACTED: &str = "<redacted>";

    impl Value {
        /// Wrap text as a secret value.
        #[must_use]
        pub fn new(text: impl Into<String>) -> Self {
            Self(text.into())
        }

        /// The text itself, for the two writers that have to have it.
        #[must_use]
        pub fn expose(&self) -> &str {
            &self.0
        }
    }

    impl core::fmt::Debug for Value {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str(REDACTED)
        }
    }

    impl serde::Serialize for Value {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> core::result::Result<S::Ok, S::Error> {
            serializer.serialize_str(REDACTED)
        }
    }

    /// Per-machine owner-only dotenv secrets file (`~/.config/nodal/secrets.env`).
    #[derive(Debug, Clone, Default)]
    pub struct MachineSecrets {
        path: PathBuf,
        values: BTreeMap<EnvName, String>,
    }

    impl MachineSecrets {
        /// Where this person's secrets file is.
        #[must_use]
        pub fn path_in(nodal_home: &Path) -> PathBuf {
            if let Some(named) = std::env::var_os(PATH_VAR).filter(|value| !value.is_empty()) {
                return PathBuf::from(named);
            }
            let own = crate::workspace::home::config().map(|config| config.join(FILE_NAME));
            let Ok(own) = own else { return nodal_home.join(FILE_NAME) };
            let legacy = nodal_home.join(FILE_NAME);
            if !own.exists() && legacy.exists() { legacy } else { own }
        }

        /// Read the file. An absent file is an empty source, not a failure: a machine that
        /// has no secrets to give is a machine whose report lists every declared name.
        ///
        /// # Errors
        /// [`Error::SecretsPermissions`] when the file grants any access to group or other,
        /// and [`Error::Io`] when it exists and cannot be read.
        pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
            let path = path.into();
            let metadata = match std::fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Self { path, values: BTreeMap::new() });
                }
                Err(error) => return Err(Error::io(&path)(error)),
            };
            check_permissions(&path, &metadata)?;
            let text = std::fs::read_to_string(&path).map_err(Error::io(&path))?;
            Ok(Self { path, values: parse(&text) })
        }

        /// Read the file, creating an empty owner-only one first if it is not there.
        ///
        /// # Errors
        /// Whatever [`MachineSecrets::open`] reports, and [`Error::Io`] when the file or
        /// its directory cannot be created.
        pub fn open_or_create(path: impl Into<PathBuf>) -> Result<Self> {
            let path = path.into();
            create_owner_only(&path)?;
            Self::open(path)
        }

        /// The file these values came from.
        #[must_use]
        pub fn path(&self) -> &Path {
            &self.path
        }

        /// How many names the file assigns. Its length is not a secret; its contents are.
        #[must_use]
        pub fn len(&self) -> usize {
            self.values.len()
        }

        /// Whether the file assigns nothing.
        #[must_use]
        pub fn is_empty(&self) -> bool {
            self.values.is_empty()
        }

        /// Look up `name` in the loaded machine secrets file.
        #[must_use]
        pub fn lookup(&self, name: &EnvName) -> Option<Value> {
            self.values.get(name).map(Value::new)
        }
    }

    #[cfg(unix)]
    fn check_permissions(path: &Path, metadata: &std::fs::Metadata) -> Result<()> {
        use std::os::unix::fs::PermissionsExt as _;

        let mode = metadata.permissions().mode() & 0o777;
        if mode & SHARED_BITS == 0 {
            return Ok(());
        }
        Err(Error::SecretsPermissions { path: PathBuf::from(path), mode })
    }

    #[cfg(not(unix))]
    fn check_permissions(_path: &Path, _metadata: &std::fs::Metadata) -> Result<()> {
        Ok(())
    }

    /// The mode the directory holding the secrets file is created at: the owner alone.
    pub const DIR_OWNER_ONLY: u32 = 0o700;

    #[cfg(unix)]
    fn create_owner_only(path: &Path) -> Result<()> {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

        if let Some(parent) = path.parent() {
            let made = !parent.is_dir();
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
            if made {
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(DIR_OWNER_ONLY))
                    .map_err(Error::io(parent))?;
            }
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(OWNER_ONLY).open(path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(Error::io(path)(error)),
        }
    }

    #[cfg(not(unix))]
    fn create_owner_only(path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(Error::io(path)(error)),
        }
    }

    fn parse(text: &str) -> BTreeMap<EnvName, String> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| line.strip_prefix("export ").unwrap_or(line).split_once('='))
            .filter_map(|(name, value)| {
                Some((EnvName::parse(name.trim()).ok()?, unquote(value.trim())))
            })
            .collect()
    }

    fn unquote(value: &str) -> String {
        for quote in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
                return value[1..value.len() - 1].to_owned();
            }
        }
        value.to_owned()
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{REDACTED, Value, parse};
        use crate::model::EnvName;

        fn name(text: &str) -> EnvName {
            EnvName::parse(text).unwrap()
        }

        #[test]
        fn a_value_is_redacted_by_every_rendering_it_has() {
            let value = Value::new("hunter2");
            assert_eq!(format!("{value:?}"), REDACTED);
            assert_eq!(serde_json::to_string(&value).unwrap(), format!("\"{REDACTED}\""));
            assert_eq!(value.expose(), "hunter2");
        }

        #[test]
        fn dotenv_lines_that_are_not_assignments_are_skipped() {
            let values = parse(
                "# a comment\n\nSESSION_SECRET='s p a c e'\nexport CRON_SECRET=\"c\"\nnot a line\n",
            );
            assert_eq!(values.get(&name("SESSION_SECRET")).map(String::as_str), Some("s p a c e"));
            assert_eq!(values.get(&name("CRON_SECRET")).map(String::as_str), Some("c"));
            assert_eq!(values.len(), 2);
        }
    }
}

/// Stand-ins: a value for a generated name that no adapter answered.
pub mod stand_in {
    use std::collections::BTreeMap;

    use crate::Result;
    use crate::model::recipe::EnvName;
    use crate::model::unit::Slug;
    use crate::model::{PortBlock, Recipe};
    use crate::services::ports;

    const SLUG: &str = "{slug}";

    const PORT: &str = "{port}";

    const ROLE: &str = "nodal";

    const DATABASE: &[&str] = &["DATABASE_URL", "DB_URL"];

    const REDIS: &[&str] = &["REDIS_URL"];

    const URL: &str = "URL";

    const PORT_ENDING: &str = "PORT";

    /// What a unit's stand-ins are minted from.
    #[derive(Debug, Clone)]
    pub struct StandIns {
        /// The unit's handle. It names the database and the fallback value.
        slug: Slug,
        /// The project's port block. Every derived port comes out of it.
        block: PortBlock,
        /// The templates the recipe pins, by name.
        templates: BTreeMap<EnvName, String>,
    }

    impl StandIns {
        /// The stand-ins one unit of one project can mint.
        #[must_use]
        pub fn new(slug: Slug, block: PortBlock, recipe: &Recipe) -> Self {
            Self { slug, block, templates: recipe.env.stand_in.clone() }
        }

        /// The value `name` takes when nothing produced it, and `None` when it takes none.
        ///
        /// # Errors
        /// [`crate::Error::InvalidValue`] when the port could not be derived.
        pub fn mint(&self, name: &EnvName) -> Result<Option<String>> {
            let port = self.port(name)?;
            if let Some(template) = self.templates.get(name) {
                return Ok(Some(fill(template, self.slug.as_str(), port)));
            }
            let text = name.as_str();
            if ends_with_any(text, DATABASE) {
                return Ok(Some(format!(
                    "postgresql://{ROLE}:{ROLE}@localhost:{port}/{slug}",
                    slug = self.slug
                )));
            }
            if ends_with_any(text, REDIS) {
                return Ok(Some(format!("redis://localhost:{port}")));
            }
            if ends_with(text, PORT_ENDING) {
                return Ok(None);
            }
            if ends_with(text, URL) {
                return Ok(Some(format!("http://localhost:{port}")));
            }
            Ok(Some(format!("nodal-{slug}", slug = self.slug)))
        }

        fn port(&self, name: &EnvName) -> Result<u16> {
            ports::derived(self.block, &format!("{slug}\u{0}{name}", slug = self.slug))
        }
    }

    fn fill(template: &str, slug: &str, port: u16) -> String {
        template.replace(SLUG, slug).replace(PORT, &port.to_string())
    }

    fn ends_with_any(name: &str, endings: &[&str]) -> bool {
        endings.iter().any(|ending| ends_with(name, ending))
    }

    fn ends_with(name: &str, ending: &str) -> bool {
        name == ending
            || (name.len() > ending.len()
                && name.ends_with(ending)
                && name.as_bytes()[name.len() - ending.len() - 1] == b'_')
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::collections::BTreeMap;

        use super::StandIns;
        use crate::model::recipe::EnvName;
        use crate::model::unit::Slug;
        use crate::model::{PortBlock, ProjectId, Recipe};

        fn name(text: &str) -> EnvName {
            EnvName::parse(text).unwrap()
        }

        fn minter(recipe: &Recipe) -> StandIns {
            let block = PortBlock {
                project_id: ProjectId::from_ulid(ulid::Ulid::nil()),
                first: 20_000,
                last: 20_099,
            };
            StandIns::new(Slug::parse("payroll-export").unwrap(), block, recipe)
        }

        #[test]
        fn a_database_name_gets_a_connection_string_on_a_port_of_the_block() {
            let minted = minter(&Recipe::default()).mint(&name("DATABASE_URL")).unwrap().unwrap();
            assert!(minted.starts_with("postgresql://nodal:nodal@localhost:2"), "{minted}");
            assert!(minted.ends_with("/payroll-export"), "{minted}");
            let port: u16 = minted
                .rsplit_once(':')
                .and_then(|(_, tail)| tail.split_once('/'))
                .and_then(|(port, _)| port.parse().ok())
                .unwrap();
            assert!((20_000..=20_099).contains(&port), "{port} is outside the block");
        }

        #[test]
        fn each_shape_gets_the_value_its_name_asks_for() {
            let minter = minter(&Recipe::default());
            let value = |text: &str| minter.mint(&name(text)).unwrap().unwrap();
            assert!(value("REDIS_URL").starts_with("redis://localhost:"));
            assert!(value("APP_URL").starts_with("http://localhost:"));
            assert!(value("SUPABASE_DB_URL").starts_with("postgresql://"));
            assert_eq!(value("SESSION_KEY"), "nodal-payroll-export");
        }

        #[test]
        fn a_name_that_asks_for_a_bare_port_gets_no_stand_in() {
            let minter = minter(&Recipe::default());
            assert_eq!(minter.mint(&name("PORT")).unwrap(), None);
            assert_eq!(minter.mint(&name("WEB_PORT")).unwrap(), None);
            assert_eq!(
                minter.mint(&name("SUPPORT")).unwrap(),
                Some(String::from("nodal-payroll-export")),
                "a word that ends in the letters of PORT is not a port"
            );
        }

        #[test]
        fn a_pinned_template_wins_even_for_a_name_that_would_get_nothing() {
            let mut recipe = Recipe::default();
            recipe.env.stand_in = BTreeMap::from([(name("PORT"), String::from("3000"))]);
            assert_eq!(minter(&recipe).mint(&name("PORT")).unwrap(), Some(String::from("3000")));
        }

        #[test]
        fn the_same_unit_mints_the_same_value_every_time() {
            let first = minter(&Recipe::default()).mint(&name("DATABASE_URL")).unwrap();
            let again = minter(&Recipe::default()).mint(&name("DATABASE_URL")).unwrap();
            assert!(first.is_some());
            assert_eq!(first, again);
        }

        #[test]
        fn the_recipe_pins_the_template_for_a_name() {
            let mut recipe = Recipe::default();
            recipe.env.stand_in = BTreeMap::from([(
                name("DATABASE_URL"),
                String::from("postgres://someone@127.0.0.1:{port}/{slug}_dev"),
            )]);
            let minted = minter(&recipe).mint(&name("DATABASE_URL")).unwrap().unwrap();
            assert!(minted.starts_with("postgres://someone@127.0.0.1:2"), "{minted}");
            assert!(minted.ends_with("/payroll-export_dev"), "{minted}");
        }
    }
}

/// The `NODAL_*` variables: the names, in one place, and the values a home carries.
pub mod vars {
    use std::path::Path;

    use crate::Result;
    use crate::model::manifest::Origin;
    use crate::model::{EnvName, Environment, Project, Unit};

    /// The unit's identifier.
    pub const ID: &str = "NODAL_ID";

    /// The unit's CLI handle.
    pub const UNIT: &str = "NODAL_UNIT";

    /// The project the unit belongs to.
    pub const PROJECT: &str = "NODAL_PROJECT";

    /// The host that holds the writable copy.
    pub const HOST: &str = "NODAL_HOST";

    /// The home directory itself.
    pub const ROOT: &str = "NODAL_ROOT";

    /// Every identity name, in the order a file lists them.
    pub const ALL: &[&str] = &[ID, UNIT, PROJECT, HOST, ROOT];

    /// Where an identity variable comes from. One constant, so the assembler does not
    /// repeat itself.
    pub const ORIGIN: Origin = Origin::Identity;

    /// The identity variables for one materialisation, as name and value pairs.
    ///
    /// # Errors
    /// [`crate::Error::InvalidValue`] if one of the constants above is not a valid
    /// environment name. The unit test in this file is what keeps that from happening.
    pub fn identity(
        unit: &Unit,
        environment: &Environment,
        project: &Project,
    ) -> Result<Vec<(EnvName, String)>> {
        let pairs = [
            (ID, unit.id.to_string()),
            (UNIT, unit.slug.to_string()),
            (PROJECT, project.name.to_string()),
            (HOST, environment.host.to_string()),
            (ROOT, display(&environment.home)),
        ];
        pairs.into_iter().map(|(name, value)| Ok((EnvName::parse(name)?, value))).collect()
    }

    fn display(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::ALL;
        use crate::model::EnvName;

        #[test]
        fn every_identity_name_is_a_valid_environment_name() {
            for text in ALL {
                assert!(EnvName::parse(*text).is_ok(), "{text} is not an environment name");
            }
        }
    }
}
