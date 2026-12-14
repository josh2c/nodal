//! The domain model: plain data with `serde` and JSON schemas, and no IO.

mod records;
mod scalar;

pub mod recipe;
pub mod schema;

pub use crate::model::records::{
    actor, base, db_template, environment, event, fingerprint, ids, lease, lock, manifest, needs,
    operation, port, project, readiness, reading, session, timestamp, trash, unit, version,
};

pub use crate::model::actor::{Actor, ActorKind, ActorName};
pub use crate::model::base::{Base, CommitId};
pub use crate::model::db_template::{DbName, DbTemplate};
pub use crate::model::environment::{EnvState, Environment, HostName, PortName, Ports};
pub use crate::model::event::{Epistemic, Event, EventKind, RawRef, RefName};
pub use crate::model::fingerprint::{
    Digest, FingerprintPart, Platform, SchemaFp, SubFp, WorkspaceFp,
};
pub use crate::model::ids::{
    BaseId, EnvId, EventId, OperationId, ProjectId, SessionId, TemplateId, UnitId,
};
pub use crate::model::lease::{Lease, ResourceKey};
pub use crate::model::lock::{DEFAULT_IDLE_HOURS, Holding, Lock};
pub use crate::model::manifest::{Manifest, Missing, Origin, Want};
pub use crate::model::needs::Needs;
pub use crate::model::operation::State as OperationState;
pub use crate::model::port::{PortAllocation, PortBlock};
pub use crate::model::project::{Project, ProjectName, RemoteUrl};
pub use crate::model::readiness::{Part, Readiness, State as ReadinessState};
pub use crate::model::reading::{Answered, Reading, Refs, Role, Store, Unchecked};
pub use crate::model::recipe::{
    Backend, BaseSpec, CommandLine, Commands, DEFAULT_TRASH_RETENTION_DAYS, Db, DbKind, Env,
    EnvName, Hooks, LockPolicy, MigrationTool, PackageManager, Phase, Recipe, Reclaim, ServiceName,
    Services, Sync, TaskCache, ToolName, ToolVersion,
};
pub use crate::model::schema::{SCHEMA_VERSION, SchemaDoc};
pub use crate::model::session::Session;
pub use crate::model::timestamp::Timestamp;
pub use crate::model::trash::{Outside, Rested, Trashed, expiry};
pub use crate::model::unit::{BranchName, Objective, Slug, Unit, UnitStatus};
pub use crate::model::version::Version;
