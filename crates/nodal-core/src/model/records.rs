//! Consolidated submodules for `crates/nodal-core/src/model`.

/// Who did something: a person or an agent.
pub mod actor {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::scalar::{self, string_newtype};

    string_newtype! {
        /// What the actor is called: a tool name such as `claude-code`, or a person's
        /// handle. Never a credential.
        ActorName, kind = "actor name", shape = scalar::LINE
    }

    /// Whether the actor is a person or a program acting on its own.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum ActorKind {
        /// A person at a terminal or an editor.
        Human,
        /// A coding agent.
        Agent,
    }

    /// The actor of a session or an event.
    #[derive(
        Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    pub struct Actor {
        /// Person or agent.
        pub kind: ActorKind,
        /// What it is called.
        pub name: ActorName,
    }
}

/// Warm bases: the substrate a unit's home is cloned from.
pub mod base {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::fingerprint::Digest;
    use crate::model::fingerprint::{Platform, WorkspaceFp};
    use crate::model::ids::{BaseId, ProjectId};
    use crate::model::recipe::{ToolName, ToolVersion};
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;
    use crate::model::version::Version;

    string_newtype! {
        /// A Git object id in full, lowercase hexadecimal form.
        CommitId, kind = "commit id", shape = scalar::OBJECT_ID
    }

    /// What built a base, and with what.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Provenance {
        /// The Nodal that built it.
        pub nodal_version: Version,
        /// Every install it ran, in order, each as the argument list it was given.
        pub install: Vec<Vec<String>>,
        /// The build it ran afterwards, empty when it was not asked for one.
        pub warm: Vec<String>,
        /// What each tool answered when it was asked its version, by the name the recipe
        /// records that tool under.
        pub tools: BTreeMap<ToolName, ToolVersion>,
        /// The effective recipe the build read, by content.
        pub recipe: Digest,
    }

    /// One base: a clean checkout with dependencies installed, keyed by the workspace
    /// fingerprint it was built for. A unit's home is a copy-on-write clone of one of these.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Base {
        /// Identity of the base.
        pub id: BaseId,
        /// The project this base belongs to.
        pub project_id: ProjectId,
        /// The workspace fingerprint this base is warm for.
        pub ws_fingerprint: WorkspaceFp,
        /// The target triple it was built on; a base is not warm on another platform.
        pub platform: Platform,
        /// The commit the base was built at.
        pub commit: CommitId,
        /// Where the base lives on this host.
        pub path: PathBuf,
        /// When the build finished.
        pub built_at: Timestamp,
        /// Last time a unit was materialised from it; the input to eviction.
        pub last_used: Timestamp,
        /// What built it. `None` for a base built before a base recorded this, which is
        /// the one thing a stale base cannot be asked about.
        pub provenance: Option<Provenance>,
    }
}

/// Frozen database templates: the state a per-unit database is created from.
pub mod db_template {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::fingerprint::SchemaFp;
    use crate::model::ids::{ProjectId, TemplateId};
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;

    string_newtype! {
        /// A database name Nodal created and may therefore drop.
        DbName, kind = "database name", shape = scalar::SQL_IDENTIFIER
    }

    /// A migrated and seeded database, frozen so that a new unit's database is a copy
    /// rather than a migrate-and-seed run.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct DbTemplate {
        /// Identity of the template.
        pub id: TemplateId,
        /// The project this template belongs to.
        pub project_id: ProjectId,
        /// The schema fingerprint this template is current for.
        pub schema_fingerprint: SchemaFp,
        /// The database that holds the frozen state.
        pub db_name: DbName,
        /// The template this one was built from by forward migrations, when it was not
        /// built from empty.
        pub parent_template_id: Option<TemplateId>,
        /// When the freeze completed.
        pub built_at: Timestamp,
    }
}

/// The environment: one materialisation of a unit on one host.
pub mod environment {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::db_template::DbName;
    use crate::model::fingerprint::{SchemaFp, WorkspaceFp};
    use crate::model::ids::{BaseId, EnvId, UnitId};
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;

    string_newtype! {
        /// The name of a host a unit can live on.
        HostName, kind = "host name", shape = scalar::TOKEN
    }

    const UNKNOWN_HOST: &str = "localhost";

    const HOST_NAME_MAX: usize = 256;

    impl HostName {
        /// What this machine is called, or [`UNKNOWN_HOST`] when it will not say.
        #[must_use]
        pub fn current() -> Self {
            let fallback = || {
                Self::parse(UNKNOWN_HOST).unwrap_or_else(|_| unreachable!("localhost is a token"))
            };
            read_host_name().and_then(|name| Self::parse(name).ok()).unwrap_or_else(fallback)
        }
    }

    #[cfg(unix)]
    fn read_host_name() -> Option<String> {
        let mut buffer = [0_u8; HOST_NAME_MAX];
        // SAFETY: `buffer` is a live array of `HOST_NAME_MAX` bytes and the length passed
        // is one less than that, so the terminator the call writes stays inside it and the
        // last byte, already zero, is never overwritten.
        let code = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) };
        if code != 0 {
            return None;
        }
        let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
        let name = core::str::from_utf8(&buffer[..end]).ok()?;
        Some(name.to_owned())
    }

    #[cfg(not(unix))]
    fn read_host_name() -> Option<String> {
        std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).ok()
    }

    string_newtype! {
        /// The name a recipe gives a port, for example `app` or `api`.
        PortName, kind = "port name", shape = scalar::TOKEN
    }

    /// Whether an environment exists on disk and whether anything is running in it.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum EnvState {
        /// Recorded but not materialised, or reclaimed.
        Absent,
        /// On disk, nothing running.
        Stopped,
        /// On disk with attributed processes.
        Running,
    }

    /// The ports allocated to an environment, by the name the recipe gave them.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(transparent)]
    pub struct Ports(pub BTreeMap<PortName, u16>);

    /// One home directory, its services and how current it is.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Environment {
        /// Identity of the environment.
        pub id: EnvId,
        /// The unit this is a materialisation of.
        pub unit_id: UnitId,
        /// Which materialisation of that unit this is, counting from one.
        pub attempt: u32,
        /// The home directory.
        pub home: PathBuf,
        /// False for a directory adopted in place, which Nodal did not create and will
        /// never remove.
        pub managed: bool,
        /// The base the home was cloned from, when it was cloned from one.
        pub base_id: Option<BaseId>,
        /// The workspace fingerprint actually installed here.
        pub ws_fp_materialized: Option<WorkspaceFp>,
        /// The schema fingerprint actually present in the database here.
        pub schema_fp_materialized: Option<SchemaFp>,
        /// The host that holds the writable copy.
        pub host: HostName,
        /// The per-unit database, when the stack has one.
        pub db_name: Option<DbName>,
        /// Ports allocated from the project's block.
        pub ports: Ports,
        /// A port the project pins and only one environment may hold at a time.
        pub fixed_port: Option<u16>,
        /// Whether the home exists and whether anything runs in it.
        pub state: EnvState,
        /// When the environment was created.
        pub created_at: Timestamp,
        /// Last observed activity in it.
        pub last_active: Timestamp,
    }
}

/// The event log: what happened in a unit, and whether Nodal saw it or was told it.
pub mod event {
    use std::collections::BTreeMap;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::actor::Actor;
    use crate::model::ids::{EnvId, EventId, UnitId};
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;

    string_newtype! {
        /// A name for one of an event's references, for example `commit` or `file`.
        RefName, kind = "reference name", shape = scalar::TOKEN
    }

    string_newtype! {
        /// A pointer to raw output kept outside the event, such as a log file path.
        RawRef, kind = "raw reference", shape = scalar::LINE
    }

    /// What kind of thing happened.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum EventKind {
        /// An actor attached to an environment.
        Attached,
        /// An actor detached.
        Detached,
        /// A command was run.
        Command,
        /// A commit was made.
        Commit,
        /// A test run reported a result.
        TestResult,
        /// Something failed.
        Failure,
        /// A file was written.
        FileTouched,
        /// Something was learned about the code.
        Finding,
        /// A choice was made and should be inherited by whoever continues.
        Decision,
        /// Something is blocking and needs an answer.
        Question,
        /// A handoff note to the next actor.
        Handoff,
        /// A sync ran, with its outcomes.
        Sync,
        /// A free note.
        Note,
        /// A destructive operation decided, and this is what it decided on. Written by an
        /// executed reclaim and by nothing else: a `--check` is a reading and writes nothing.
        Verdict,
    }

    /// How the event is known. V1 has two tiers and no more: Nodal watched it happen, or
    /// somebody said so.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum Epistemic {
        /// Captured by Nodal from a shim, a hook or the Git state.
        Observed,
        /// Declared by a person or an agent.
        Stated,
    }

    /// One entry in a unit's log.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Event {
        /// Identity of the event; sorting by it sorts by time.
        pub id: EventId,
        /// The unit the event belongs to.
        pub unit: UnitId,
        /// The environment it happened in, when it happened in one.
        pub environment: Option<EnvId>,
        /// When it happened.
        pub ts: Timestamp,
        /// Who or what it happened by.
        pub actor: Actor,
        /// What kind of thing happened.
        pub kind: EventKind,
        /// Whether Nodal observed it or was told.
        pub epistemic: Epistemic,
        /// The event in words, for the compiled context.
        pub body: String,
        /// Named references the event points at: commits, files, ports, exit codes.
        pub refs: BTreeMap<RefName, String>,
        /// Where the raw output lives, when it was too large to keep inline.
        pub raw_ref: Option<RawRef>,
    }
}

/// Fingerprint value types. Computation lives in the `fingerprint` module.
pub mod fingerprint {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::scalar::{self, string_newtype};

    string_newtype! {
        /// A content digest, lowercase hex. The algorithm is the fingerprint module's
        /// choice; the model only fixes the form.
        Digest, kind = "digest", shape = scalar::DIGEST
    }

    string_newtype! {
        /// A target triple, for example `aarch64-apple-darwin`. Part of the workspace
        /// fingerprint, because a base built on one platform is not warm on another.
        Platform, kind = "platform triple", shape = scalar::TOKEN
    }

    /// The key a warm base is stored under.
    #[derive(
        Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(transparent)]
    pub struct WorkspaceFp(pub Digest);

    /// The key a database template is stored under.
    #[derive(
        Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(transparent)]
    pub struct SchemaFp(pub Digest);

    /// The parts a workspace or schema fingerprint is composed of. A sync plans one step
    /// per part that moved, which is why the parts are named rather than folded away.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum FingerprintPart {
        /// Language and tool version pins.
        Toolchain,
        /// Lockfiles, package manifests and the package manager's configuration.
        Dependencies,
        /// Migrations, database configuration and seed.
        Schema,
        /// Container and service definitions.
        Services,
        /// The recipe and the files it is inferred from: `nodal.toml`, the monorepo task
        /// graph, the declared environment file. Named separately from `Dependencies`
        /// because it is close to static where dependencies move every few weeks, so a
        /// sync that reports "the recipe moved" means something quite different.
        Recipe,
        /// Recipe-generated environment values.
        Generated,
        /// The names (never the values) of secrets the recipe requires.
        Secrets,
    }

    /// One named part of a fingerprint, so a diff can say what moved.
    #[derive(
        Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    pub struct SubFp {
        /// Which part this digest covers.
        pub part: FingerprintPart,
        /// The digest of that part's inputs.
        pub digest: Digest,
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::expect_used, reason = "tests fail by panicking")]

        use super::{Digest, FingerprintPart, Platform, SubFp};

        #[test]
        fn digests_reject_uppercase_and_empty() {
            assert!(Digest::parse("deadbeef").is_ok());
            assert!(Digest::parse("DEADBEEF").is_err());
            assert!(Digest::parse("").is_err());
        }

        #[test]
        fn platform_rejects_whitespace() {
            assert!(Platform::parse("x86_64-unknown-linux-gnu").is_ok());
            assert!(Platform::parse("two words").is_err());
        }

        #[test]
        fn parts_name_themselves_in_json() {
            let sub = SubFp {
                part: FingerprintPart::Dependencies,
                digest: Digest::parse("0f").expect("valid digest"),
            };
            let json = serde_json::to_string(&sub).expect("serialises");
            assert_eq!(json, r#"{"part":"dependencies","digest":"0f"}"#);
        }
    }
}

/// Identifier newtypes.
pub mod ids {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use ulid::Ulid;

    use crate::model::scalar;

    /// Define a ULID-backed identifier newtype.
    macro_rules! ulid_newtype {
        ($(#[$meta:meta])* $name:ident, kind = $kind:literal) => {
            $(#[$meta])*
            #[derive(
                Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
                Serialize, Deserialize, JsonSchema,
            )]
            #[serde(try_from = "String", into = "String")]
            #[schemars(
                with = "String",
                extend("pattern" = scalar::ULID.pattern, "maxLength" = scalar::ULID.max_len)
            )]
            pub struct $name(Ulid);

            impl $name {
                #[doc = concat!("What this value is called when it is rejected: `", $kind, "`.")]
                pub const KIND: &'static str = $kind;

                #[doc = concat!("Parse a canonical ULID into a [`", stringify!($name), "`].")]
                /// # Errors
                /// [`crate::Error::InvalidValue`] if the text is not a canonical ULID.
                pub fn parse(value: impl AsRef<str>) -> crate::Result<Self> {
                    let value = value.as_ref();
                    let invalid = || crate::Error::InvalidValue { kind: $kind, value: value.to_owned() };
                    if !scalar::ULID.accepts(value) {
                        return Err(invalid());
                    }
                    Ulid::from_string(value).map(Self).map_err(|_| invalid())
                }

                #[doc = concat!("Wrap an existing [`Ulid`] as a [`", stringify!($name), "`].")]
                #[must_use]
                pub const fn from_ulid(value: Ulid) -> Self {
                    Self(value)
                }

                /// The underlying ULID, for time extraction and ordering.
                #[must_use]
                pub const fn as_ulid(self) -> Ulid {
                    self.0
                }
            }

            impl core::fmt::Display for $name {
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    write!(f, "{}", self.0)
                }
            }

            impl core::str::FromStr for $name {
                type Err = crate::Error;
                fn from_str(value: &str) -> crate::Result<Self> {
                    Self::parse(value)
                }
            }

            impl TryFrom<String> for $name {
                type Error = crate::Error;
                fn try_from(value: String) -> crate::Result<Self> {
                    Self::parse(value)
                }
            }

            impl From<$name> for String {
                fn from(value: $name) -> Self {
                    value.0.to_string()
                }
            }
        };
    }

    ulid_newtype! {
        /// Identifies a project: one Git repository Nodal manages units for.
        ProjectId, kind = "project id"
    }

    ulid_newtype! {
        /// Identifies a warm base: the substrate a unit's home is cloned from.
        BaseId, kind = "base id"
    }

    ulid_newtype! {
        /// Identifies a frozen database template.
        TemplateId, kind = "template id"
    }

    ulid_newtype! {
        /// Identifies a `WorkUnit`. Stable for the life of the work, across machines.
        UnitId, kind = "unit id"
    }

    ulid_newtype! {
        /// Identifies one materialisation of a unit. A unit re-materialised after reclaim
        /// gets a new environment, not a new unit.
        EnvId, kind = "environment id"
    }

    ulid_newtype! {
        /// Identifies one attachment of an actor to an environment.
        SessionId, kind = "session id"
    }

    ulid_newtype! {
        /// Identifies one event in the log. Sorting by id sorts by time.
        EventId, kind = "event id"
    }

    ulid_newtype! {
        /// Identifies one run of a lifecycle operation, as the journal records it. A
        /// retried operation is a new run and gets a new identifier.
        OperationId, kind = "operation id"
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::expect_used, reason = "tests fail by panicking")]

        use super::{EnvId, UnitId};

        const SAMPLE: &str = "01J8Z6H0000000000000000000";

        #[test]
        fn round_trips_through_text() {
            let id = UnitId::parse(SAMPLE).expect("sample is a valid ulid");
            assert_eq!(id.to_string(), SAMPLE);
            assert_eq!(UnitId::parse(id.to_string()).expect("re-parses"), id);
        }

        #[test]
        fn rejects_non_ulid_text() {
            let error = UnitId::parse("not-a-ulid").expect_err("must be rejected");
            assert!(error.to_string().contains("unit id"), "{error}");
            assert!(EnvId::parse("").is_err());
        }

        #[test]
        fn only_the_canonical_form_is_accepted() {
            for rejected in [
                "01j8z6h0000000000000000000",
                "ZZZZZZZZZZZZZZZZZZZZZZZZZZ",
                "01I8Z6H0000000000000000000",
                " 01J8Z6H000000000000000000",
            ] {
                assert!(
                    UnitId::parse(rejected).is_err(),
                    "{rejected:?} is not canonical and must not be decoded"
                );
            }
        }

        #[test]
        fn what_the_pattern_accepts_is_what_parse_accepts() {
            assert!(UnitId::parse(SAMPLE).is_ok());
            let overflowed = UnitId::parse("8ZZZZZZZZZZZZZZZZZZZZZZZZZ");
            assert!(overflowed.is_err(), "a value past the 128-bit range must not wrap");
        }

        #[test]
        fn ids_of_different_tables_are_distinct_types() {
            let unit = UnitId::parse(SAMPLE).expect("sample is a valid ulid");
            let env = EnvId::from_ulid(unit.as_ulid());
            assert_eq!(unit.to_string(), env.to_string());
        }
    }
}

/// Leases: a resource only one environment may hold at a time.
pub mod lease {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::ids::EnvId;
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;

    string_newtype! {
        /// What is being held, as `kind:value`, for example `port:5432` or `device:usb0`.
        ResourceKey, kind = "resource key", shape = scalar::TOKEN
    }

    /// A claim on a singular resource. It expires so that a crashed session cannot hold a
    /// fixed port forever.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Lease {
        /// The resource being held.
        pub resource: ResourceKey,
        /// The environment holding it.
        pub environment_id: EnvId,
        /// When the claim lapses unless renewed.
        pub expires_at: Timestamp,
    }
}

/// Locks: who may write a unit, and from when.
pub mod lock {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::actor::Actor;
    use crate::model::environment::HostName;
    use crate::model::ids::UnitId;
    use crate::model::timestamp::Timestamp;

    /// Hours a lock survives with nothing entering the home, when a recipe does not say.
    pub const DEFAULT_IDLE_HOURS: u32 = 8;

    /// The process a hold was taken by: its identifier, and when that identifier began.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Holding {
        /// The identifier the process carried.
        pub pid: u32,
        /// When it started, `None` on a host that would not date it. A process of another
        /// account on macOS is found and not dated.
        pub started_at: Option<Timestamp>,
    }

    /// The single-writer claim on a unit.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Lock {
        /// The unit being held.
        pub unit_id: UnitId,
        /// The host that holds the write.
        pub host: HostName,
        /// Who holds it. `None` for a row written before locks carried an actor: such a row
        /// names a host and holds no actor, and the next entry rewrites it.
        pub actor: Option<Actor>,
        /// The process that took the hold, pinned to the instant it started.
        pub process: Option<Holding>,
        /// The POSIX session that process was in: the lineage the hold belongs to.
        pub session: Option<u32>,
        /// When the hold began, which a hand-off resets.
        pub taken_at: Timestamp,
        /// When an entry last touched the home.
        pub refreshed_at: Timestamp,
        /// When the claim lapses unless renewed.
        pub expires_at: Timestamp,
    }

    impl Lock {
        /// The identifier of the process the hold was taken by, `None` when it records none.
        #[must_use]
        pub const fn pid(&self) -> Option<u32> {
            match &self.process {
                Some(held) => Some(held.pid),
                None => None,
            }
        }

        /// Whether the lock has lapsed at `now`, by either clock.
        #[must_use]
        pub fn has_lapsed(&self, now: Timestamp, idle_hours: u32) -> bool {
            now >= self.expires_at || now.unix_seconds() >= self.idle_deadline(idle_hours)
        }

        /// The instant the idle window runs out, in seconds since the epoch.
        #[must_use]
        pub fn idle_deadline(&self, idle_hours: u32) -> i64 {
            let window = i64::from(idle_hours).saturating_mul(3_600);
            self.refreshed_at.unix_seconds().saturating_add(window)
        }

        /// Whether anybody holds this lock at `now`.
        #[must_use]
        pub fn holds_anyone(&self, now: Timestamp, idle_hours: u32) -> bool {
            self.actor.is_some() && !self.has_lapsed(now, idle_hours)
        }

        /// Whether `actor` on `host` is the one holding this lock.
        #[must_use]
        pub fn is_held_by(&self, actor: &Actor, host: &HostName) -> bool {
            &self.host == host && self.actor.as_ref() == Some(actor)
        }

        /// Whether the hold was taken from the lineage `session` names.
        #[must_use]
        pub fn was_taken_from(&self, session: Option<u32>) -> bool {
            matches!((self.session, session), (Some(recorded), Some(asking)) if recorded == asking)
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{Holding, Lock};
        use crate::model::{Actor, ActorKind, ActorName, HostName, Timestamp, UnitId};

        fn actor(name: &str) -> Actor {
            Actor { kind: ActorKind::Human, name: ActorName::parse(name).unwrap() }
        }

        fn lock(taken: i64, refreshed: i64, until: i64) -> Lock {
            Lock {
                unit_id: "01J9X2K4Q7QW8QG4M2N5B3T6HP".parse::<UnitId>().unwrap(),
                host: HostName::parse("laptop").unwrap(),
                actor: Some(actor("ada")),
                process: Some(Holding {
                    pid: 4_120,
                    started_at: Timestamp::from_unix_seconds(0).ok(),
                }),
                session: Some(4_100),
                taken_at: Timestamp::from_unix_seconds(taken).unwrap(),
                refreshed_at: Timestamp::from_unix_seconds(refreshed).unwrap(),
                expires_at: Timestamp::from_unix_seconds(until).unwrap(),
            }
        }

        fn at(seconds: i64) -> Timestamp {
            Timestamp::from_unix_seconds(seconds).unwrap()
        }

        #[test]
        fn the_idle_window_runs_from_the_last_entry_and_not_from_the_first() {
            let held = lock(0, 28_800, 1_000_000);
            assert!(!held.has_lapsed(at(57_599), 8), "the window ran from the first entry");
            assert!(held.has_lapsed(at(57_600), 8), "the window did not run out");
        }

        #[test]
        fn the_absolute_expiry_releases_a_hold_the_idle_window_would_keep() {
            let held = lock(0, 100, 200);
            assert!(held.has_lapsed(at(200), 8), "the absolute expiry did not release the hold");
        }

        #[test]
        fn a_hold_is_one_actor_on_one_host() {
            let held = lock(0, 0, 1_000_000);
            let laptop = HostName::parse("laptop").unwrap();
            let desktop = HostName::parse("desktop").unwrap();
            assert!(held.is_held_by(&actor("ada"), &laptop));
            assert!(!held.is_held_by(&actor("bo"), &laptop), "a second actor matched the hold");
            assert!(
                !held.is_held_by(&actor("ada"), &desktop),
                "the same name on a second host matched"
            );
        }

        #[test]
        fn a_hold_is_matched_by_the_session_it_was_taken_from() {
            let held = lock(0, 0, 1_000_000);
            assert!(held.was_taken_from(Some(4_100)), "the recorded session did not match itself");
            assert!(!held.was_taken_from(Some(4_101)), "a second session of one actor matched");
        }

        #[test]
        fn an_unstated_lineage_matches_nobody_on_either_side() {
            let held = lock(0, 0, 1_000_000);
            assert!(!held.was_taken_from(None), "a process that stated no session matched");
            let unstated = Lock { session: None, ..lock(0, 0, 1_000_000) };
            assert!(!unstated.was_taken_from(Some(4_100)), "a row that stated no session matched");
            assert!(!unstated.was_taken_from(None), "two absences matched each other");
        }

        #[test]
        fn a_row_that_records_no_actor_holds_nobody() {
            let held = Lock { actor: None, ..lock(0, 0, 1_000_000) };
            assert!(!held.holds_anyone(at(1), 8), "a row with no actor held the unit");
            assert!(lock(0, 0, 1_000_000).holds_anyone(at(1), 8), "a live hold held nobody");
        }

        #[test]
        fn the_widest_window_a_recipe_can_ask_for_does_not_wrap_the_deadline() {
            let held = lock(0, 0, 1_000_000);
            assert!(held.idle_deadline(u32::MAX) > 0, "the deadline wrapped into the past");
            assert!(!held.has_lapsed(at(999_999), u32::MAX), "the widest window lapsed at once");
            assert!(
                held.has_lapsed(at(1_000_000), u32::MAX),
                "the absolute expiry was not consulted"
            );
        }
    }
}

/// The manifest: what `.nodal/manifest.toml` says about a unit's home.
pub mod manifest {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::environment::HostName;
    use crate::model::ids::{EnvId, UnitId};
    use crate::model::project::ProjectName;
    use crate::model::recipe::EnvName;
    use crate::model::timestamp::Timestamp;
    use crate::model::unit::Slug;
    use crate::model::version::Version;

    /// Who supplied an environment variable's value.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum Origin {
        /// Nodal itself: the `NODAL_*` variables that say which unit this is.
        Identity,
        /// A value the unit minted for its own services: a port, a URL, a database role.
        Generated,
        /// The per-machine file, `~/.nodal/secrets.env`.
        Machine,
        /// Nodal itself, for a name under `env.generated` that no adapter answered.
        StandIn,
    }

    /// Why a declared name has no value.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum Want {
        /// The recipe declares it under `env.generated` and no service produced it.
        Generated,
        /// The recipe declares it under `env.secrets` and no secret source has it.
        Secret,
        /// The recipe declares it under `env.required_local` and no source has it.
        RequiredLocal,
    }

    /// A declared name that activation could not fill.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
    pub struct Missing {
        /// The name nothing answered.
        pub name: EnvName,
        /// Which list of the recipe declares it.
        pub want: Want,
    }

    /// `.nodal/manifest.toml`: what this home is, and which names it was activated with.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Manifest {
        /// The unit this home is a materialisation of.
        pub unit: UnitId,
        /// The materialisation itself.
        pub environment: EnvId,
        /// The unit's CLI handle.
        pub slug: Slug,
        /// The project the unit belongs to.
        pub project: ProjectName,
        /// The host that holds this copy.
        pub host: HostName,
        /// The home directory this file sits in.
        pub home: PathBuf,
        /// When the file was written.
        pub written_at: Timestamp,
        /// The version of the Nodal that made this home.
        #[serde(default = "Version::before_this_was_recorded")]
        pub binary_version: Version,
        /// Every name `.nodal/env` assigns, and who supplied it. Names only.
        pub env: BTreeMap<EnvName, Origin>,
        /// Every declared name nothing answered.
        pub missing: Vec<Missing>,
    }
}

/// Why a unit of work needs a person, ranked.
pub mod needs {
    use serde::{Deserialize, Serialize};

    /// Why a unit needs a person, most actionable first.
    #[derive(
        Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum Needs {
        /// Work that may exist only here: uncommitted paths, or commits nothing else holds.
        UniqueLoss,
        /// Something Nodal did not start is standing in the home, so the home cannot move.
        BlockingRuntime,
        /// Nothing on this machine read the remote, so what it has is not known.
        UnknownEvidence,
        /// Merging would conflict, or the base has moved a long way under the branch.
        Diverged,
        /// The work is done, or is out for review, and the unit is a person's to end.
        Review,
        /// Nothing.
        #[default]
        Nothing,
    }

    impl Needs {
        /// The word a report prints for it.
        #[must_use]
        pub const fn label(self) -> &'static str {
            match self {
                Self::UniqueLoss => "unique loss",
                Self::BlockingRuntime => "blocked",
                Self::UnknownEvidence => "unknown",
                Self::Diverged => "diverged",
                Self::Review => "review",
                Self::Nothing => "nothing",
            }
        }

        /// Whether a reclaim refuses rather than going ahead for this reason.
        #[must_use]
        pub const fn refuses(self) -> bool {
            matches!(self, Self::UniqueLoss | Self::BlockingRuntime | Self::UnknownEvidence)
        }
    }
}

/// How far a run of an operation got.
pub mod operation {
    use serde::{Deserialize, Serialize};

    /// How far an operation got.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum State {
        /// Started, and not yet finished by the process that started it.
        Running,
        /// Finished: every step applied and the registry write committed.
        Committed,
        /// Undone: nothing it did is left.
        RolledBack,
        /// An undo failed. Something it did is still out there, and every invocation says
        /// so until a person deals with it.
        Failed,
    }
}

/// The two rows the port allocator keeps: a project's block, and a port held in it.
pub mod port {
    use std::ops::RangeInclusive;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::environment::PortName;
    use crate::model::ids::{EnvId, ProjectId};

    /// The range of ports one project hands out from.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    pub struct PortBlock {
        /// The project the block belongs to.
        pub project_id: ProjectId,
        /// The lowest port in the block.
        pub first: u16,
        /// The highest port in the block.
        pub last: u16,
    }

    impl PortBlock {
        /// Whether `port` is in this block.
        #[must_use]
        pub const fn contains(&self, port: u16) -> bool {
            self.first <= port && port <= self.last
        }

        /// Every port in the block, lowest first.
        #[must_use]
        pub fn ports(self) -> RangeInclusive<u16> {
            self.first..=self.last
        }
    }

    /// One port an environment holds, under the name the recipe gave it.
    #[derive(
        Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    pub struct PortAllocation {
        /// The port itself.
        pub port: u16,
        /// The project whose block the port came from.
        pub project_id: ProjectId,
        /// The environment that holds it.
        pub environment_id: EnvId,
        /// What the recipe calls this port, for example `app`.
        pub name: PortName,
    }
}

/// The project: one Git repository Nodal manages units for.
pub mod project {
    use std::path::PathBuf;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::fingerprint::Digest;
    use crate::model::ids::ProjectId;
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;

    string_newtype! {
        /// A project's display name, taken from its directory or its remote.
        ProjectName, kind = "project name", shape = scalar::LINE
    }

    string_newtype! {
        /// What repository a project is, in the one spelling every clone of it agrees on.
        RemoteUrl, kind = "remote url", shape = scalar::LINE
    }

    /// A repository Nodal knows about, and the recipe it was last read with.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Project {
        /// Identity of the project.
        pub id: ProjectId,
        /// Absolute path of the repository root on this host.
        pub root: PathBuf,
        /// Which repository this is, when it has a remote called `origin`.
        pub remote_url: Option<RemoteUrl>,
        /// Display name; the handle a user sees in `nodal ls`.
        pub name: ProjectName,
        /// Digest of the effective recipe, so a changed `nodal.toml` is visible without
        /// re-reading the file.
        pub recipe_hash: Digest,
        /// When Nodal first saw this project.
        pub created_at: Timestamp,
    }
}

/// Whether a working copy is ready to be worked in, and which part of it is not.
pub mod readiness {
    use std::fmt;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    /// A part of a working copy that a tool has to have made.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum Part {
        /// What the package managers install.
        Dependencies,
        /// What the project's build command produces.
        Build,
    }

    impl fmt::Display for Part {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str(match self {
                Self::Dependencies => "dependencies",
                Self::Build => "build",
            })
        }
    }

    /// What is known about one part.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case", tag = "state")]
    pub enum State {
        /// A file in the tree proves the part is there.
        Ready,
        /// A file that should be there is not, or nothing the recipe names would put it
        /// there.
        Cold {
            /// What is missing, and which tool would make it, or that no tool would.
            why: String,
        },
        /// Nothing in the tree can answer, and nothing here will run a tool to find out.
        Unknown {
            /// Why the tree cannot answer.
            why: String,
        },
    }

    impl State {
        /// Whether a file proves this part is there.
        #[must_use]
        pub const fn is_ready(&self) -> bool {
            matches!(self, Self::Ready)
        }

        /// The reason, for the states that carry one.
        #[must_use]
        pub fn why(&self) -> Option<&str> {
            match self {
                Self::Ready => None,
                Self::Cold { why } | Self::Unknown { why } => Some(why),
            }
        }

        /// The more serious of two answers about one part.
        #[must_use]
        pub fn worse(self, other: Self) -> Self {
            if self.rank() >= other.rank() { self } else { other }
        }

        const fn rank(&self) -> u8 {
            match self {
                Self::Ready => 0,
                Self::Unknown { .. } => 1,
                Self::Cold { .. } => 2,
            }
        }
    }

    /// Both parts of one working copy.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Readiness {
        /// What the package managers were to install.
        pub dependencies: State,
        /// What the build command was to produce.
        pub build: State,
    }

    impl Readiness {
        /// Each part with its state, in the order a person reads them.
        #[must_use]
        pub fn parts(&self) -> [(Part, &State); 2] {
            [(Part::Dependencies, &self.dependencies), (Part::Build, &self.build)]
        }

        /// Whether a file proves every part is there.
        #[must_use]
        pub fn is_ready(&self) -> bool {
            self.dependencies.is_ready() && self.build.is_ready()
        }

        /// Every part a file proves is missing. These are the lines a report writes.
        #[must_use]
        pub fn cold(&self) -> Vec<(Part, &str)> {
            self.parts()
                .into_iter()
                .filter_map(|(part, state)| match state {
                    State::Cold { why } => Some((part, why.as_str())),
                    _ => None,
                })
                .collect()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Part, Readiness, State};

        fn cold() -> State {
            State::Cold { why: String::from("node_modules is not there") }
        }

        fn unknown() -> State {
            State::Unknown { why: String::from("cargo keeps its cache outside the tree") }
        }

        #[test]
        fn the_least_ready_answer_is_the_one_a_part_reports() {
            assert_eq!(State::Ready.worse(unknown()), unknown());
            assert_eq!(unknown().worse(cold()), cold());
            assert_eq!(cold().worse(State::Ready), cold());
            assert_eq!(State::Ready.worse(State::Ready), State::Ready);
        }

        #[test]
        fn a_report_names_only_the_parts_a_file_proves_are_missing() {
            let readiness = Readiness { dependencies: cold(), build: unknown() };
            assert!(!readiness.is_ready());
            assert_eq!(readiness.cold().len(), 1, "unknown is not a missing part");
            assert_eq!(readiness.cold()[0].0, Part::Dependencies);

            let ready = Readiness { dependencies: State::Ready, build: State::Ready };
            assert!(ready.is_ready());
            assert_eq!(ready.cold(), []);
        }

        #[test]
        fn an_unknown_part_is_not_ready_and_carries_its_reason() {
            let readiness = Readiness { dependencies: unknown(), build: State::Ready };
            assert!(!readiness.is_ready());
            assert!(
                readiness.dependencies.why().is_some_and(|why| why.contains("outside the tree"))
            );
            assert_eq!(State::Ready.why(), None);
        }
    }
}

/// What a verdict rests on: the positive record of what was read, beside the verdict
/// itself.
pub mod reading {
    use std::path::PathBuf;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    /// Everything one verdict was taken from, beside the readings the kernel names itself.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Reading {
        /// The object stores a copy of a commit was looked for in, and what each said.
        pub stores: Vec<Store>,
        /// What was walked inside the home itself.
        pub refs: Refs,
        /// What was not read, and why. Never a failure; the reasons are as often "nothing
        /// asked for it" as "it would not answer".
        pub not_checked: Vec<Unchecked>,
    }

    impl Reading {
        /// The one line a report leads with: how much of what was asked for came back.
        #[must_use]
        pub fn summary(&self) -> String {
            let answered =
                self.stores.iter().filter(|store| store.answered == Answered::Yes).count();
            format!(
                "{answered}/{} stores answered, {} refs walked",
                self.stores.len(),
                self.refs.walked.len()
            )
        }
    }

    /// One repository a copy of a commit was looked for in.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Store {
        /// Where it is.
        pub path: PathBuf,
        /// What it is to this home.
        pub role: Role,
        /// What it said.
        pub answered: Answered,
        /// Why, for an answer that needs one.
        pub why: Option<String>,
    }

    /// What a store is to the home being read.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum Role {
        /// The project's own checkout.
        Checkout,
        /// Another repository found on this disk beside it.
        Sibling,
    }

    /// Whether a store answered the question it was asked.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum Answered {
        /// It was asked and it answered.
        Yes,
        /// It was asked and it did not answer: not a repository, unreadable, or its own
        /// reading failed. A store that does not answer holds nothing, which is the strict
        /// direction.
        No,
        /// It was not asked.
        NotAsked,
    }

    /// What was walked inside the home.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Refs {
        /// The refs the assessed set of commits was taken from.
        pub walked: Vec<String>,
        /// How many commits that came to.
        pub commits: usize,
        /// The refs that were not walked, named rather than left out, because a commit on one
        /// of them is work this verdict says nothing about.
        pub not_walked: Vec<String>,
    }

    /// One reading that was not made, and why.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Unchecked {
        /// What was not read.
        pub what: String,
        /// Why not, in one line a person can act on.
        pub why: String,
    }

    impl Unchecked {
        /// One reading that was not made.
        pub fn new(what: impl Into<String>, why: impl Into<String>) -> Self {
            Self { what: what.into(), why: why.into() }
        }
    }
}

/// Sessions: one attachment of an actor to an environment.
pub mod session {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::actor::Actor;
    use crate::model::ids::{EnvId, SessionId};
    use crate::model::timestamp::Timestamp;

    /// One shell, agent or editor attached to a home directory. Sessions are what makes
    /// "who is in this unit right now" answerable without guessing from processes.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Session {
        /// Identity of the session.
        pub id: SessionId,
        /// The environment the actor attached to.
        pub environment_id: EnvId,
        /// Who attached.
        pub actor: Actor,
        /// Process id on the session's host, for attribution and idle detection.
        pub pid: Option<u32>,
        /// Process group id on the session's host, for a session that is a tether. It is
        /// absent for every session that a process scan derived.
        pub pgid: Option<u32>,
        /// When the actor attached.
        pub started_at: Timestamp,
        /// When it detached; absent while the session is open.
        pub ended_at: Option<Timestamp>,
    }
}

/// The one instant type the model uses.
pub mod timestamp {
    use schemars::JsonSchema;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use time::OffsetDateTime;
    use time::format_description::well_known::Rfc3339;

    /// A UTC instant, serialised as an RFC 3339 string.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, JsonSchema)]
    #[schemars(with = "String", extend("format" = "date-time"))]
    pub struct Timestamp(OffsetDateTime);

    impl Timestamp {
        /// The current instant. Reading the clock is the only ambient value the model
        /// takes; it touches nothing on the machine.
        #[must_use]
        pub fn now() -> Self {
            Self(OffsetDateTime::now_utc())
        }

        /// Parse an RFC 3339 timestamp.
        ///
        /// # Errors
        /// [`crate::Error::InvalidValue`] if the text is not RFC 3339.
        pub fn parse(value: &str) -> crate::Result<Self> {
            OffsetDateTime::parse(value, &Rfc3339)
                .map(|at| Self(at.to_offset(time::UtcOffset::UTC)))
                .map_err(|_| crate::Error::InvalidValue {
                    kind: "timestamp",
                    value: value.to_owned(),
                })
        }

        /// Build from an offset date-time, normalised to UTC.
        #[must_use]
        pub fn from_offset_date_time(value: OffsetDateTime) -> Self {
            Self(value.to_offset(time::UtcOffset::UTC))
        }

        /// The instant as an offset date-time.
        #[must_use]
        pub const fn to_offset_date_time(self) -> OffsetDateTime {
            self.0
        }

        /// Whole seconds since the Unix epoch, the form the store keeps.
        #[must_use]
        pub const fn unix_seconds(self) -> i64 {
            self.0.unix_timestamp()
        }

        /// Build from whole seconds since the Unix epoch.
        ///
        /// # Errors
        /// [`crate::Error::InvalidValue`] if the count is outside the supported range.
        pub fn from_unix_seconds(seconds: i64) -> crate::Result<Self> {
            OffsetDateTime::from_unix_timestamp(seconds).map(Self).map_err(|_| {
                crate::Error::InvalidValue { kind: "unix timestamp", value: seconds.to_string() }
            })
        }
    }

    impl core::fmt::Display for Timestamp {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            match self.0.format(&Rfc3339) {
                Ok(text) => f.write_str(&text),
                Err(_) => Err(core::fmt::Error),
            }
        }
    }

    impl core::str::FromStr for Timestamp {
        type Err = crate::Error;
        fn from_str(value: &str) -> crate::Result<Self> {
            Self::parse(value)
        }
    }

    impl Serialize for Timestamp {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            time::serde::rfc3339::serialize(&self.0, serializer)
        }
    }

    impl<'de> Deserialize<'de> for Timestamp {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            time::serde::rfc3339::deserialize(deserializer).map(Self::from_offset_date_time)
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::expect_used, reason = "tests fail by panicking")]

        use super::Timestamp;

        #[test]
        fn parses_and_prints_rfc3339_utc() {
            let at = Timestamp::parse("2026-09-06T10:11:12Z").expect("valid rfc 3339");
            assert_eq!(at.to_string(), "2026-09-06T10:11:12Z");
            assert_eq!(at.unix_seconds(), 1_788_689_472);
        }

        #[test]
        fn offsets_are_normalised_to_utc() {
            let east = Timestamp::parse("2026-09-06T12:11:12+02:00").expect("valid rfc 3339");
            assert_eq!(east, Timestamp::parse("2026-09-06T10:11:12Z").expect("valid rfc 3339"));
        }

        #[test]
        fn rejects_other_formats() {
            assert!(Timestamp::parse("2026-09-06 10:11:12").is_err());
            assert!(Timestamp::parse("").is_err());
        }

        #[test]
        fn unix_seconds_round_trip() {
            let at = Timestamp::from_unix_seconds(1_788_689_472).expect("in range");
            assert_eq!(at.to_string(), "2026-09-06T10:11:12Z");
        }
    }
}

/// A home that has been reclaimed: where it went, and when `nodal gc` may remove it.
pub mod trash {
    use std::path::PathBuf;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::ids::{EnvId, ProjectId, UnitId};
    use crate::model::timestamp::Timestamp;
    use crate::model::unit::Slug;

    /// One repository outside a home that held a copy of the home's commits.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Outside {
        /// Where the repository is.
        pub repository: PathBuf,
        /// The refs there that reached those commits, as that repository spells them. A
        /// sample of at most ten, in the order Git listed them.
        pub references: Vec<String>,
        /// How many of the home's commits it covered. Exact.
        pub commits: usize,
    }

    impl Outside {
        /// The repository and its refs as one clause, for the line a report prints.
        #[must_use]
        pub fn describe(&self) -> String {
            if self.references.is_empty() {
                return self.repository.display().to_string();
            }
            format!("{} ({})", self.repository.display(), self.references.join(", "))
        }
    }

    /// What a reclaim's uniqueness check decided about the home it trashed.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum Rested {
        /// The row says nothing, which is what a row an older Nodal wrote says. `gc` reads
        /// the home again and believes only what that reading shows it.
        #[default]
        Unrecorded,
        /// The check found nothing that existed only in the home. `copies` names the
        /// repositories and refs that held the commits it did not refuse over.
        Safe {
            /// What held them, one entry per repository.
            copies: Vec<Outside>,
        },
        /// The check found work that existed only in the home and `--force` went on. The
        /// person looked and said so, so the retention running out removes the directory
        /// as it always did.
        Forced,
    }

    impl Rested {
        /// Whether `gc` must read the home again before the retention may remove it.
        #[must_use]
        pub const fn re_asks(&self) -> bool {
            !matches!(self, Self::Forced)
        }

        /// What the verdict rested on, which is nothing for the other two answers.
        #[must_use]
        pub fn copies(&self) -> &[Outside] {
            match self {
                Self::Safe { copies } => copies,
                Self::Unrecorded | Self::Forced => &[],
            }
        }
    }

    /// One reclaimed home, kept until it expires.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Trashed {
        /// The materialisation whose home this was. One row per environment: an
        /// environment is reclaimed once.
        pub environment_id: EnvId,
        /// The unit it belonged to.
        pub unit_id: UnitId,
        /// The project that unit belongs to, so `gc` can sweep one project's trash.
        pub project_id: ProjectId,
        /// The unit's handle, kept here so a listing reads without a join to a unit row.
        pub slug: Slug,
        /// Where the home was while it was live.
        pub home: PathBuf,
        /// Where it is now.
        pub path: PathBuf,
        /// The ref a `--force` reclaim committed the work to, inside the trashed
        /// repository. `None` when the home was clean and nothing had to be preserved.
        pub snapshot: Option<String>,
        /// What the prune dropped from the copy on its way in: the build output and the
        /// installed dependencies the home was keeping warm, in bytes.
        #[serde(default)]
        pub pruned_bytes: u64,
        /// What the uniqueness check decided, and what it rested on.
        #[serde(default)]
        pub rested: Rested,
        /// When it was moved.
        pub trashed_at: Timestamp,
        /// The first instant `nodal gc` may remove it.
        pub expires_at: Timestamp,
    }

    impl Trashed {
        /// Whether `gc` may remove this now.
        #[must_use]
        pub fn has_expired(&self, now: Timestamp) -> bool {
            self.expires_at.unix_seconds() <= now.unix_seconds()
        }
    }

    /// The instant a retention of `days` from `at` runs out.
    #[must_use]
    pub fn expiry(at: Timestamp, days: u32) -> Timestamp {
        const DAY: i64 = 24 * 60 * 60;
        let seconds = i64::from(days).saturating_mul(DAY);
        Timestamp::from_unix_seconds(at.unix_seconds().saturating_add(seconds)).unwrap_or(at)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::PathBuf;

        use super::{Outside, Rested, expiry};
        use crate::model::Timestamp;

        fn held(references: &[&str]) -> Outside {
            Outside {
                repository: PathBuf::from("/w/project"),
                references: references.iter().map(|name| (*name).to_owned()).collect(),
                commits: 2,
            }
        }

        #[test]
        fn a_copy_names_the_repository_and_the_refs_in_it() {
            assert_eq!(
                held(&["refs/heads/topic", "refs/remotes/origin/topic"]).describe(),
                "/w/project (refs/heads/topic, refs/remotes/origin/topic)"
            );
        }

        #[test]
        fn a_copy_with_no_ref_read_names_the_repository_alone() {
            assert_eq!(held(&[]).describe(), "/w/project");
        }

        #[test]
        fn only_a_forced_reclaim_is_taken_without_asking_again() {
            assert!(!Rested::Forced.re_asks());
            assert!(Rested::Unrecorded.re_asks());
            assert!(Rested::Safe { copies: Vec::new() }.re_asks());
        }

        #[test]
        fn only_a_safe_verdict_names_what_it_rested_on() {
            assert_eq!(Rested::Safe { copies: vec![held(&[])] }.copies(), &[held(&[])]);
            assert_eq!(Rested::Forced.copies(), []);
            assert_eq!(Rested::Unrecorded.copies(), []);
        }

        fn at(text: &str) -> Timestamp {
            Timestamp::parse(text).unwrap()
        }

        #[test]
        fn a_retention_of_days_is_that_many_days_later() {
            let start = at("2026-09-07T09:00:00Z");
            assert_eq!(expiry(start, 14), at("2026-09-21T09:00:00Z"));
        }

        #[test]
        fn a_retention_of_nothing_expires_at_once() {
            let start = at("2026-09-07T09:00:00Z");
            assert_eq!(expiry(start, 0), start);
        }

        #[test]
        fn a_retention_no_clock_can_hold_is_a_long_time_rather_than_a_panic() {
            let start = at("2026-09-07T09:00:00Z");
            assert!(expiry(start, u32::MAX).unix_seconds() >= start.unix_seconds());
        }
    }
}

/// The `WorkUnit`: a branch with a home directory and a memory.
pub mod unit {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use crate::model::base::CommitId;
    use crate::model::event::Epistemic;
    use crate::model::ids::{ProjectId, UnitId};
    use crate::model::scalar::{self, string_newtype};
    use crate::model::timestamp::Timestamp;

    string_newtype! {
        /// The CLI handle for a unit, derived from its branch.
        Slug, kind = "slug", shape = scalar::SLUG
    }

    string_newtype! {
        /// A Git branch name.
        BranchName, kind = "branch name", shape = scalar::BRANCH
    }

    string_newtype! {
        /// What the unit is for, in one line, as the person or agent stated it.
        Objective, kind = "objective", shape = scalar::LINE
    }

    /// Where a unit is in its life. The branch, not the directory, is the identity a
    /// reviewer or another tool sees, so a unit outlives any one materialisation.
    #[derive(
        Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(rename_all = "snake_case")]
    pub enum UnitStatus {
        /// Being worked on; holds its branch against other units.
        Open,
        /// Pushed and waiting on review.
        Review,
        /// Merged; runtime may be stopped, the delta is still kept.
        Merged,
        /// Kept for the record only; nothing of it is running.
        Archived,
    }

    /// One PR-sized piece of work.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Unit {
        /// Identity of the unit; stable across machines and re-materialisations.
        pub id: UnitId,
        /// The project the unit belongs to.
        pub project_id: ProjectId,
        /// The CLI handle.
        pub slug: Slug,
        /// The intent, when there is one. Adoption may recover it later.
        pub objective: Option<Objective>,
        /// How the objective is known, when there is one: `stated` when a person or an
        /// agent said what the unit is for, `observed` when adoption recovered it from the
        /// records of the session that made the checkout. A recovered line is a reading of
        /// somebody's opening prompt, not a statement of intent, and a person deciding what
        /// to do with a unit three weeks later needs to be told which of the two they are
        /// reading.
        pub objective_epistemic: Option<Epistemic>,
        /// The branch this unit owns. Unique among open units, enforced by the registry.
        pub branch: BranchName,
        /// The branch the work started from, when it is known.
        pub parent_branch: Option<BranchName>,
        /// The commit the unit forked from, when it was recorded.
        pub base_commit: Option<CommitId>,
        /// Where the unit is in its life.
        pub status: UnitStatus,
        /// When the unit was created.
        pub created_at: Timestamp,
        /// When any of the above last changed.
        pub updated_at: Timestamp,
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::expect_used, reason = "tests fail by panicking")]

        use super::UnitStatus;

        #[test]
        fn status_is_snake_case_in_json() {
            let json = serde_json::to_string(&UnitStatus::Review).expect("serialises");
            assert_eq!(json, r#""review""#);
        }
    }
}

/// A program's version, as the program writes it.
pub mod version {
    use crate::model::scalar::{self, string_newtype};

    string_newtype! {
        /// A program's version: dot-separated numbers, with a pre-release or a build after
        /// them, as the program writes it.
        Version, kind = "version", shape = scalar::VERSION
    }

    impl Version {
        /// The version of the binary that is running.
        #[must_use]
        pub fn of_this_binary() -> Self {
            Self::parse(env!("CARGO_PKG_VERSION"))
                .unwrap_or_else(|_| Self::before_this_was_recorded())
        }

        /// What a record written before it carried a version reads as.
        #[must_use]
        pub fn before_this_was_recorded() -> Self {
            Self(String::from("0"))
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use super::Version;

        #[test]
        fn the_text_is_what_was_written() {
            for text in ["0.1.0", "1.2", "10.0.0-rc.1", "1.0.0+build.5"] {
                assert_eq!(Version::parse(text).unwrap().to_string(), text);
            }
        }

        #[test]
        fn a_value_that_is_not_a_version_is_refused_where_it_enters() {
            for text in ["", "pnpm@9", "1.2.3.4.5", "v1.2.3", "9999999999", "1..2"] {
                assert!(Version::parse(text).is_err(), "{text} was accepted");
            }
        }

        #[test]
        fn this_binary_has_a_readable_version() {
            assert_eq!(Version::of_this_binary().to_string(), env!("CARGO_PKG_VERSION"));
        }

        #[test]
        fn a_record_that_named_no_version_reads_as_one_no_release_is() {
            assert_eq!(Version::before_this_was_recorded().to_string(), "0");
            assert_ne!(Version::before_this_was_recorded(), Version::of_this_binary());
        }
    }
}
