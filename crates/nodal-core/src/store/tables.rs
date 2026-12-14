//! Statement-cached CRUD modules for all SQLite registry tables.

/// Rows of the `project` table.
pub mod projects {
    use std::path::Path;

    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{Digest, Project, ProjectId, ProjectName, RemoteUrl};
    use crate::store::row;

    const TABLE: &str = "project";

    /// Record a project.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, project: &Project) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO project (id, root, name, recipe_hash, created_at, remote_url) \
             VALUES (?, ?, ?, ?, ?, ?)",
            params![
                project.id.to_string(),
                row::path_of(&project.root)?,
                project.name.as_str(),
                project.recipe_hash.as_str(),
                project.created_at.unix_seconds(),
                project.remote_url.as_ref().map(RemoteUrl::as_str),
            ],
        )?;
        Ok(())
    }

    /// Fetch a project by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: ProjectId) -> Result<Option<Project>> {
        row::one(
            conn,
            "SELECT id, root, name, recipe_hash, created_at, remote_url FROM project WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// Fetch the project rooted at `root`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find_by_root(conn: &Connection, root: &Path) -> Result<Option<Project>> {
        row::one(
            conn,
            "SELECT id, root, name, recipe_hash, created_at, remote_url FROM project WHERE root = ?",
            params![row::path_of(root)?],
            decode,
        )
    }

    /// Fetch the project matching canonical `remote`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find_by_remote(conn: &Connection, remote: &RemoteUrl) -> Result<Option<Project>> {
        row::one(
            conn,
            "SELECT id, root, name, recipe_hash, created_at, remote_url FROM project WHERE remote_url = ?",
            params![remote.as_str()],
            decode,
        )
    }

    /// Populate `remote_url` when previously unset; returns `true` if updated.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn set_remote_url(conn: &Connection, id: ProjectId, remote: &RemoteUrl) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE project SET remote_url = ? WHERE id = ? AND remote_url IS NULL",
            params![remote.as_str(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// List every project, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list(conn: &Connection) -> Result<Vec<Project>> {
        row::many(
            conn,
            "SELECT id, root, name, recipe_hash, created_at, remote_url FROM project ORDER BY id",
            [],
            decode,
        )
    }

    /// Update a project's recipe digest; returns `true` if a row changed.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn update_recipe_hash(conn: &Connection, id: ProjectId, hash: &Digest) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE project SET recipe_hash = ? WHERE id = ?",
            params![hash.as_str(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    fn decode(row: &Row<'_>) -> Result<Project> {
        Ok(Project {
            id: row::scalar::<ProjectId>(row, TABLE, "id")?,
            root: row::path(row, TABLE, "root")?,
            name: row::scalar::<ProjectName>(row, TABLE, "name")?,
            recipe_hash: row::scalar::<Digest>(row, TABLE, "recipe_hash")?,
            created_at: row::stamp(row, TABLE, "created_at")?,
            remote_url: row::scalar_opt::<RemoteUrl>(row, TABLE, "remote_url")?,
        })
    }
}

/// Rows of the `unit` table.
pub mod units {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{
        BranchName, CommitId, Epistemic, Objective, ProjectId, Slug, Timestamp, Unit, UnitId,
        UnitStatus,
    };
    use crate::store::row;

    const TABLE: &str = "unit";

    /// Insert a new unit.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, unit: &Unit) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO unit (id, project_id, slug, objective, objective_epistemic, branch, \
             parent_branch, base_commit, status, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                unit.id.to_string(),
                unit.project_id.to_string(),
                unit.slug.as_str(),
                unit.objective.as_ref().map(Objective::as_str),
                epistemic_name(unit.objective_epistemic)?,
                unit.branch.as_str(),
                unit.parent_branch.as_ref().map(BranchName::as_str),
                unit.base_commit.as_ref().map(CommitId::as_str),
                row::name_of(&unit.status, "unit status")?,
                unit.created_at.unix_seconds(),
                unit.updated_at.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Fetch a unit by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: UnitId) -> Result<Option<Unit>> {
        row::one(
            conn,
            "SELECT id, project_id, slug, objective, objective_epistemic, branch, \
             parent_branch, base_commit, status, created_at, updated_at FROM unit WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// Fetch the active (or newest archived) unit matching `slug`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find_by_slug(
        conn: &Connection,
        project_id: ProjectId,
        slug: &Slug,
    ) -> Result<Option<Unit>> {
        row::one(
            conn,
            "SELECT id, project_id, slug, objective, objective_epistemic, branch, \
             parent_branch, base_commit, status, created_at, updated_at FROM unit \
             WHERE project_id = ? AND slug = ? ORDER BY (status = 'archived'), id DESC LIMIT 1",
            params![project_id.to_string(), slug.as_str()],
            decode,
        )
    }

    /// Fetch the open unit holding `branch`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find_open_by_branch(
        conn: &Connection,
        project_id: ProjectId,
        branch: &BranchName,
    ) -> Result<Option<Unit>> {
        row::one(
            conn,
            "SELECT id, project_id, slug, objective, objective_epistemic, branch, \
             parent_branch, base_commit, status, created_at, updated_at FROM unit \
             WHERE project_id = ? AND branch = ? AND status = 'open'",
            params![project_id.to_string(), branch.as_str()],
            decode,
        )
    }

    /// List every unit of a project, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list(conn: &Connection, project_id: ProjectId) -> Result<Vec<Unit>> {
        row::many(
            conn,
            "SELECT id, project_id, slug, objective, objective_epistemic, branch, \
             parent_branch, base_commit, status, created_at, updated_at FROM unit \
             WHERE project_id = ? ORDER BY id",
            params![project_id.to_string()],
            decode,
        )
    }

    /// List every unit of a project in `status`, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_by_status(
        conn: &Connection,
        project_id: ProjectId,
        status: UnitStatus,
    ) -> Result<Vec<Unit>> {
        row::many(
            conn,
            "SELECT id, project_id, slug, objective, objective_epistemic, branch, \
             parent_branch, base_commit, status, created_at, updated_at FROM unit \
             WHERE project_id = ? AND status = ? ORDER BY id",
            params![project_id.to_string(), row::name_of(&status, "unit status")?],
            decode,
        )
    }

    /// Update a unit's status.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn update_status(
        conn: &Connection,
        id: UnitId,
        status: UnitStatus,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE unit SET status = ?, updated_at = ? WHERE id = ?",
            params![row::name_of(&status, "unit status")?, at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// Update a unit's branch.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn update_branch(
        conn: &Connection,
        id: UnitId,
        branch: &BranchName,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE unit SET branch = ?, updated_at = ? WHERE id = ?",
            params![branch.as_str(), at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// Update a unit's objective and epistemic tier.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn update_objective(
        conn: &Connection,
        id: UnitId,
        objective: Option<&Objective>,
        epistemic: Option<Epistemic>,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE unit SET objective = ?, objective_epistemic = ?, updated_at = ? WHERE id = ?",
            params![
                objective.map(Objective::as_str),
                epistemic_name(epistemic)?,
                at.unix_seconds(),
                id.to_string(),
            ],
        )?;
        Ok(changed == 1)
    }

    fn epistemic_name(epistemic: Option<Epistemic>) -> Result<Option<String>> {
        epistemic.map(|known| row::name_of(&known, "objective epistemic")).transpose()
    }

    fn decode(row: &Row<'_>) -> Result<Unit> {
        Ok(Unit {
            id: row::scalar::<UnitId>(row, TABLE, "id")?,
            project_id: row::scalar::<ProjectId>(row, TABLE, "project_id")?,
            slug: row::scalar::<Slug>(row, TABLE, "slug")?,
            objective: row::scalar_opt::<Objective>(row, TABLE, "objective")?,
            objective_epistemic: row::name_opt::<Epistemic>(row, TABLE, "objective_epistemic")?,
            branch: row::scalar::<BranchName>(row, TABLE, "branch")?,
            parent_branch: row::scalar_opt::<BranchName>(row, TABLE, "parent_branch")?,
            base_commit: row::scalar_opt::<CommitId>(row, TABLE, "base_commit")?,
            status: row::name::<UnitStatus>(row, TABLE, "status")?,
            created_at: row::stamp(row, TABLE, "created_at")?,
            updated_at: row::stamp(row, TABLE, "updated_at")?,
        })
    }
}

/// Rows of the `environment` table.
pub mod environments {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{
        BaseId, DbName, EnvId, EnvState, Environment, HostName, Ports, ProjectId, SchemaFp,
        Timestamp, UnitId, WorkspaceFp,
    };
    use crate::store::row;

    const TABLE: &str = "environment";

    /// Insert an environment materialisation.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, environment: &Environment) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO environment (id, unit_id, attempt, home, managed, base_id, \
             ws_fp_materialized, schema_fp_materialized, host, db_name, ports, fixed_port, state, \
             created_at, last_active) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                environment.id.to_string(),
                environment.unit_id.to_string(),
                environment.attempt,
                row::path_of(&environment.home)?,
                environment.managed,
                environment.base_id.map(|base| base.to_string()),
                environment.ws_fp_materialized.as_ref().map(|fp| fp.0.as_str()),
                environment.schema_fp_materialized.as_ref().map(|fp| fp.0.as_str()),
                environment.host.as_str(),
                environment.db_name.as_ref().map(DbName::as_str),
                row::json_of(&environment.ports, "port allocation")?,
                environment.fixed_port,
                row::name_of(&environment.state, "environment state")?,
                environment.created_at.unix_seconds(),
                environment.last_active.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Fetch an environment by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: EnvId) -> Result<Option<Environment>> {
        row::one(
            conn,
            "SELECT id, unit_id, attempt, home, managed, base_id, ws_fp_materialized, \
             schema_fp_materialized, host, db_name, ports, fixed_port, state, created_at, \
             last_active FROM environment WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// List all attempts for `unit_id`, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_unit(conn: &Connection, unit_id: UnitId) -> Result<Vec<Environment>> {
        row::many(
            conn,
            "SELECT id, unit_id, attempt, home, managed, base_id, ws_fp_materialized, \
             schema_fp_materialized, host, db_name, ports, fixed_port, state, created_at, \
             last_active FROM environment WHERE unit_id = ? ORDER BY attempt",
            params![unit_id.to_string()],
            decode,
        )
    }

    /// Fetch the highest-attempt environment for `unit_id`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn latest_for_unit(conn: &Connection, unit_id: UnitId) -> Result<Option<Environment>> {
        row::one(
            conn,
            "SELECT id, unit_id, attempt, home, managed, base_id, ws_fp_materialized, \
             schema_fp_materialized, host, db_name, ports, fixed_port, state, created_at, \
             last_active FROM environment WHERE unit_id = ? ORDER BY attempt DESC LIMIT 1",
            params![unit_id.to_string()],
            decode,
        )
    }

    /// List all environments belonging to `project_id`, ordered by unit then attempt.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_project(conn: &Connection, project_id: ProjectId) -> Result<Vec<Environment>> {
        row::many(
            conn,
            "SELECT id, unit_id, attempt, home, managed, base_id, ws_fp_materialized, \
             schema_fp_materialized, host, db_name, ports, fixed_port, state, created_at, \
             last_active FROM environment WHERE unit_id IN \
             (SELECT id FROM unit WHERE project_id = ?) ORDER BY unit_id, attempt",
            params![project_id.to_string()],
            decode,
        )
    }

    /// List all environments on this host.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_all(conn: &Connection) -> Result<Vec<Environment>> {
        row::many(
            conn,
            "SELECT id, unit_id, attempt, home, managed, base_id, ws_fp_materialized, \
             schema_fp_materialized, host, db_name, ports, fixed_port, state, created_at, \
             last_active FROM environment ORDER BY id",
            [],
            decode,
        )
    }

    /// List all environments in `state`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_by_state(conn: &Connection, state: EnvState) -> Result<Vec<Environment>> {
        row::many(
            conn,
            "SELECT id, unit_id, attempt, home, managed, base_id, ws_fp_materialized, \
             schema_fp_materialized, host, db_name, ports, fixed_port, state, created_at, \
             last_active FROM environment WHERE state = ? ORDER BY id",
            params![row::name_of(&state, "environment state")?],
            decode,
        )
    }

    /// Update an environment's state and last-active timestamp.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn update_state(
        conn: &Connection,
        id: EnvId,
        state: EnvState,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE environment SET state = ?, last_active = ? WHERE id = ?",
            params![row::name_of(&state, "environment state")?, at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// Record materialized workspace/schema fingerprints.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn set_materialized(
        conn: &Connection,
        id: EnvId,
        workspace: Option<&WorkspaceFp>,
        schema: Option<&SchemaFp>,
    ) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE environment SET ws_fp_materialized = ?, schema_fp_materialized = ? WHERE id = ?",
            params![
                workspace.map(|fp| fp.0.as_str()),
                schema.map(|fp| fp.0.as_str()),
                id.to_string(),
            ],
        )?;
        Ok(changed == 1)
    }

    /// Record granted ports on an environment.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreEncode`].
    pub fn set_ports(conn: &Connection, id: EnvId, ports: &Ports) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE environment SET ports = ? WHERE id = ?",
            params![row::json_of(ports, "port allocation")?, id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// Touch an environment's `last_active` timestamp.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn touch(conn: &Connection, id: EnvId, at: Timestamp) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE environment SET last_active = ? WHERE id = ?",
            params![at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// Count environments pinning `base_id`.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn count_for_base(conn: &Connection, base_id: BaseId) -> Result<u32> {
        let mut statement = conn
            .prepare_cached("SELECT COUNT(*) FROM environment WHERE base_id = ?")
            .map_err(row::store_error(conn))?;
        let count: i64 = statement
            .query_row(params![base_id.to_string()], |row| row.get(0))
            .map_err(row::store_error(conn))?;
        u32::try_from(count).map_err(|_| crate::Error::StoreEncode { kind: "pin count" })
    }

    fn decode(row: &Row<'_>) -> Result<Environment> {
        Ok(Environment {
            id: row::scalar::<EnvId>(row, TABLE, "id")?,
            unit_id: row::scalar::<UnitId>(row, TABLE, "unit_id")?,
            attempt: row::number::<u32>(row, TABLE, "attempt")?,
            home: row::path(row, TABLE, "home")?,
            managed: row::plain::<bool>(row, TABLE, "managed")?,
            base_id: row::scalar_opt::<BaseId>(row, TABLE, "base_id")?,
            ws_fp_materialized: row::scalar_opt(row, TABLE, "ws_fp_materialized")?.map(WorkspaceFp),
            schema_fp_materialized: row::scalar_opt(row, TABLE, "schema_fp_materialized")?
                .map(SchemaFp),
            host: row::scalar::<HostName>(row, TABLE, "host")?,
            db_name: row::scalar_opt::<DbName>(row, TABLE, "db_name")?,
            ports: row::json::<Ports>(row, TABLE, "ports")?,
            fixed_port: row::number_opt::<u16>(row, TABLE, "fixed_port")?,
            state: row::name::<EnvState>(row, TABLE, "state")?,
            created_at: row::stamp(row, TABLE, "created_at")?,
            last_active: row::stamp(row, TABLE, "last_active")?,
        })
    }
}

/// Rows of the `base` table.
pub mod bases {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::base::Provenance;
    use crate::model::{Base, BaseId, CommitId, Platform, ProjectId, Timestamp, WorkspaceFp};
    use crate::store::row;

    const TABLE: &str = "base";
    const PROVENANCE: &str = "base provenance";

    /// Insert a warm base record.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, base: &Base) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO base (id, project_id, ws_fingerprint, platform, commit_id, path, \
             built_at, last_used, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                base.id.to_string(),
                base.project_id.to_string(),
                base.ws_fingerprint.0.as_str(),
                base.platform.as_str(),
                base.commit.as_str(),
                row::path_of(&base.path)?,
                base.built_at.unix_seconds(),
                base.last_used.unix_seconds(),
                base.provenance
                    .as_ref()
                    .map(|built| row::json_of(built, PROVENANCE))
                    .transpose()?,
            ],
        )?;
        Ok(())
    }

    /// Fetch a base by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: BaseId) -> Result<Option<Base>> {
        row::one(
            conn,
            "SELECT id, project_id, ws_fingerprint, platform, commit_id, path, built_at, \
             last_used, provenance FROM base WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// Find a warm base by project, workspace fingerprint, and platform.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find(
        conn: &Connection,
        project_id: ProjectId,
        fingerprint: &WorkspaceFp,
        platform: &Platform,
    ) -> Result<Option<Base>> {
        row::one(
            conn,
            "SELECT id, project_id, ws_fingerprint, platform, commit_id, path, built_at, \
             last_used, provenance FROM base WHERE project_id = ? AND ws_fingerprint = ? \
             AND platform = ?",
            params![project_id.to_string(), fingerprint.0.as_str(), platform.as_str()],
            decode,
        )
    }

    /// List bases of `project_id` in LRU eviction order.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_project(conn: &Connection, project_id: ProjectId) -> Result<Vec<Base>> {
        row::many(
            conn,
            "SELECT id, project_id, ws_fingerprint, platform, commit_id, path, built_at, \
             last_used, provenance FROM base WHERE project_id = ? ORDER BY last_used, id",
            params![project_id.to_string()],
            decode,
        )
    }

    /// Update a base's `last_used` timestamp.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn touch(conn: &Connection, id: BaseId, at: Timestamp) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE base SET last_used = ? WHERE id = ?",
            params![at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// Delete an unpinned base record.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn delete(conn: &Connection, id: BaseId) -> Result<bool> {
        let changed = row::write(conn, "DELETE FROM base WHERE id = ?", params![id.to_string()])?;
        Ok(changed == 1)
    }

    fn decode(row: &Row<'_>) -> Result<Base> {
        Ok(Base {
            id: row::scalar::<BaseId>(row, TABLE, "id")?,
            project_id: row::scalar::<ProjectId>(row, TABLE, "project_id")?,
            ws_fingerprint: WorkspaceFp(row::scalar(row, TABLE, "ws_fingerprint")?),
            platform: row::scalar::<Platform>(row, TABLE, "platform")?,
            commit: row::scalar::<CommitId>(row, TABLE, "commit_id")?,
            path: row::path(row, TABLE, "path")?,
            built_at: row::stamp(row, TABLE, "built_at")?,
            last_used: row::stamp(row, TABLE, "last_used")?,
            provenance: row::json_opt::<Provenance>(row, TABLE, "provenance")?,
        })
    }
}

/// Rows of the `db_template` table.
pub mod templates {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{DbName, DbTemplate, ProjectId, SchemaFp, TemplateId};
    use crate::store::row;

    const TABLE: &str = "db_template";

    /// Insert a database template record.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, template: &DbTemplate) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO db_template (id, project_id, schema_fingerprint, db_name, \
             parent_template_id, built_at) VALUES (?, ?, ?, ?, ?, ?)",
            params![
                template.id.to_string(),
                template.project_id.to_string(),
                template.schema_fingerprint.0.as_str(),
                template.db_name.as_str(),
                template.parent_template_id.map(|parent| parent.to_string()),
                template.built_at.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Fetch a template by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: TemplateId) -> Result<Option<DbTemplate>> {
        row::one(
            conn,
            "SELECT id, project_id, schema_fingerprint, db_name, parent_template_id, built_at \
             FROM db_template WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// Find a template by project and schema fingerprint.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find(
        conn: &Connection,
        project_id: ProjectId,
        fingerprint: &SchemaFp,
    ) -> Result<Option<DbTemplate>> {
        row::one(
            conn,
            "SELECT id, project_id, schema_fingerprint, db_name, parent_template_id, built_at \
             FROM db_template WHERE project_id = ? AND schema_fingerprint = ?",
            params![project_id.to_string(), fingerprint.0.as_str()],
            decode,
        )
    }

    /// List templates for `project_id`, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_project(conn: &Connection, project_id: ProjectId) -> Result<Vec<DbTemplate>> {
        row::many(
            conn,
            "SELECT id, project_id, schema_fingerprint, db_name, parent_template_id, built_at \
             FROM db_template WHERE project_id = ? ORDER BY id",
            params![project_id.to_string()],
            decode,
        )
    }

    /// Delete a template row.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn delete(conn: &Connection, id: TemplateId) -> Result<bool> {
        let changed =
            row::write(conn, "DELETE FROM db_template WHERE id = ?", params![id.to_string()])?;
        Ok(changed == 1)
    }

    fn decode(row: &Row<'_>) -> Result<DbTemplate> {
        Ok(DbTemplate {
            id: row::scalar::<TemplateId>(row, TABLE, "id")?,
            project_id: row::scalar::<ProjectId>(row, TABLE, "project_id")?,
            schema_fingerprint: SchemaFp(row::scalar(row, TABLE, "schema_fingerprint")?),
            db_name: row::scalar::<DbName>(row, TABLE, "db_name")?,
            parent_template_id: row::scalar_opt::<TemplateId>(row, TABLE, "parent_template_id")?,
            built_at: row::stamp(row, TABLE, "built_at")?,
        })
    }
}

/// Rows of the `port_block` table.
pub mod port_blocks {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{PortBlock, ProjectId};
    use crate::store::row;

    const TABLE: &str = "port_block";

    /// Record a project's port block.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, block: &PortBlock) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO port_block (project_id, first, last) VALUES (?, ?, ?)",
            params![block.project_id.to_string(), block.first, block.last],
        )?;
        Ok(())
    }

    /// Fetch a project's port block.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, project_id: ProjectId) -> Result<Option<PortBlock>> {
        row::one(
            conn,
            "SELECT project_id, first, last FROM port_block WHERE project_id = ?",
            params![project_id.to_string()],
            decode,
        )
    }

    /// List all port blocks, lowest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list(conn: &Connection) -> Result<Vec<PortBlock>> {
        row::many(conn, "SELECT project_id, first, last FROM port_block ORDER BY first", [], decode)
    }

    fn decode(row: &Row<'_>) -> Result<PortBlock> {
        Ok(PortBlock {
            project_id: row::scalar::<ProjectId>(row, TABLE, "project_id")?,
            first: row::number::<u16>(row, TABLE, "first")?,
            last: row::number::<u16>(row, TABLE, "last")?,
        })
    }
}

/// Rows of the `port_allocation` table.
pub mod port_allocations {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{EnvId, PortAllocation, PortName, ProjectId};
    use crate::store::row;

    const TABLE: &str = "port_allocation";

    /// Atomically claim a port; returns `false` on conflict.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn claim(conn: &Connection, allocation: &PortAllocation) -> Result<bool> {
        let claimed = row::write(
            conn,
            "INSERT INTO port_allocation (port, project_id, environment_id, name) \
             VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
            params![
                allocation.port,
                allocation.project_id.to_string(),
                allocation.environment_id.to_string(),
                allocation.name.as_str(),
            ],
        )?;
        Ok(claimed == 1)
    }

    /// Fetch the holder of `port`.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, port: u16) -> Result<Option<PortAllocation>> {
        row::one(
            conn,
            "SELECT port, project_id, environment_id, name FROM port_allocation WHERE port = ?",
            params![port],
            decode,
        )
    }

    /// List ports granted to `environment_id`, lowest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_environment(
        conn: &Connection,
        environment_id: EnvId,
    ) -> Result<Vec<PortAllocation>> {
        row::many(
            conn,
            "SELECT port, project_id, environment_id, name FROM port_allocation \
             WHERE environment_id = ? ORDER BY port",
            params![environment_id.to_string()],
            decode,
        )
    }

    /// List ports currently held within `[first, last]`, lowest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_in_range(conn: &Connection, first: u16, last: u16) -> Result<Vec<PortAllocation>> {
        row::many(
            conn,
            "SELECT port, project_id, environment_id, name FROM port_allocation \
             WHERE port BETWEEN ? AND ? ORDER BY port",
            params![first, last],
            decode,
        )
    }

    /// Find the port granted to `environment_id` under `name`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn find_by_name(
        conn: &Connection,
        environment_id: EnvId,
        name: &PortName,
    ) -> Result<Option<PortAllocation>> {
        row::one(
            conn,
            "SELECT port, project_id, environment_id, name FROM port_allocation \
             WHERE environment_id = ? AND name = ?",
            params![environment_id.to_string(), name.as_str()],
            decode,
        )
    }

    /// Release all ports held by `environment_id`.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn release_all(conn: &Connection, environment_id: EnvId) -> Result<usize> {
        row::write(
            conn,
            "DELETE FROM port_allocation WHERE environment_id = ?",
            params![environment_id.to_string()],
        )
    }

    fn decode(row: &Row<'_>) -> Result<PortAllocation> {
        Ok(PortAllocation {
            port: row::number::<u16>(row, TABLE, "port")?,
            project_id: row::scalar::<ProjectId>(row, TABLE, "project_id")?,
            environment_id: row::scalar::<EnvId>(row, TABLE, "environment_id")?,
            name: row::scalar::<PortName>(row, TABLE, "name")?,
        })
    }
}

/// Rows of the `lease` table.
pub mod leases {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{EnvId, Lease, ResourceKey, Timestamp};
    use crate::store::row;

    const TABLE: &str = "lease";

    /// Atomically acquire or renew a resource lease.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn acquire(conn: &Connection, lease: &Lease, now: Timestamp) -> Result<bool> {
        let taken = row::write(
            conn,
            "INSERT INTO lease (resource, environment_id, expires_at) VALUES (?, ?, ?) \
             ON CONFLICT (resource) DO UPDATE SET environment_id = excluded.environment_id, \
             expires_at = excluded.expires_at \
             WHERE lease.expires_at <= ? OR lease.environment_id = excluded.environment_id",
            params![
                lease.resource.as_str(),
                lease.environment_id.to_string(),
                lease.expires_at.unix_seconds(),
                now.unix_seconds(),
            ],
        )?;
        Ok(taken == 1)
    }

    /// Fetch the lease for `resource`.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, resource: &ResourceKey) -> Result<Option<Lease>> {
        row::one(
            conn,
            "SELECT resource, environment_id, expires_at FROM lease WHERE resource = ?",
            params![resource.as_str()],
            decode,
        )
    }

    /// List leases held by `environment_id`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_environment(conn: &Connection, environment_id: EnvId) -> Result<Vec<Lease>> {
        row::many(
            conn,
            "SELECT resource, environment_id, expires_at FROM lease \
             WHERE environment_id = ? ORDER BY resource",
            params![environment_id.to_string()],
            decode,
        )
    }

    /// List leases expired at or before `now`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_expired(conn: &Connection, now: Timestamp) -> Result<Vec<Lease>> {
        row::many(
            conn,
            "SELECT resource, environment_id, expires_at FROM lease \
             WHERE expires_at <= ? ORDER BY resource",
            params![now.unix_seconds()],
            decode,
        )
    }

    /// Release `resource` if held by `holder`.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn release(conn: &Connection, resource: &ResourceKey, holder: EnvId) -> Result<bool> {
        let released = row::write(
            conn,
            "DELETE FROM lease WHERE resource = ? AND environment_id = ?",
            params![resource.as_str(), holder.to_string()],
        )?;
        Ok(released == 1)
    }

    fn decode(row: &Row<'_>) -> Result<Lease> {
        Ok(Lease {
            resource: row::scalar::<ResourceKey>(row, TABLE, "resource")?,
            environment_id: row::scalar::<EnvId>(row, TABLE, "environment_id")?,
            expires_at: row::stamp(row, TABLE, "expires_at")?,
        })
    }
}

/// Rows of the `lock` table.
pub mod locks {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{Actor, ActorKind, ActorName, Holding, HostName, Lock, Timestamp, UnitId};
    use crate::store::row;

    const TABLE: &str = "lock";

    /// Atomically acquire or refresh a unit's advisory write lock.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn take(
        conn: &Connection,
        lock: &Lock,
        now: Timestamp,
        idle_deadline: i64,
    ) -> Result<bool> {
        let taken = row::write(
            conn,
            "INSERT INTO lock (unit_id, host, actor_kind, actor_name, pid, pid_started_at, \
             session, taken_at, refreshed_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (unit_id) DO UPDATE SET host = excluded.host, \
             actor_kind = excluded.actor_kind, actor_name = excluded.actor_name, \
             pid = excluded.pid, pid_started_at = excluded.pid_started_at, \
             session = excluded.session, refreshed_at = excluded.refreshed_at, \
             expires_at = excluded.expires_at, \
             taken_at = CASE WHEN lock.host = excluded.host \
             AND lock.actor_name IS excluded.actor_name \
             AND lock.actor_kind IS excluded.actor_kind \
             AND (lock.session IS NULL OR lock.session IS excluded.session) \
             THEN lock.taken_at ELSE excluded.taken_at END \
             WHERE lock.expires_at <= ? OR ? >= ? OR lock.actor_name IS NULL \
             OR (lock.host = excluded.host AND lock.actor_name IS excluded.actor_name \
             AND lock.actor_kind IS excluded.actor_kind \
             AND (lock.session IS NULL OR lock.session IS excluded.session))",
            params![
                lock.unit_id.to_string(),
                lock.host.as_str(),
                kind_of(lock)?,
                name_of(lock),
                lock.pid(),
                started_of(lock),
                lock.session,
                lock.taken_at.unix_seconds(),
                lock.refreshed_at.unix_seconds(),
                lock.expires_at.unix_seconds(),
                now.unix_seconds(),
                now.unix_seconds(),
                idle_deadline,
            ],
        )?;
        Ok(taken == 1)
    }

    /// Unconditionally hand a unit's write lock to `lock` (`--take`).
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn hand_over(conn: &Connection, lock: &Lock) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO lock (unit_id, host, actor_kind, actor_name, pid, pid_started_at, \
             session, taken_at, refreshed_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (unit_id) DO UPDATE SET host = excluded.host, \
             actor_kind = excluded.actor_kind, actor_name = excluded.actor_name, \
             pid = excluded.pid, pid_started_at = excluded.pid_started_at, \
             session = excluded.session, taken_at = excluded.taken_at, \
             refreshed_at = excluded.refreshed_at, expires_at = excluded.expires_at",
            params![
                lock.unit_id.to_string(),
                lock.host.as_str(),
                kind_of(lock)?,
                name_of(lock),
                lock.pid(),
                started_of(lock),
                lock.session,
                lock.taken_at.unix_seconds(),
                lock.refreshed_at.unix_seconds(),
                lock.expires_at.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Fetch the lock held on `unit_id`.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, unit_id: UnitId) -> Result<Option<Lock>> {
        row::one(
            conn,
            "SELECT unit_id, host, actor_kind, actor_name, pid, pid_started_at, session, \
             taken_at, refreshed_at, expires_at FROM lock WHERE unit_id = ?",
            params![unit_id.to_string()],
            decode,
        )
    }

    /// List all locks, ordered by unit.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_all(conn: &Connection) -> Result<Vec<Lock>> {
        row::many(
            conn,
            "SELECT unit_id, host, actor_kind, actor_name, pid, pid_started_at, session, \
             taken_at, refreshed_at, expires_at FROM lock ORDER BY unit_id",
            params![],
            decode,
        )
    }

    /// List all locks held by `host`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_host(conn: &Connection, host: &HostName) -> Result<Vec<Lock>> {
        row::many(
            conn,
            "SELECT unit_id, host, actor_kind, actor_name, pid, pid_started_at, session, \
             taken_at, refreshed_at, expires_at FROM lock WHERE host = ? ORDER BY unit_id",
            params![host.as_str()],
            decode,
        )
    }

    /// Release `unit_id`'s lock if held by `holder`.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn release(conn: &Connection, unit_id: UnitId, holder: &HostName) -> Result<bool> {
        let released = row::write(
            conn,
            "DELETE FROM lock WHERE unit_id = ? AND host = ?",
            params![unit_id.to_string(), holder.as_str()],
        )?;
        Ok(released == 1)
    }

    fn started_of(lock: &Lock) -> Option<i64> {
        lock.process.as_ref()?.started_at.map(Timestamp::unix_seconds)
    }

    fn process_of(row: &Row<'_>) -> Result<Option<Holding>> {
        let Some(pid) = row::number_opt::<u32>(row, TABLE, "pid")? else { return Ok(None) };
        Ok(Some(Holding { pid, started_at: row::stamp_opt(row, TABLE, "pid_started_at")? }))
    }

    fn kind_of(lock: &Lock) -> Result<Option<String>> {
        lock.actor.as_ref().map(|actor| row::name_of(&actor.kind, "actor kind")).transpose()
    }

    fn name_of(lock: &Lock) -> Option<String> {
        lock.actor.as_ref().map(|actor| actor.name.to_string())
    }

    fn decode(row: &Row<'_>) -> Result<Lock> {
        let kind = row::name_opt::<ActorKind>(row, TABLE, "actor_kind")?;
        let name = row::scalar_opt::<ActorName>(row, TABLE, "actor_name")?;
        Ok(Lock {
            unit_id: row::scalar::<UnitId>(row, TABLE, "unit_id")?,
            host: row::scalar::<HostName>(row, TABLE, "host")?,
            actor: kind.zip(name).map(|(kind, name)| Actor { kind, name }),
            process: process_of(row)?,
            session: row::number_opt::<u32>(row, TABLE, "session")?,
            taken_at: row::stamp(row, TABLE, "taken_at")?,
            refreshed_at: row::stamp(row, TABLE, "refreshed_at")?,
            expires_at: row::stamp(row, TABLE, "expires_at")?,
        })
    }
}

/// Rows of the `session` table.
pub mod sessions {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{Actor, ActorKind, ActorName, EnvId, Session, SessionId, Timestamp};
    use crate::store::row;

    const TABLE: &str = "session";

    /// Insert a session row.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn insert(conn: &Connection, session: &Session) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO session (id, environment_id, actor_kind, actor_name, pid, pgid, \
             started_at, ended_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                session.id.to_string(),
                session.environment_id.to_string(),
                row::name_of(&session.actor.kind, "actor kind")?,
                session.actor.name.as_str(),
                session.pid,
                session.pgid,
                session.started_at.unix_seconds(),
                session.ended_at.map(Timestamp::unix_seconds),
            ],
        )?;
        Ok(())
    }

    /// Fetch a session by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: SessionId) -> Result<Option<Session>> {
        row::one(
            conn,
            "SELECT id, environment_id, actor_kind, actor_name, pid, pgid, started_at, ended_at \
             FROM session WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// List every session for `environment_id`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_environment(conn: &Connection, environment_id: EnvId) -> Result<Vec<Session>> {
        row::many(
            conn,
            "SELECT id, environment_id, actor_kind, actor_name, pid, pgid, started_at, ended_at \
             FROM session WHERE environment_id = ? ORDER BY id",
            params![environment_id.to_string()],
            decode,
        )
    }

    /// List open sessions for `environment_id`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_open(conn: &Connection, environment_id: EnvId) -> Result<Vec<Session>> {
        row::many(
            conn,
            "SELECT id, environment_id, actor_kind, actor_name, pid, pgid, started_at, ended_at \
             FROM session WHERE environment_id = ? AND ended_at IS NULL ORDER BY id",
            params![environment_id.to_string()],
            decode,
        )
    }

    /// List all open sessions across all environments.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_open_all(conn: &Connection) -> Result<Vec<Session>> {
        row::many(
            conn,
            "SELECT id, environment_id, actor_kind, actor_name, pid, pgid, started_at, ended_at \
             FROM session WHERE ended_at IS NULL ORDER BY id",
            params![],
            decode,
        )
    }

    /// List open tethered sessions (`pgid IS NOT NULL`) for `environment_id`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_open_tethers(conn: &Connection, environment_id: EnvId) -> Result<Vec<Session>> {
        row::many(
            conn,
            "SELECT id, environment_id, actor_kind, actor_name, pid, pgid, started_at, ended_at \
             FROM session WHERE environment_id = ? AND ended_at IS NULL AND pgid IS NOT NULL \
             ORDER BY id",
            params![environment_id.to_string()],
            decode,
        )
    }

    /// Close an open session idempotently.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn end(conn: &Connection, id: SessionId, at: Timestamp) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE session SET ended_at = ? WHERE id = ? AND ended_at IS NULL",
            params![at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    fn decode(row: &Row<'_>) -> Result<Session> {
        Ok(Session {
            id: row::scalar::<SessionId>(row, TABLE, "id")?,
            environment_id: row::scalar::<EnvId>(row, TABLE, "environment_id")?,
            actor: Actor {
                kind: row::name::<ActorKind>(row, TABLE, "actor_kind")?,
                name: row::scalar::<ActorName>(row, TABLE, "actor_name")?,
            },
            pid: row::number_opt::<u32>(row, TABLE, "pid")?,
            pgid: row::number_opt::<u32>(row, TABLE, "pgid")?,
            started_at: row::stamp(row, TABLE, "started_at")?,
            ended_at: row::stamp_opt(row, TABLE, "ended_at")?,
        })
    }
}

/// Rows of the `event` table.
pub mod events {
    use std::collections::HashMap;

    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{
        Actor, ActorKind, ActorName, EnvId, Epistemic, Event, EventId, EventKind, ProjectId,
        RawRef, RefName, UnitId,
    };
    use crate::store::row;

    const TABLE: &str = "event";
    const COLS: &str = "id, unit_id, environment_id, ts, actor_kind, actor_name, kind, epistemic, \
                        body, refs, raw_ref";

    /// Fields describing one event line.
    pub struct Line {
        /// Event actor.
        pub actor: Actor,
        /// Event kind.
        pub kind: EventKind,
        /// Observed vs stated epistemic tier.
        pub epistemic: Epistemic,
        /// Human-readable body text.
        pub body: String,
    }

    /// Append an observed event attributed to the current process actor.
    ///
    /// # Errors
    /// As [`append`] or [`crate::Error::Actor`].
    pub fn note(
        tx: &Connection,
        subject: (UnitId, Option<EnvId>),
        kind: EventKind,
        body: String,
        refs: &[(&str, String)],
    ) -> Result<()> {
        let line = Line {
            actor: crate::runtime::actor::current()?,
            kind,
            epistemic: Epistemic::Observed,
            body,
        };
        note_as(tx, subject, line, refs)
    }

    /// Append an event with an explicit actor and epistemic tier.
    ///
    /// # Errors
    /// As [`append`].
    pub fn note_as(
        tx: &Connection,
        subject: (UnitId, Option<EnvId>),
        line: Line,
        refs: &[(&str, String)],
    ) -> Result<()> {
        let (unit, environment) = subject;
        let named = refs
            .iter()
            .filter_map(|(name, value)| Some((RefName::parse(*name).ok()?, value.clone())))
            .collect();
        append(
            tx,
            &Event {
                id: EventId::from_ulid(ulid::Ulid::new()),
                unit,
                environment,
                ts: crate::model::Timestamp::now(),
                actor: line.actor,
                kind: line.kind,
                epistemic: line.epistemic,
                body: line.body,
                refs: named,
                raw_ref: None,
            },
        )
    }

    /// Append one event row.
    ///
    /// # Errors
    /// [`crate::Error::StoreConflict`] or [`crate::Error::Store`].
    pub fn append(conn: &Connection, event: &Event) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO event (id, unit_id, environment_id, ts, actor_kind, actor_name, kind, \
             epistemic, body, refs, raw_ref) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                event.id.to_string(),
                event.unit.to_string(),
                event.environment.map(|environment| environment.to_string()),
                event.ts.unix_seconds(),
                row::name_of(&event.actor.kind, "actor kind")?,
                event.actor.name.as_str(),
                row::name_of(&event.kind, "event kind")?,
                row::name_of(&event.epistemic, "epistemic tier")?,
                event.body.as_str(),
                row::json_of(&event.refs, "event references")?,
                event.raw_ref.as_ref().map(RawRef::as_str),
            ],
        )?;
        Ok(())
    }

    /// Fetch an event by ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, id: EventId) -> Result<Option<Event>> {
        row::one(
            conn,
            "SELECT id, unit_id, environment_id, ts, actor_kind, actor_name, kind, epistemic, \
             body, refs, raw_ref FROM event WHERE id = ?",
            params![id.to_string()],
            decode,
        )
    }

    /// List all events for `unit` in ULID order.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_unit(conn: &Connection, unit: UnitId) -> Result<Vec<Event>> {
        row::many(
            conn,
            "SELECT id, unit_id, environment_id, ts, actor_kind, actor_name, kind, epistemic, \
             body, refs, raw_ref FROM event WHERE unit_id = ? ORDER BY id",
            params![unit.to_string()],
            decode,
        )
    }

    /// List all events for every unit of `project_id`, newest first, in one query.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_project_desc(conn: &Connection, project_id: ProjectId) -> Result<Vec<Event>> {
        row::many(
            conn,
            "SELECT id, unit_id, environment_id, ts, actor_kind, actor_name, kind, epistemic, \
             body, refs, raw_ref FROM event WHERE unit_id IN \
             (SELECT id FROM unit WHERE project_id = ?) ORDER BY id DESC",
            params![project_id.to_string()],
            decode,
        )
    }

    /// Count events per unit for all units of `project_id` in one query.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn counts_for_project(
        conn: &Connection,
        project_id: ProjectId,
    ) -> Result<HashMap<UnitId, u64>> {
        let rows = row::many(
            conn,
            "SELECT unit_id, COUNT(*) AS n FROM event WHERE unit_id IN \
             (SELECT id FROM unit WHERE project_id = ?) GROUP BY unit_id",
            params![project_id.to_string()],
            |r| {
                Ok((
                    row::scalar::<UnitId>(r, TABLE, "unit_id")?,
                    row::number::<u64>(r, TABLE, "n")?,
                ))
            },
        )?;
        Ok(rows.into_iter().collect())
    }

    /// List events for `unit` strictly after `after`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_since(conn: &Connection, unit: UnitId, after: EventId) -> Result<Vec<Event>> {
        row::many(
            conn,
            "SELECT id, unit_id, environment_id, ts, actor_kind, actor_name, kind, epistemic, \
             body, refs, raw_ref FROM event WHERE unit_id = ? AND id > ? ORDER BY id",
            params![unit.to_string(), after.to_string()],
            decode,
        )
    }

    /// List newest `limit` events for `unit`, newest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_recent(conn: &Connection, unit: UnitId, limit: u32) -> Result<Vec<Event>> {
        row::many(
            conn,
            "SELECT id, unit_id, environment_id, ts, actor_kind, actor_name, kind, epistemic, \
             body, refs, raw_ref FROM event WHERE unit_id = ? ORDER BY id DESC LIMIT ?",
            params![unit.to_string(), limit],
            decode,
        )
    }

    /// List newest `limit` events for `unit` filtered to `kinds`, newest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_recent_of_kinds(
        conn: &Connection,
        unit: UnitId,
        kinds: &[EventKind],
        limit: u32,
    ) -> Result<Vec<Event>> {
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        let names = kinds
            .iter()
            .map(|kind| row::name_of(kind, "event kind"))
            .collect::<Result<Vec<String>>>()?;
        let places = vec!["?"; names.len()].join(", ");
        let sql = format!(
            "SELECT {COLS} FROM event WHERE unit_id = ? AND kind IN ({places}) \
             ORDER BY id DESC LIMIT ?"
        );
        let subject = unit.to_string();
        let mut values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(names.len() + 2);
        values.push(&subject);
        values.extend(names.iter().map(|name| name as &dyn rusqlite::ToSql));
        values.push(&limit);
        row::many(conn, &sql, rusqlite::params_from_iter(values), decode)
    }

    /// Count events for `unit`.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn count_for_unit(conn: &Connection, unit: UnitId) -> Result<u64> {
        let counted = row::one(
            conn,
            "SELECT COUNT(*) AS n FROM event WHERE unit_id = ?",
            params![unit.to_string()],
            |row| row::number::<u64>(row, TABLE, "n"),
        )?;
        Ok(counted.unwrap_or_default())
    }

    fn decode(row: &Row<'_>) -> Result<Event> {
        Ok(Event {
            id: row::scalar::<EventId>(row, TABLE, "id")?,
            unit: row::scalar::<UnitId>(row, TABLE, "unit_id")?,
            environment: row::scalar_opt::<EnvId>(row, TABLE, "environment_id")?,
            ts: row::stamp(row, TABLE, "ts")?,
            actor: Actor {
                kind: row::name::<ActorKind>(row, TABLE, "actor_kind")?,
                name: row::scalar::<ActorName>(row, TABLE, "actor_name")?,
            },
            kind: row::name::<EventKind>(row, TABLE, "kind")?,
            epistemic: row::name::<Epistemic>(row, TABLE, "epistemic")?,
            body: row::plain::<String>(row, TABLE, "body")?,
            refs: row::json::<std::collections::BTreeMap<RefName, String>>(row, TABLE, "refs")?,
            raw_ref: row::scalar_opt::<RawRef>(row, TABLE, "raw_ref")?,
        })
    }
}

/// Rows of the `trash` table.
pub mod trash {
    use rusqlite::{Connection, Row, params};

    use crate::Result;
    use crate::model::{EnvId, ProjectId, Rested, Slug, Timestamp, Trashed, UnitId};
    use crate::store::row;

    const TABLE: &str = "trash";

    /// Upsert a trashed home record.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::InvalidValue`].
    pub fn insert(conn: &Connection, entry: &Trashed) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO trash (environment_id, unit_id, project_id, slug, home, path, snapshot, \
             pruned_bytes, rested, trashed_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (environment_id) DO UPDATE SET path = excluded.path, \
             snapshot = excluded.snapshot, pruned_bytes = excluded.pruned_bytes, \
             rested = excluded.rested, trashed_at = excluded.trashed_at, \
             expires_at = excluded.expires_at",
            params![
                entry.environment_id.to_string(),
                entry.unit_id.to_string(),
                entry.project_id.to_string(),
                entry.slug.as_str(),
                row::path_of(&entry.home)?,
                row::path_of(&entry.path)?,
                entry.snapshot.as_deref(),
                stored(entry.pruned_bytes),
                written(&entry.rested)?,
                entry.trashed_at.unix_seconds(),
                entry.expires_at.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Fetch a trash record by environment ID.
    ///
    /// # Errors
    /// [`crate::Error::Store`] or [`crate::Error::StoreRow`].
    pub fn get(conn: &Connection, environment_id: EnvId) -> Result<Option<Trashed>> {
        row::one(
            conn,
            "SELECT environment_id, unit_id, project_id, slug, home, path, snapshot, \
             pruned_bytes, rested, trashed_at, expires_at FROM trash WHERE environment_id = ?",
            params![environment_id.to_string()],
            decode,
        )
    }

    /// List all trash entries, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list(conn: &Connection) -> Result<Vec<Trashed>> {
        row::many(
            conn,
            "SELECT environment_id, unit_id, project_id, slug, home, path, snapshot, \
             pruned_bytes, rested, trashed_at, expires_at FROM trash \
             ORDER BY trashed_at, environment_id",
            [],
            decode,
        )
    }

    /// List trash entries for `project_id`, oldest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_for_project(conn: &Connection, project_id: ProjectId) -> Result<Vec<Trashed>> {
        row::many(
            conn,
            "SELECT environment_id, unit_id, project_id, slug, home, path, snapshot, \
             pruned_bytes, rested, trashed_at, expires_at FROM trash \
             WHERE project_id = ? ORDER BY trashed_at, environment_id",
            params![project_id.to_string()],
            decode,
        )
    }

    /// List trash entries whose retention has expired as of `now`.
    ///
    /// # Errors
    /// As [`get`].
    pub fn list_expired(conn: &Connection, now: Timestamp) -> Result<Vec<Trashed>> {
        row::many(
            conn,
            "SELECT environment_id, unit_id, project_id, slug, home, path, snapshot, \
             pruned_bytes, rested, trashed_at, expires_at FROM trash \
             WHERE expires_at <= ? ORDER BY trashed_at, environment_id",
            params![now.unix_seconds()],
            decode,
        )
    }

    /// Delete a trash record once its directory is removed.
    ///
    /// # Errors
    /// [`crate::Error::Store`].
    pub fn remove(conn: &Connection, environment_id: EnvId) -> Result<bool> {
        let removed = row::write(
            conn,
            "DELETE FROM trash WHERE environment_id = ?",
            params![environment_id.to_string()],
        )?;
        Ok(removed == 1)
    }

    fn written(rested: &Rested) -> Result<String> {
        if matches!(rested, Rested::Unrecorded) {
            return Ok(String::new());
        }
        row::json_of(rested, "what the reclaim's check rested on")
    }

    fn read(text: &str, snapshot: Option<&str>) -> Rested {
        if text.is_empty() {
            return if snapshot.is_some() { Rested::Forced } else { Rested::Unrecorded };
        }
        serde_json::from_str(text).unwrap_or(Rested::Unrecorded)
    }

    fn stored(bytes: u64) -> i64 {
        i64::try_from(bytes).unwrap_or(i64::MAX)
    }

    fn decode(row: &Row<'_>) -> Result<Trashed> {
        let snapshot = row::plain::<Option<String>>(row, TABLE, "snapshot")?;
        let rested = read(&row::plain::<String>(row, TABLE, "rested")?, snapshot.as_deref());
        Ok(Trashed {
            environment_id: row::scalar::<EnvId>(row, TABLE, "environment_id")?,
            unit_id: row::scalar::<UnitId>(row, TABLE, "unit_id")?,
            project_id: row::scalar::<ProjectId>(row, TABLE, "project_id")?,
            slug: row::scalar::<Slug>(row, TABLE, "slug")?,
            home: row::path(row, TABLE, "home")?,
            path: row::path(row, TABLE, "path")?,
            snapshot,
            pruned_bytes: row::number::<u64>(row, TABLE, "pruned_bytes")?,
            rested,
            trashed_at: row::stamp(row, TABLE, "trashed_at")?,
            expires_at: row::stamp(row, TABLE, "expires_at")?,
        })
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::PathBuf;

        use super::{read, written};
        use crate::model::{Outside, Rested};

        #[test]
        fn rested_round_trips_and_handles_legacy_or_unknown() {
            let rested = Rested::Safe {
                copies: vec![Outside {
                    repository: PathBuf::from("/w/project"),
                    references: vec![String::from("refs/remotes/origin/topic")],
                    commits: 3,
                }],
            };
            assert_eq!(read(&written(&rested).unwrap(), None), rested);
            assert_eq!(read(&written(&Rested::Forced).unwrap(), None), Rested::Forced);
            assert_eq!(written(&Rested::Unrecorded).unwrap(), "");
            assert_eq!(read("", None), Rested::Unrecorded);
            assert_eq!(read("", Some("refs/nodal/01J/wip")), Rested::Forced);
            assert_eq!(read("{\"kind\":\"from a later nodal\"}", None), Rested::Unrecorded);
            assert_eq!(
                read("{\"kind\":\"from a later nodal\"}", Some("refs/nodal/01J/wip")),
                Rested::Unrecorded
            );
        }
    }
}
