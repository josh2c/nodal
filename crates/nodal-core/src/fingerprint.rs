//! Workspace and schema fingerprinting over Git tree entries, recipes, commands, and ports.

use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::git::tree::Entry;
use crate::model::{Digest, FingerprintPart, Platform, Recipe, SchemaFp, SubFp, WorkspaceFp};
use crate::{Error, Result};

pub use self::inputs::{CLASSES, Class, Key, Selector};
pub use self::platform::current as current_platform;
pub use self::tree::{GitTreeAtCommit, TreeSource};

const SUB_DOMAIN: &str = "nodal.fingerprint.sub.v1";
const WORKSPACE_DOMAIN: &str = "nodal.fingerprint.workspace.v1";
const SCHEMA_DOMAIN: &str = "nodal.fingerprint.schema.v1";
const RECIPE_DOMAIN: &str = "nodal.fingerprint.recipe.v1";
const COMMAND_DOMAIN: &str = "nodal.fingerprint.command.v1";
const PORT_DOMAIN: &str = "nodal.fingerprint.port.v1";

struct Hasher(Sha256);

impl Hasher {
    fn new(domain: &str) -> Self {
        let mut hasher = Self(Sha256::new());
        hasher.field(domain.as_bytes());
        hasher
    }

    fn field(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_be_bytes());
        self.0.update(bytes);
    }

    fn text(&mut self, text: &str) {
        self.field(text.as_bytes());
    }

    fn finish(self) -> Result<Digest> {
        let bytes = self.0.finalize();
        let mut hex = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            hex.push(nibble(byte >> 4));
            hex.push(nibble(byte & 0x0f));
        }
        Digest::parse(hex)
    }
}

fn nibble(value: u8) -> char {
    char::from(match value {
        0..=9 => b'0' + value,
        _ => b'a' + (value - 10),
    })
}

/// Tree input classification table mapping repository paths to fingerprint parts.
pub mod inputs {
    use std::path::Path;

    use crate::model::FingerprintPart;

    /// Which key a class feeds.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Key {
        /// Feeds the workspace base fingerprint.
        Workspace,
        /// Feeds the database schema template fingerprint.
        Schema,
    }

    /// Rule selecting repository paths for a fingerprint class.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Selector {
        /// Exact path from the repository root.
        Path(&'static str),
        /// Exact file name at any depth.
        Name(&'static str),
        /// Case-sensitive file name prefix at any depth.
        NamePrefix(&'static str),
        /// Any entry strictly beneath this directory prefix.
        Dir(&'static str),
    }

    impl Selector {
        /// Whether this selector matches `path`.
        #[must_use]
        pub fn matches(self, path: &Path) -> bool {
            match self {
                Self::Path(exact) => path == Path::new(exact),
                Self::Name(name) => file_name(path) == Some(name),
                Self::NamePrefix(prefix) => {
                    file_name(path).is_some_and(|name| name.starts_with(prefix))
                }
                Self::Dir(dir) => path.starts_with(dir) && path != Path::new(dir),
            }
        }
    }

    fn file_name(path: &Path) -> Option<&str> {
        path.file_name().and_then(std::ffi::OsStr::to_str)
    }

    /// One fingerprint input class and its path selectors.
    #[derive(Debug, Clone, Copy)]
    pub struct Class {
        /// Part computed by this class.
        pub part: FingerprintPart,
        /// Key receiving this class.
        pub key: Key,
        /// Path selectors feeding this class.
        pub selectors: &'static [Selector],
    }

    impl Class {
        /// Whether any selector in this class matches `path`.
        #[must_use]
        pub fn matches(&self, path: &Path) -> bool {
            self.selectors.iter().any(|selector| selector.matches(path))
        }
    }

    /// Ordered fingerprint classes (order is part of the digest).
    pub const CLASSES: &[Class] = &[
        Class {
            part: FingerprintPart::Toolchain,
            key: Key::Workspace,
            selectors: &[
                Selector::Name(".nvmrc"),
                Selector::Name(".node-version"),
                Selector::Name(".tool-versions"),
                Selector::Name("mise.toml"),
                Selector::Name(".mise.toml"),
                Selector::Name(".python-version"),
                Selector::Name(".ruby-version"),
                Selector::Name(".java-version"),
                Selector::Name("rust-toolchain"),
                Selector::Name("rust-toolchain.toml"),
            ],
        },
        Class {
            part: FingerprintPart::Dependencies,
            key: Key::Workspace,
            selectors: &[
                Selector::Name("package.json"),
                Selector::Name(".npmrc"),
                Selector::Name(".yarnrc.yml"),
                Selector::Name("pnpm-workspace.yaml"),
                Selector::Name("pnpm-lock.yaml"),
                Selector::Name("package-lock.json"),
                Selector::Name("npm-shrinkwrap.json"),
                Selector::Name("yarn.lock"),
                Selector::Name("bun.lock"),
                Selector::Name("bun.lockb"),
                Selector::Name("Cargo.toml"),
                Selector::Name("Cargo.lock"),
                Selector::Name("go.mod"),
                Selector::Name("go.sum"),
                Selector::Name("pyproject.toml"),
                Selector::Name("poetry.lock"),
                Selector::Name("uv.lock"),
                Selector::Name("requirements.txt"),
                Selector::Name("Pipfile.lock"),
                Selector::Name("Gemfile"),
                Selector::Name("Gemfile.lock"),
                Selector::Name("composer.json"),
                Selector::Name("composer.lock"),
            ],
        },
        Class {
            part: FingerprintPart::Services,
            key: Key::Workspace,
            selectors: &[
                Selector::NamePrefix("Dockerfile"),
                Selector::NamePrefix("docker-compose"),
                Selector::Name(".dockerignore"),
                Selector::Name("compose.yml"),
                Selector::Name("compose.yaml"),
                Selector::Path("supabase/config.toml"),
            ],
        },
        Class {
            part: FingerprintPart::Recipe,
            key: Key::Workspace,
            selectors: &[
                Selector::Path("nodal.toml"),
                Selector::Path("turbo.json"),
                Selector::Path("nx.json"),
                Selector::Path("lerna.json"),
                Selector::Path(".env.example"),
            ],
        },
        Class {
            part: FingerprintPart::Schema,
            key: Key::Schema,
            selectors: &[
                Selector::Dir("supabase/migrations"),
                Selector::Path("supabase/config.toml"),
                Selector::Path("supabase/seed.sql"),
                Selector::Dir("prisma/migrations"),
                Selector::Path("prisma/schema.prisma"),
                Selector::Dir("db/migrations"),
                Selector::Dir("db/migrate"),
                Selector::Dir("migrations"),
            ],
        },
    ];
}

/// Host target triple for platform-scoped workspace fingerprints.
pub mod platform {
    use crate::Result;
    use crate::model::Platform;

    const LINUX_ABI: &str = if cfg!(target_env = "musl") { "linux-musl" } else { "linux-gnu" };
    const WINDOWS_ABI: &str = if cfg!(target_env = "gnu") { "windows-gnu" } else { "windows-msvc" };
    const OTHER_SYSTEM: &str = std::env::consts::OS;

    /// Target triple for this process.
    ///
    /// # Errors
    /// [`crate::Error::InvalidValue`] if the composed triple is invalid.
    pub fn current() -> Result<Platform> {
        let (vendor, system) = vendor_and_system(std::env::consts::OS);
        Platform::parse(format!("{arch}-{vendor}-{system}", arch = std::env::consts::ARCH))
    }

    pub(super) fn vendor_and_system(os: &str) -> (&'static str, &'static str) {
        match os {
            "macos" => ("apple", "darwin"),
            "ios" => ("apple", "ios"),
            "windows" => ("pc", WINDOWS_ABI),
            "linux" => ("unknown", LINUX_ABI),
            "android" => ("linux", "android"),
            _ => ("unknown", OTHER_SYSTEM),
        }
    }
}

/// Sources of repository tree entries for fingerprint computation.
pub mod tree {
    use crate::Result;
    use crate::git::{Git, tree::Entry};

    /// Source supplying tree entries equivalent to `git ls-tree -r`.
    pub trait TreeSource {
        /// Return every entry in the tree.
        ///
        /// # Errors
        /// Propagates errors from reading the underlying tree.
        fn entries(&self) -> Result<Vec<Entry>>;
    }

    /// Tree at a Git commit read via one `git ls-tree -r`.
    #[derive(Debug, Clone, Copy)]
    pub struct GitTreeAtCommit<'a> {
        repo: &'a Git,
        rev: &'a str,
    }

    impl<'a> GitTreeAtCommit<'a> {
        /// Create a source for `repo` at `rev`.
        #[must_use]
        pub fn new(repo: &'a Git, rev: &'a str) -> Self {
            Self { repo, rev }
        }
    }

    impl TreeSource for GitTreeAtCommit<'_> {
        fn entries(&self) -> Result<Vec<Entry>> {
            self.repo.ls_tree(self.rev, true, &[])
        }
    }

    impl TreeSource for Vec<Entry> {
        fn entries(&self) -> Result<Vec<Entry>> {
            Ok(self.clone())
        }
    }
}

/// Workspace fingerprint key and its component sub-fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// Key under which a base is stored.
    pub key: WorkspaceFp,
    /// Host platform triple.
    pub platform: Platform,
    /// Workspace-class sub-fingerprints in table order.
    pub parts: Vec<SubFp>,
}

/// Schema fingerprint key and its component sub-fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    /// Key under which a database template is stored.
    pub key: SchemaFp,
    /// Schema-class sub-fingerprints in table order.
    pub parts: Vec<SubFp>,
}

/// Both workspace and schema fingerprints computed from one tree listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprints {
    /// Workspace fingerprint.
    pub workspace: Workspace,
    /// Schema fingerprint.
    pub schema: Schema,
}

impl Fingerprints {
    /// All component sub-fingerprints across both keys in table order.
    #[must_use]
    pub fn parts(&self) -> Vec<SubFp> {
        let mut parts = self.workspace.parts.clone();
        parts.extend(self.schema.parts.iter().cloned());
        parts
    }
}

/// Compute workspace and schema fingerprints from one listing of `source`.
///
/// # Errors
/// Propagates errors from `source` or digest construction.
pub fn compute(source: &impl TreeSource, platform: &Platform) -> Result<Fingerprints> {
    let selected = select(&source.entries()?);
    Ok(Fingerprints {
        workspace: compute_workspace(&selected, platform)?,
        schema: compute_schema(&selected)?,
    })
}

/// Compute the workspace key for pre-selected tree inputs.
///
/// # Errors
/// [`Error::InvalidValue`] if digest encoding fails.
pub fn compute_workspace(selected: &Selected, platform: &Platform) -> Result<Workspace> {
    let parts = selected.parts(Key::Workspace)?;
    let mut hasher = Hasher::new(WORKSPACE_DOMAIN);
    hasher.text(platform.as_str());
    fold(&mut hasher, &parts);
    Ok(Workspace { key: WorkspaceFp(hasher.finish()?), platform: platform.clone(), parts })
}

/// Compute the platform-independent schema key for pre-selected tree inputs.
///
/// # Errors
/// [`Error::InvalidValue`] if digest encoding fails.
pub fn compute_schema(selected: &Selected) -> Result<Schema> {
    let parts = selected.parts(Key::Schema)?;
    let mut hasher = Hasher::new(SCHEMA_DOMAIN);
    fold(&mut hasher, &parts);
    Ok(Schema { key: SchemaFp(hasher.finish()?), parts })
}

/// Digest of an effective recipe recorded as `project.recipe_hash`.
///
/// # Errors
/// [`Error::Render`] when JSON encoding fails.
pub fn compute_recipe(recipe: &Recipe) -> Result<Digest> {
    let json =
        serde_json::to_string(recipe).map_err(|source| Error::Render { kind: "recipe", source })?;
    let mut hasher = Hasher::new(RECIPE_DOMAIN);
    hasher.text(&json);
    hasher.finish()
}

/// Digest of a hook command line used for approval matching.
///
/// # Errors
/// [`Error::InvalidValue`] if digest encoding fails.
pub fn compute_command(command: &str) -> Result<Digest> {
    let mut hasher = Hasher::new(COMMAND_DOMAIN);
    hasher.text(command);
    hasher.finish()
}

/// Domain-separated digest used by deterministic hashed/derived ports.
///
/// # Errors
/// [`Error::InvalidValue`] if digest encoding fails.
pub fn compute_port(name: &str) -> Result<Digest> {
    let mut hasher = Hasher::new(PORT_DOMAIN);
    hasher.text(name);
    hasher.finish()
}

fn fold(hasher: &mut Hasher, parts: &[SubFp]) {
    for part in parts {
        hasher.text(part_name(part.part));
        hasher.text(part.digest.as_str());
    }
}

fn part_name(part: FingerprintPart) -> &'static str {
    match part {
        FingerprintPart::Toolchain => "toolchain",
        FingerprintPart::Dependencies => "dependencies",
        FingerprintPart::Schema => "schema",
        FingerprintPart::Services => "services",
        FingerprintPart::Recipe => "recipe",
        FingerprintPart::Generated => "generated",
        FingerprintPart::Secrets => "secrets",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Input {
    path: PathBuf,
    mode: String,
    oid: String,
}

/// Tree entries bucketed by fingerprint class and sorted by path.
#[derive(Debug, Clone, Default)]
pub struct Selected {
    buckets: Vec<(&'static Class, Vec<Input>)>,
}

impl Selected {
    fn parts(&self, key: Key) -> Result<Vec<SubFp>> {
        self.buckets
            .iter()
            .filter(|(class, _)| class.key == key)
            .map(|(class, inputs)| {
                Ok(SubFp { part: class.part, digest: sub_digest(class.part, inputs)? })
            })
            .collect()
    }

    /// Paths feeding `part` in key order.
    #[must_use]
    pub fn paths(&self, part: FingerprintPart) -> Vec<&Path> {
        self.buckets
            .iter()
            .filter(|(class, _)| class.part == part)
            .flat_map(|(_, inputs)| inputs.iter().map(|input| input.path.as_path()))
            .collect()
    }
}

/// Bucket blob and gitlink `entries` by fingerprint input class.
#[must_use]
pub fn select(entries: &[Entry]) -> Selected {
    let mut buckets: Vec<(&'static Class, Vec<Input>)> =
        CLASSES.iter().map(|class| (class, Vec::new())).collect();
    for entry in entries.iter().filter(|entry| {
        matches!(entry.kind, crate::git::tree::Kind::Blob | crate::git::tree::Kind::Commit)
    }) {
        for (class, inputs) in &mut buckets {
            if class.matches(&entry.path) {
                inputs.push(Input {
                    path: entry.path.clone(),
                    mode: entry.mode.clone(),
                    oid: entry.oid.to_string(),
                });
            }
        }
    }
    for (_, inputs) in &mut buckets {
        inputs.sort_unstable();
    }
    Selected { buckets }
}

fn sub_digest(part: FingerprintPart, inputs: &[Input]) -> Result<Digest> {
    let mut hasher = Hasher::new(SUB_DOMAIN);
    hasher.text(part_name(part));
    for input in inputs {
        hasher.field(input.path.as_os_str().as_encoded_bytes());
        hasher.text(&input.mode);
        hasher.text(&input.oid);
    }
    hasher.finish()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        CLASSES, Class, FingerprintPart, Hasher, Key, SUB_DOMAIN, Selector, WORKSPACE_DOMAIN,
        compute, current_platform, platform, select,
    };
    use crate::git::Oid;
    use crate::git::tree::{Entry, Kind};
    use crate::model::Platform;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";

    fn blob(path: &str, oid: &str) -> Entry {
        Entry {
            mode: "100644".to_owned(),
            kind: Kind::Blob,
            oid: Oid::parse(oid).unwrap(),
            path: PathBuf::from(path),
        }
    }

    fn base_tree() -> Vec<Entry> {
        vec![
            blob("package.json", A),
            blob("pnpm-lock.yaml", A),
            blob("apps/web/package.json", A),
            blob("apps/web/src/index.ts", A),
            blob("supabase/config.toml", A),
            blob("supabase/migrations/0001_init.sql", A),
            blob("Dockerfile", A),
            blob("turbo.json", A),
            blob("README.md", A),
        ]
    }

    fn plat() -> Platform {
        Platform::parse("x86_64-unknown-linux-gnu").unwrap()
    }

    fn digest(domain: &str, fields: &[&str]) -> String {
        let mut hasher = Hasher::new(domain);
        for field in fields {
            hasher.text(field);
        }
        hasher.finish().unwrap().as_str().to_owned()
    }

    fn class(part: FingerprintPart) -> &'static Class {
        CLASSES.iter().find(|class| class.part == part).unwrap_or(&CLASSES[0])
    }

    #[test]
    fn hasher_properties_hold() {
        let value = digest(SUB_DOMAIN, &["a"]);
        assert_eq!(value.len(), 64);
        assert!(value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_ne!(digest(SUB_DOMAIN, &["ab", "c"]), digest(SUB_DOMAIN, &["a", "bc"]));
        assert_ne!(digest(SUB_DOMAIN, &["x"]), digest(WORKSPACE_DOMAIN, &["x"]));
        assert_eq!(digest(SUB_DOMAIN, &["x", "y"]), digest(SUB_DOMAIN, &["x", "y"]));
    }

    #[test]
    fn selectors_and_classes_behave_as_tabled() {
        assert!(Selector::Name("package.json").matches(Path::new("apps/web/package.json")));
        assert!(Selector::Path("turbo.json").matches(Path::new("turbo.json")));
        assert!(!Selector::Path("turbo.json").matches(Path::new("apps/web/turbo.json")));
        let prefix = Selector::NamePrefix("Dockerfile");
        assert!(prefix.matches(Path::new("packages/worker/Dockerfile")));
        assert!(!prefix.matches(Path::new("scripts/dockerfile-runtime.test.mjs")));
        let dir = Selector::Dir("supabase/migrations");
        assert!(dir.matches(Path::new("supabase/migrations/nested/0002.sql")));
        assert!(!dir.matches(Path::new("supabase/migrations-old/0001.sql")));
        let cfg = Path::new("supabase/config.toml");
        assert!(class(FingerprintPart::Services).matches(cfg));
        assert!(class(FingerprintPart::Schema).matches(cfg));
        let count = |key: Key| CLASSES.iter().filter(|class| class.key == key).count();
        assert_eq!((count(Key::Workspace), count(Key::Schema)), (4, 1));
    }

    #[test]
    fn platform_triple_is_stable() {
        let triple = current_platform().unwrap();
        assert!(triple.as_str().starts_with(std::env::consts::ARCH));
        assert_eq!(triple, current_platform().unwrap());
        assert_eq!(platform::vendor_and_system("macos"), ("apple", "darwin"));
        assert_eq!(platform::vendor_and_system("android"), ("linux", "android"));
    }

    #[test]
    fn tree_fingerprints_isolate_workspace_schema_and_platform() {
        let before = compute(&base_tree(), &plat()).unwrap();

        let mut source_only = base_tree();
        source_only[3] = blob("apps/web/src/index.ts", B);
        assert_eq!(before, compute(&source_only, &plat()).unwrap());

        let mut lock_changed = base_tree();
        lock_changed[1] = blob("pnpm-lock.yaml", B);
        let after_lock = compute(&lock_changed, &plat()).unwrap();
        assert_ne!(before.workspace.key, after_lock.workspace.key);
        assert_eq!(before.schema.key, after_lock.schema.key);

        let mut mig_added = base_tree();
        mig_added.push(blob("supabase/migrations/0002_add.sql", B));
        let after_mig = compute(&mig_added, &plat()).unwrap();
        assert_ne!(before.schema.key, after_mig.schema.key);
        assert_eq!(before.workspace.key, after_mig.workspace.key);

        let other = Platform::parse("aarch64-apple-darwin").unwrap();
        let on_other = compute(&base_tree(), &other).unwrap();
        assert_ne!(before.workspace.key, on_other.workspace.key);
        assert_eq!(before.schema.key, on_other.schema.key);

        let mut shuffled = base_tree();
        shuffled.reverse();
        assert_eq!(before, compute(&shuffled, &plat()).unwrap());

        let selected = select(&base_tree());
        assert_eq!(
            selected.paths(FingerprintPart::Dependencies),
            vec![
                Path::new("apps/web/package.json"),
                Path::new("package.json"),
                Path::new("pnpm-lock.yaml"),
            ]
        );
    }
}
