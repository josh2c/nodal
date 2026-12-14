//! Consolidated submodules for `crates/nodal-core/src/lifecycle`.

/// Whether a store outside a home holds the work, and not only the commit.
pub mod complete {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use crate::git::{Git, Oid, layout};
    use crate::paths;

    const ALTERNATES: &str = "objects/info/alternates";

    const SHALLOW: &str = "shallow";

    /// Why one store may not stand as a second copy of the commits it holds.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum Lacking {
        /// It is another checkout of the home's own repository, so its objects are the
        /// home's objects and the removal takes them both.
        SameRepository,
        /// It borrows its objects from another store rather than holding them.
        Borrowed,
        /// It is a partial clone: it holds the commits and fetches their content on demand.
        Partial,
        /// Its history stops at a depth, so a tip in it promises nothing behind that tip.
        Shallow,
        /// It passed every other reading and does not hold some of the objects.
        Missing {
            /// How many objects the walk could not find. Exact.
            objects: usize,
        },
        /// The reading itself could not be made.
        Unreadable,
    }

    impl Lacking {
        /// What a report says about a store this is true of, after the store is named.
        #[must_use]
        pub const fn because(&self) -> &'static str {
            match self {
                Self::SameRepository => {
                    "holds them and is a worktree of this home, so its objects go with the home"
                }
                Self::Borrowed => {
                    "holds them and borrows its objects from another store, which this removal \
                     or a collection elsewhere may take"
                }
                Self::Partial => {
                    "holds them and is a partial clone, so it holds the commits and not the work"
                }
                Self::Shallow => {
                    "holds them and is shallow, so it promises no history behind a tip"
                }
                Self::Missing { .. } => "holds them and does not hold every object behind them",
                Self::Unreadable => "holds them and could not be read",
            }
        }
    }

    /// One store that holds commits of a home and may not stand as a copy of them.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Incomplete {
        /// Where the store is.
        pub store: PathBuf,
        /// Which reading it failed.
        pub lacking: Lacking,
    }

    impl Incomplete {
        /// The clause a refusal adds about this store, naming it and saying what failed.
        #[must_use]
        pub fn because(&self) -> String {
            format!("{} {}", self.store.display(), self.lacking.because())
        }
    }

    /// What a store says about itself, or nothing when it says nothing against itself.
    #[must_use]
    pub fn admits(store: &Path, home: &Path) -> Option<Lacking> {
        let common = layout::common_dir(store)?;
        if layout::common_dir(home)
            .is_some_and(|theirs| paths::resolve(&common) == paths::resolve(&theirs))
        {
            return Some(Lacking::SameRepository);
        }
        if common.join(ALTERNATES).exists() {
            return Some(Lacking::Borrowed);
        }
        if common.join(SHALLOW).exists() {
            return Some(Lacking::Shallow);
        }
        Git::at(store).partial().unwrap_or(false).then_some(Lacking::Partial)
    }

    /// How many of the objects behind `commits` this store does not hold, and `None` when the
    /// walk could not be made.
    #[must_use]
    pub fn missing(store: &Path, commits: &[Oid], boundary: &[Oid]) -> Option<usize> {
        Git::at(store).missing_objects(commits, boundary).ok()
    }

    /// Whether a store that admits nothing against itself is missing an object anyway.
    #[must_use]
    pub fn incomplete(store: &Path, home: &Path, claimed: &[Oid]) -> Option<Lacking> {
        let Ok(boundary) = Git::at(home).boundary_of(claimed) else {
            return Some(Lacking::Unreadable);
        };
        match missing(store, claimed, &boundary) {
            Some(0) => None,
            Some(objects) => Some(Lacking::Missing { objects }),
            None => Some(Lacking::Unreadable),
        }
    }
}

/// The checks every operation makes before it creates anything.
pub mod guard {
    use std::path::Path;

    use rusqlite::Connection;

    use crate::lifecycle::marker;
    use crate::model::EnvState;
    use crate::paths::resolve;
    use crate::store::{environments, projects};
    use crate::{Error, Result};

    /// What a refused destination overlapped with, in the words the message uses.
    pub const SOURCE: &str = "the tree it would be cloned from";
    /// A repository a person works in directly.
    pub const PROJECT: &str = "a project Nodal manages";
    /// A home that belongs to some unit.
    pub const HOME: &str = "another unit's home";

    /// Refuse a home that overlaps the tree it comes from, a project, or another home.
    ///
    /// # Errors
    /// [`Error::InsideSource`] naming what the destination overlapped, and [`Error::Store`]
    /// when the registry could not be read.
    pub fn placement(conn: &Connection, home: &Path, source: &Path) -> Result<()> {
        let placed = resolve(home);
        refuse_overlap(&placed, home, source, SOURCE)?;
        for project in projects::list(conn)? {
            refuse_overlap(&placed, home, &project.root, PROJECT)?;
        }
        for environment in environments::list_all(conn)? {
            refuse_overlap(&placed, home, &environment.home, HOME)?;
        }
        refuse_marked_ancestor(&placed, home)
    }

    /// Refuse a checkout that cannot become a unit where it stands.
    ///
    /// # Errors
    /// [`Error::AdoptProjectRoot`] when the checkout is the project itself,
    /// [`Error::AdoptAlreadyAUnit`] when it already carries a marker,
    /// [`Error::InsideSource`] when it overlaps another project or another unit's home,
    /// and [`Error::Store`] when the registry could not be read.
    pub fn adoption(conn: &Connection, checkout: &Path, project: &Path) -> Result<()> {
        let placed = resolve(checkout);
        if placed == resolve(project) {
            return Err(Error::AdoptProjectRoot { root: checkout.to_path_buf() });
        }
        if let Some(unit) = marker::read(checkout)? {
            return Err(Error::AdoptAlreadyAUnit { home: checkout.to_path_buf(), unit });
        }
        for other in projects::list(conn)? {
            if other.root != project {
                refuse_overlap(&placed, checkout, &other.root, PROJECT)?;
            }
        }
        for environment in environments::list_all(conn)? {
            if environment.state == EnvState::Absent {
                continue;
            }
            refuse_overlap(&placed, checkout, &environment.home, HOME)?;
        }
        refuse_marked_ancestor(placed.parent().unwrap_or(&placed), checkout)
    }

    fn refuse_overlap(placed: &Path, home: &Path, other: &Path, what: &'static str) -> Result<()> {
        let other = resolve(other);
        if placed.starts_with(&other) || other.starts_with(placed) {
            return Err(Error::InsideSource { home: home.to_path_buf(), tree: other, what });
        }
        Ok(())
    }

    fn refuse_marked_ancestor(placed: &Path, home: &Path) -> Result<()> {
        for ancestor in placed.ancestors() {
            if marker::path(ancestor).is_file() {
                return Err(Error::InsideSource {
                    home: home.to_path_buf(),
                    tree: ancestor.to_path_buf(),
                    what: HOME,
                });
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::Path;

        use tempfile::TempDir;

        use super::{HOME, SOURCE, refuse_marked_ancestor, refuse_overlap};
        use crate::lifecycle::marker;
        use crate::model::UnitId;

        #[test]
        fn a_home_inside_its_source_is_refused_and_so_is_one_that_holds_it() {
            let source = Path::new("/w/project");
            let inside = Path::new("/w/project/.nodal/e/abcd1234");
            assert!(refuse_overlap(inside, inside, source, SOURCE).is_err());
            let holding = Path::new("/w");
            assert!(refuse_overlap(holding, holding, source, SOURCE).is_err());
            let beside = Path::new("/w/homes/abcd1234");
            refuse_overlap(beside, beside, source, SOURCE).unwrap();
        }

        #[test]
        fn a_directory_under_a_marked_home_is_refused() {
            let dir = TempDir::new().unwrap();
            let unit: UnitId = "01J8Z6H0000000000000000001".parse().unwrap();
            marker::write(dir.path(), unit).unwrap();
            let under = dir.path().join("packages").join("web");
            let error = refuse_marked_ancestor(&under, &under).unwrap_err();
            assert!(error.to_string().contains(HOME), "{error}");
        }
    }
}

/// Which project a directory belongs to: one answer, for the readers and the writer.
pub mod identity {
    use std::path::Path;

    use rusqlite::Connection;

    use crate::Result;
    use crate::git::{Git, remote};
    use crate::model::{Project, RemoteUrl};
    use crate::store::projects;

    /// The remote a project's identity is read from.
    pub const ORIGIN: &str = "origin";

    /// Which repository the checkout at `root` is a clone of.
    #[must_use]
    pub fn remote_of(root: &Path) -> Option<RemoteUrl> {
        let url = Git::at(root).remote_url(ORIGIN).ok().flatten()?;
        remote::identity(&url).and_then(|text| RemoteUrl::parse(text).ok())
    }

    /// The recorded project for the checkout at `root`, and `None` where there is none.
    ///
    /// # Errors
    /// Whatever the registry reports while the rows are read.
    pub fn project_at(conn: &Connection, root: &Path) -> Result<Option<Project>> {
        if let Some(found) = projects::find_by_root(conn, root)? {
            return Ok(Some(found));
        }
        let Some(remote) = remote_of(root) else { return Ok(None) };
        projects::find_by_remote(conn, &remote)
    }

    /// The recorded project for the checkout `path` is inside, and `None` where none is.
    ///
    /// # Errors
    /// Whatever the registry reports while the rows are read.
    pub fn project_containing(conn: &Connection, path: &Path) -> Result<Option<Project>> {
        for directory in path.ancestors() {
            if let Some(project) = projects::find_by_root(conn, directory)? {
                return Ok(Some(here(project, directory)));
            }
        }
        let Some(remote) = remote_of(path) else { return Ok(None) };
        let Some(project) = projects::find_by_remote(conn, &remote)? else { return Ok(None) };
        let root = Git::at(path).top_level().unwrap_or_else(|_| path.to_path_buf());
        Ok(Some(here(project, &root)))
    }

    /// The same project, standing in the checkout the caller is in.
    #[must_use]
    pub fn here(project: Project, root: &Path) -> Project {
        Project { root: root.to_path_buf(), ..project }
    }
}

/// How long nothing has happened in a unit, worked out from what the registry already
/// records.
pub mod idle {
    use crate::model::{Session, Timestamp};

    const DAY: i64 = 24 * 60 * 60;

    /// Whether anybody is still attached.
    #[must_use]
    pub fn attached(sessions: &[Session]) -> bool {
        sessions.iter().any(|session| session.ended_at.is_none())
    }

    /// The last instant anything is recorded as having happened in the unit.
    #[must_use]
    pub fn last_seen(sessions: &[Session], last_active: Timestamp, now: Timestamp) -> Timestamp {
        sessions
            .iter()
            .map(|session| session.ended_at.unwrap_or(now))
            .chain(std::iter::once(last_active))
            .max_by_key(|stamp: &Timestamp| stamp.unix_seconds())
            .unwrap_or(last_active)
    }

    /// Whether `last` is more than `days` before `now`.
    #[must_use]
    pub fn is_idle(last: Timestamp, now: Timestamp, days: u32) -> bool {
        let threshold = i64::from(days).saturating_mul(DAY);
        now.unix_seconds().saturating_sub(last.unix_seconds()) >= threshold
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{attached, is_idle, last_seen};
        use crate::model::{Actor, ActorKind, ActorName, EnvId, Session, SessionId, Timestamp};

        fn at(text: &str) -> Timestamp {
            Timestamp::parse(text).unwrap()
        }

        fn session(started: &str, ended: Option<&str>) -> Session {
            Session {
                id: SessionId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                environment_id: EnvId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAX").unwrap(),
                actor: Actor { kind: ActorKind::Human, name: ActorName::parse("someone").unwrap() },
                pid: None,
                pgid: None,
                started_at: at(started),
                ended_at: ended.map(at),
            }
        }

        #[test]
        fn a_unit_somebody_is_still_in_is_never_idle() {
            let open = [session("2026-08-01T09:00:00Z", None)];
            assert!(attached(&open));
            assert_eq!(
                last_seen(&open, at("2026-08-01T09:00:00Z"), at("2026-09-07T09:00:00Z")),
                at("2026-09-07T09:00:00Z")
            );
        }

        #[test]
        fn the_clock_reads_from_whichever_signal_is_later() {
            let now = at("2026-09-07T09:00:00Z");
            let ended = [session("2026-08-01T09:00:00Z", Some("2026-09-01T09:00:00Z"))];
            assert_eq!(
                last_seen(&ended, at("2026-08-20T09:00:00Z"), now),
                at("2026-09-01T09:00:00Z")
            );
            assert_eq!(
                last_seen(&ended, at("2026-09-05T09:00:00Z"), now),
                at("2026-09-05T09:00:00Z")
            );
            assert_eq!(last_seen(&[], at("2026-09-05T09:00:00Z"), now), at("2026-09-05T09:00:00Z"));
        }

        #[test]
        fn a_threshold_of_days_is_that_many_days_of_quiet() {
            let now = at("2026-09-07T09:00:00Z");
            assert!(is_idle(at("2026-08-31T08:00:00Z"), now, 7));
            assert!(!is_idle(at("2026-09-01T10:00:00Z"), now, 7));
            assert!(is_idle(now, now, 0), "a threshold of nothing is every unit");
        }
    }
}

/// The journal: the rows an operation writes about itself while it runs.
pub mod journal {
    use rusqlite::{Connection, Row, params};
    use serde::{Deserialize, Serialize};
    use serde_json::Value;

    use crate::Result;
    use crate::lifecycle::owner::Owner;
    use crate::lifecycle::step::{Output, Outputs, Plan, Recovery};
    use crate::model::{HostName, OperationId, Timestamp};
    use crate::store::row;

    const TABLE: &str = "operation";
    const STEP_TABLE: &str = "operation_step";

    const COLUMNS: &str =
        "id, kind, subject, params, recovery, state, host, pid, started_at, ended_at";

    const STEP_COLUMNS: &str = "position, key, state, output, updated_at";

    /// How far an operation got, which is a fact about the row and lives with the rest of
    /// them ([`crate::model::operation`]).
    pub use crate::model::OperationState as State;

    /// How far one step got.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum StepState {
        /// Written down, and being attempted. A step found in this state was interrupted
        /// part-way, so it counts as applied for the purpose of undoing it.
        Applying,
        /// Done.
        Applied,
        /// Taken back.
        Undone,
    }

    impl StepState {
        /// Whether a step in this state may have changed something that needs undoing.
        #[must_use]
        pub const fn may_have_acted(self) -> bool {
            matches!(self, Self::Applying | Self::Applied)
        }
    }

    /// One run of an operation, as the journal has it.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Operation {
        /// Which run this is.
        pub id: OperationId,
        /// Which operation it is: `new`, `reclaim`, and so on.
        pub kind: String,
        /// What it acts on, for the report.
        pub subject: String,
        /// The plan's input, for rebuilding it.
        pub params: Value,
        /// What to do with this run if it was interrupted.
        pub recovery: Recovery,
        /// How far it got.
        pub state: State,
        /// The machine it ran on.
        pub host: HostName,
        /// Its process identifier on that machine.
        pub pid: u32,
        /// When it started.
        pub started_at: Timestamp,
        /// When it reached a state that is not `running`.
        pub ended_at: Option<Timestamp>,
    }

    impl Operation {
        /// The process that started this run.
        #[must_use]
        pub fn owner(&self) -> Owner {
            Owner { host: self.host.clone(), pid: self.pid }
        }
    }

    /// One step of a run, as the journal has it.
    #[derive(Debug, Clone, PartialEq)]
    pub struct StepRecord {
        /// Its place in the plan, counting from zero.
        pub position: u32,
        /// Its key, which is how it is matched to a step of a rebuilt plan.
        pub key: String,
        /// How far it got.
        pub state: StepState,
        /// What it produced for the registry write, when it produced anything.
        pub output: Option<Output>,
        /// When that was last written.
        pub updated_at: Timestamp,
    }

    /// Write down that a run has started, before anything is done.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement, [`crate::Error::StoreEncode`] when
    /// the plan's parameters are not JSON.
    pub fn start(
        conn: &Connection,
        id: OperationId,
        plan: &Plan,
        owner: &Owner,
        at: Timestamp,
    ) -> Result<()> {
        row::write(
            conn,
            "INSERT INTO operation (id, kind, subject, params, recovery, state, host, pid, \
             started_at, ended_at) VALUES (?, ?, ?, ?, ?, 'running', ?, ?, ?, NULL)",
            params![
                id.to_string(),
                plan.kind,
                plan.subject.as_str(),
                row::json_of(&plan.params, "operation parameters")?,
                row::name_of(&plan.recovery, "recovery policy")?,
                owner.host.as_str(),
                owner.pid,
                at.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Record where one step has got to, creating its row the first time.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement.
    pub fn mark_step(conn: &Connection, id: OperationId, step: &StepRecord) -> Result<()> {
        let output = step.output.as_ref().map(|o| row::json_of(o, "step output")).transpose()?;
        row::write(
            conn,
            "INSERT INTO operation_step (operation_id, position, key, state, output, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (operation_id, position) DO UPDATE SET \
             key = excluded.key, state = excluded.state, \
             output = COALESCE(excluded.output, operation_step.output), \
             updated_at = excluded.updated_at",
            params![
                id.to_string(),
                step.position,
                step.key.as_str(),
                row::name_of(&step.state, "step state")?,
                output,
                step.updated_at.unix_seconds(),
            ],
        )?;
        Ok(())
    }

    /// Move a run out of `running`. Runs on the caller's connection, which for a committed
    /// operation is the transaction that also writes the registry rows.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement.
    pub fn finish(conn: &Connection, id: OperationId, state: State, at: Timestamp) -> Result<bool> {
        let changed = row::write(
            conn,
            "UPDATE operation SET state = ?, ended_at = ? WHERE id = ? AND state = 'running'",
            params![row::name_of(&state, "operation state")?, at.unix_seconds(), id.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// One run by identity, `None` when there is no such row.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement, [`crate::Error::StoreRow`] when a
    /// column does not hold a value the model accepts.
    pub fn get(conn: &Connection, id: OperationId) -> Result<Option<Operation>> {
        let sql = format!("SELECT {COLUMNS} FROM operation WHERE id = ?");
        row::one(conn, &sql, params![id.to_string()], decode)
    }

    /// Every run that never finished, oldest first. The read every command makes.
    ///
    /// # Errors
    /// As [`get`].
    pub fn unfinished(conn: &Connection) -> Result<Vec<Operation>> {
        let sql = format!("SELECT {COLUMNS} FROM operation WHERE state = 'running' ORDER BY id");
        row::many(conn, &sql, [], decode)
    }

    /// Every run of one kind that a failed step stopped, newest first.
    ///
    /// # Errors
    /// As [`get`].
    pub fn failed(conn: &Connection, kind: &str) -> Result<Vec<Operation>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM operation WHERE kind = ? AND state = 'failed' ORDER BY id DESC"
        );
        row::many(conn, &sql, params![kind], decode)
    }

    /// Every run in a terminal state, newest first, at most `limit` of them.
    ///
    /// # Errors
    /// As [`get`].
    pub fn recent(conn: &Connection, limit: u32) -> Result<Vec<Operation>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM operation WHERE state <> 'running' ORDER BY id DESC LIMIT ?"
        );
        row::many(conn, &sql, params![limit], decode)
    }

    /// The steps of a run, in plan order.
    ///
    /// # Errors
    /// As [`get`].
    pub fn steps(conn: &Connection, id: OperationId) -> Result<Vec<StepRecord>> {
        let sql = format!(
            "SELECT {STEP_COLUMNS} FROM operation_step WHERE operation_id = ? ORDER BY position"
        );
        row::many(conn, &sql, params![id.to_string()], decode_step)
    }

    fn decode(row: &Row<'_>) -> Result<Operation> {
        Ok(Operation {
            id: row::scalar::<OperationId>(row, TABLE, "id")?,
            kind: row::plain(row, TABLE, "kind")?,
            subject: row::plain(row, TABLE, "subject")?,
            params: row::json(row, TABLE, "params")?,
            recovery: row::name::<Recovery>(row, TABLE, "recovery")?,
            state: row::name::<State>(row, TABLE, "state")?,
            host: row::scalar::<HostName>(row, TABLE, "host")?,
            pid: row::number(row, TABLE, "pid")?,
            started_at: row::stamp(row, TABLE, "started_at")?,
            ended_at: row::stamp_opt(row, TABLE, "ended_at")?,
        })
    }

    /// What the applied steps of a run produced, ready for the run's commit.
    ///
    /// # Errors
    /// As [`get`].
    pub fn outputs(conn: &Connection, id: OperationId) -> Result<Outputs> {
        let mut outputs = Outputs::new();
        for step in steps(conn, id)?.into_iter().filter(|step| step.state == StepState::Applied) {
            if let Some(output) = step.output {
                outputs.record(step.key, output);
            }
        }
        Ok(outputs)
    }

    fn decode_step(row: &Row<'_>) -> Result<StepRecord> {
        Ok(StepRecord {
            position: row::number(row, STEP_TABLE, "position")?,
            key: row::plain(row, STEP_TABLE, "key")?,
            state: row::name::<StepState>(row, STEP_TABLE, "state")?,
            output: row::json_opt(row, STEP_TABLE, "output")?,
            updated_at: row::stamp(row, STEP_TABLE, "updated_at")?,
        })
    }
}

/// `.nodal/id`: the one line in a home that says whose home it is.
pub mod marker {
    use std::path::{Path, PathBuf};

    use crate::env::files::DIR;
    use crate::lifecycle::Step;
    use crate::lifecycle::step::{Output, nothing};
    use crate::model::UnitId;
    use crate::{Error, Result};

    /// The marker file, relative to a home.
    pub const FILE: &str = ".nodal/id";

    /// Where the marker sits inside `home`.
    #[must_use]
    pub fn path(home: &Path) -> PathBuf {
        home.join(FILE)
    }

    /// Write the marker into `home`, creating `.nodal/` if it is not there.
    ///
    /// # Errors
    /// [`Error::Io`] when the directory or the file cannot be written.
    pub fn write(home: &Path, unit: UnitId) -> Result<()> {
        let directory = home.join(DIR);
        std::fs::create_dir_all(&directory).map_err(Error::io(&directory))?;
        let path = path(home);
        std::fs::write(&path, format!("{unit}\n")).map_err(Error::io(&path))
    }

    /// The unit a home says it belongs to, `None` when it carries no marker.
    ///
    /// # Errors
    /// [`Error::Io`] when the file is there and cannot be read, and
    /// [`Error::InvalidValue`] when its content is not a unit identifier.
    pub fn read(home: &Path) -> Result<Option<UnitId>> {
        let path = path(home);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io(&path)(error)),
        };
        UnitId::parse(text.trim()).map(Some)
    }

    /// Insist that `home` is the home of `unit`.
    ///
    /// # Errors
    /// [`Error::HomeUnmarked`] when the directory carries no marker, [`Error::HomeMarkedFor`]
    /// when it carries another unit's, and as [`read`] otherwise.
    pub fn verify(home: &Path, unit: UnitId) -> Result<()> {
        match read(home)? {
            Some(found) if found == unit => Ok(()),
            Some(found) => {
                Err(Error::HomeMarkedFor { home: home.to_path_buf(), found, expected: unit })
            }
            None => Err(Error::HomeUnmarked { home: home.to_path_buf() }),
        }
    }

    /// Remove the marker. Removing one that is not there is not a failure.
    ///
    /// # Errors
    /// [`Error::Io`] when the file is there and cannot be removed.
    pub fn remove(home: &Path) -> Result<()> {
        let path = path(home);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io(&path)(error)),
        }
    }

    /// Writing a home's marker as one step of an operation.
    pub struct WriteMarker {
        /// The home the marker goes in.
        pub home: PathBuf,
        /// The unit the home belongs to.
        pub unit: UnitId,
    }

    impl Step for WriteMarker {
        fn key(&self) -> String {
            String::from("home.marker")
        }

        fn apply(&self) -> Result<Output> {
            write(&self.home, self.unit)?;
            Ok(nothing())
        }

        fn undo(&self) -> Result<()> {
            remove(&self.home)
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use tempfile::TempDir;

        use super::{read, remove, verify, write};
        use crate::model::UnitId;

        fn unit(last: char) -> UnitId {
            format!("01J8Z6H000000000000000000{last}").parse().unwrap()
        }

        #[test]
        fn a_marked_home_reads_back_as_its_own_unit() {
            let dir = TempDir::new().unwrap();
            write(dir.path(), unit('1')).unwrap();
            write(dir.path(), unit('1')).unwrap();
            assert_eq!(read(dir.path()).unwrap(), Some(unit('1')));
            verify(dir.path(), unit('1')).unwrap();
        }

        #[test]
        fn another_units_home_is_refused_and_an_unmarked_one_is_named() {
            let dir = TempDir::new().unwrap();
            assert!(verify(dir.path(), unit('1')).unwrap_err().to_string().contains("no marker"));
            write(dir.path(), unit('2')).unwrap();
            let error = verify(dir.path(), unit('1')).unwrap_err();
            assert!(error.to_string().contains(&unit('2').to_string()), "{error}");
        }

        #[test]
        fn removing_a_marker_that_is_not_there_is_not_a_failure() {
            let dir = TempDir::new().unwrap();
            remove(dir.path()).unwrap();
            write(dir.path(), unit('3')).unwrap();
            remove(dir.path()).unwrap();
            assert_eq!(read(dir.path()).unwrap(), None);
        }
    }
}

/// Whose run an operation is, and whether that run is still going.
pub mod owner {
    use crate::model::HostName;

    /// The process that started an operation.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Owner {
        /// The machine it ran on. Process identifiers only mean anything on their own host.
        pub host: HostName,
        /// Its process identifier on that host.
        pub pid: u32,
    }

    impl Owner {
        /// This process.
        #[must_use]
        pub fn current() -> Self {
            Self { host: HostName::current(), pid: std::process::id() }
        }

        /// What this owner is to the process asking.
        #[must_use]
        pub fn state(&self, asking: &Self) -> Liveness {
            if self.host != asking.host {
                return Liveness::Elsewhere;
            }
            if self.pid == asking.pid || is_running(self.pid) {
                return Liveness::Running;
            }
            Liveness::Gone
        }
    }

    /// What became of the process that started an operation.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Liveness {
        /// Still there. Its operation is in flight and must be left alone.
        Running,
        /// On another machine, where this process can neither see it nor undo its work.
        Elsewhere,
        /// Gone. Whatever it left half done is ours to resolve.
        Gone,
    }

    #[cfg(unix)]
    fn is_running(pid: u32) -> bool {
        let Ok(pid) = i32::try_from(pid) else { return false };
        // SAFETY: `kill` with signal zero delivers nothing; it only reports whether the
        // process could be signalled. No pointer is involved.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    #[cfg(not(unix))]
    fn is_running(_pid: u32) -> bool {
        true
    }

    #[cfg(test)]
    mod tests {
        use super::{Liveness, Owner, is_running};
        use crate::model::HostName;

        #[test]
        fn this_process_is_running() {
            assert!(is_running(std::process::id()));
        }

        #[test]
        fn a_host_name_is_always_produced() {
            assert_ne!(HostName::current().as_str(), "");
        }

        #[test]
        fn another_machines_run_is_never_ours_to_resolve() {
            let here = Owner::current();
            let Ok(elsewhere_host) = HostName::parse("some-other-machine") else {
                unreachable!("a token host name parses")
            };
            let there = Owner { host: elsewhere_host, pid: here.pid };
            assert_eq!(there.state(&here), Liveness::Elsewhere);
        }

        #[test]
        fn our_own_run_reads_as_running() {
            let here = Owner::current();
            assert_eq!(here.state(&here), Liveness::Running);
        }
    }
}

/// When a unit changes state on its own, and the two signals that decide it.
pub mod states {
    use rusqlite::Connection;

    use std::path::Path;

    use crate::Result;
    use crate::git::{Divergence, Git, Integration};
    use crate::model::{Timestamp, UnitStatus};
    use crate::output::view::UnitRow;
    use crate::store::units;

    /// What this home's own record of its own pushes says about one branch.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct OnRemote {
        /// The remotes the home names. Empty means there is nowhere it could have pushed to, so
        /// nothing about the work is out where other people can see it.
        pub remotes: Vec<String>,
        /// Whether a remote-tracking ref in this home reaches every commit of the branch.
        pub seen_on_remote: bool,
    }

    /// Whether the branch has work of its own that the base has taken.
    #[must_use]
    pub const fn has_landed(integration: Integration, divergence: Divergence) -> bool {
        integration.is_integrated() && divergence.ahead > 0
    }

    /// Whether these readings say the unit's work has landed somewhere other people see.
    #[must_use]
    pub fn is_merged(
        status: UnitStatus,
        integration: Integration,
        divergence: Divergence,
        out_there: &OnRemote,
    ) -> bool {
        matches!(status, UnitStatus::Open | UnitStatus::Review)
            && has_landed(integration, divergence)
            && !out_there.remotes.is_empty()
            && out_there.seen_on_remote
    }

    /// Record every row whose work has landed as merged, and show it so.
    pub fn settle(conn: &Connection, rows: &mut [UnitRow], now: Timestamp) -> Vec<String> {
        let mut notes = Vec::new();
        for row in rows {
            match flip(conn, row, now) {
                Ok(true) => row.status = UnitStatus::Merged,
                Ok(false) => {}
                Err(error) => notes.push(format!("{}: {error}", row.slug)),
            }
        }
        notes
    }

    fn flip(conn: &Connection, row: &UnitRow, now: Timestamp) -> Result<bool> {
        let Some(work) = row.work.as_ref().filter(|work| has_landed(work.integration, work.main))
        else {
            return Ok(false);
        };
        let Some(home) = row.environment.as_ref().map(|environment| &environment.home) else {
            return Ok(false);
        };
        let out_there = out_there(home, row.branch.as_str())?;
        if !is_merged(row.status, work.integration, work.main, &out_there) {
            return Ok(false);
        }
        units::update_status(conn, row.id, UnitStatus::Merged, now)
    }

    fn out_there(home: &Path, branch: &str) -> Result<OnRemote> {
        let git = Git::at(home);
        let remotes = git.remotes()?;
        if remotes.is_empty() {
            return Ok(OnRemote { remotes, seen_on_remote: false });
        }
        let seen = git.seen_on_remotes()?;
        Ok(OnRemote { remotes, seen_on_remote: git.count_outside(branch, &seen)? == 0 })
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::expect_used, reason = "tests fail by panicking")]

        use super::{OnRemote, is_merged};
        use crate::git::integration::Reason;
        use crate::git::{Divergence, Integration};
        use crate::model::UnitStatus;

        fn out_there(remotes: &[&str], seen_on_remote: bool) -> OnRemote {
            OnRemote {
                remotes: remotes.iter().map(|name| (*name).to_owned()).collect(),
                seen_on_remote,
            }
        }

        const fn ahead(commits: u32) -> Divergence {
            Divergence { ahead: commits, behind: 0 }
        }

        #[test]
        fn work_that_is_on_the_base_and_on_a_remote_is_merged() {
            assert!(is_merged(
                UnitStatus::Review,
                Integration::Integrated(Reason::Absorbed),
                ahead(1),
                &out_there(&["origin"], true)
            ));
        }

        #[test]
        fn a_squash_absorbed_unit_is_merged_although_no_commit_of_it_is_on_the_base() {
            assert!(is_merged(
                UnitStatus::Review,
                Integration::Integrated(Reason::Absorbed),
                ahead(3),
                &out_there(&["origin"], true)
            ));
        }

        #[test]
        fn a_unit_that_has_committed_nothing_is_never_merged() {
            let nothing = Divergence { ahead: 0, behind: 0 };
            let moved_on = Divergence { ahead: 0, behind: 12 };
            for divergence in [nothing, moved_on] {
                assert!(!is_merged(
                    UnitStatus::Open,
                    Integration::Integrated(Reason::Ancestor),
                    divergence,
                    &out_there(&["origin"], true)
                ));
            }
        }

        #[test]
        fn work_nobody_else_has_is_not_merged_however_integrated_it_looks() {
            let integrated = Integration::Integrated(Reason::Absorbed);
            assert!(!is_merged(
                UnitStatus::Open,
                integrated,
                ahead(1),
                &out_there(&["origin"], false)
            ));
            assert!(!is_merged(UnitStatus::Open, integrated, ahead(1), &out_there(&[], true)));
        }

        #[test]
        fn a_branch_the_base_does_not_carry_is_not_merged_however_pushed_it_is() {
            for verdict in [Integration::Open, Integration::Conflict, Integration::Unknown] {
                assert!(!is_merged(
                    UnitStatus::Open,
                    verdict,
                    ahead(1),
                    &out_there(&["origin"], true)
                ));
            }
        }

        #[test]
        fn a_unit_that_is_already_past_this_is_not_flipped_again() {
            let integrated = Integration::Integrated(Reason::Absorbed);
            for status in [UnitStatus::Merged, UnitStatus::Archived] {
                assert!(!is_merged(status, integrated, ahead(1), &out_there(&["origin"], true)));
            }
        }
    }
}

/// What an operation is made of: idempotent steps, and the registry write that ends it.
pub mod step {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use rusqlite::Transaction;
    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Serialize};
    use serde_json::Value;

    use crate::model::UnitId;
    use crate::{Error, Result};

    /// What one step hands to the registry write that ends the operation.
    pub type Output = Value;

    /// The answer of a step that learned nothing the commit needs.
    #[must_use]
    pub const fn nothing() -> Output {
        Value::Null
    }

    /// One unit of work in a [`Plan`], with the change that takes it back.
    pub trait Step {
        /// Stable journal key for this step.
        fn key(&self) -> String;

        /// Execute this step and return its persisted output value.
        ///
        /// # Errors
        /// Propagates step-specific failures.
        fn apply(&self) -> Result<Output>;

        /// Undo the effect of [`Step::apply`].
        ///
        /// # Errors
        /// Propagates rollback failures.
        fn undo(&self) -> Result<()>;
    }

    /// What to do with an operation whose process died before it finished.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Recovery {
        /// Carry on from where it stopped. For operations whose steps are expensive to
        /// redo — building a base, restoring a snapshot — and whose half-done state is
        /// harmless to leave in place for the moments before the next command.
        Resume,
        /// Undo what was applied and leave nothing behind. The default, and what every
        /// operation that creates something a user can see should choose: a home directory
        /// that exists but has no registry row is worse than no home directory.
        RollBack,
    }

    /// What every step of a run produced, by step key.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Outputs(BTreeMap<String, Output>);

    impl Outputs {
        /// An empty set, which is what a plan that has not run yet produced.
        #[must_use]
        pub fn new() -> Self {
            Self(BTreeMap::new())
        }

        /// Record what one step produced. [`nothing`] is not recorded: a step with nothing
        /// to say is indistinguishable from a step that has not run, and both are absent.
        pub fn record(&mut self, key: String, output: Output) {
            if output.is_null() {
                return;
            }
            self.0.insert(key, output);
        }

        /// What one step produced, as the type the commit expects it in.
        ///
        /// # Errors
        /// [`Error::InvalidValue`] when a value is there but is not what the commit asked
        /// for. This is a build reading a journal an older build wrote, and guessing at it
        /// is how a resumed run stops being the run it is resuming.
        pub fn read<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
            let Some(value) = self.0.get(key) else { return Ok(None) };
            serde_json::from_value(value.clone())
                .map(Some)
                .map_err(|_| Error::InvalidValue { kind: "step output", value: key.to_owned() })
        }

        /// Whether any step recorded anything.
        #[must_use]
        pub fn is_empty(&self) -> bool {
            self.0.is_empty()
        }
    }

    /// The registry write that finishes an operation.
    pub type Commit = Box<dyn Fn(&Transaction<'_>, &Outputs) -> Result<Output>>;

    /// An operation as a list of steps and the registry write that finishes it.
    pub struct Plan {
        /// Which operation this is: `new`, `reclaim`, and so on. Matches the `kind` of the
        /// [`crate::lifecycle::Rebuild`] that can rebuild it.
        pub kind: &'static str,
        /// What the operation acts on, in the words a report uses. For a person reading
        /// "rolled back new (fix-worker-import)", this is the part in brackets.
        pub subject: String,
        /// The plan's own input, as JSON. Written to the journal and handed back to
        /// [`crate::lifecycle::Rebuild::rebuild`] unchanged.
        pub params: Value,
        /// What to do with a run of this plan that was interrupted.
        pub recovery: Recovery,
        /// The work, in the order it is applied and the reverse of the order it is undone.
        pub steps: Vec<Box<dyn Step>>,
        /// The registry rows the operation adds, written once at the end.
        pub commit: Commit,
        /// The home to record before the first step runs, for an operation that changes
        /// one. `None` for an operation that adds a home rather than changing one.
        pub records: Option<Records>,
    }

    /// The home a mutating plan records before it touches anything.
    #[derive(Debug, Clone)]
    pub struct Records {
        /// The unit whose namespace the ref goes in.
        pub unit: UnitId,
        /// The home to commit. A path that is not a repository is nothing to record, which
        /// is not a failure.
        pub home: PathBuf,
    }

    impl Plan {
        /// A plan that rolls back if it is interrupted, which is what almost every
        /// operation wants.
        #[must_use]
        pub fn new(kind: &'static str, subject: String, params: Value, commit: Commit) -> Self {
            Self {
                kind,
                subject,
                params,
                recovery: Recovery::RollBack,
                steps: Vec::new(),
                commit,
                records: None,
            }
        }

        /// Add a step to the end of the plan.
        #[must_use]
        pub fn then(mut self, step: impl Step + 'static) -> Self {
            self.steps.push(Box::new(step));
            self
        }

        /// Record this home before the first step of the plan runs.
        #[must_use]
        pub fn recording(mut self, unit: UnitId, home: PathBuf) -> Self {
            self.records = Some(Records { unit, home });
            self
        }

        /// Choose what happens to an interrupted run of this plan.
        #[must_use]
        pub fn recovering(mut self, recovery: Recovery) -> Self {
            self.recovery = recovery;
            self
        }

        /// The key of every step, in order. What the journal records.
        #[must_use]
        pub fn keys(&self) -> Vec<String> {
            self.steps.iter().map(|step| step.key()).collect()
        }
    }

    impl core::fmt::Debug for Plan {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("Plan")
                .field("kind", &self.kind)
                .field("subject", &self.subject)
                .field("recovery", &self.recovery)
                .field("steps", &self.keys())
                .finish_non_exhaustive()
        }
    }
}

/// The values a hook command may name, and the substitution that fills them in.
pub mod template {
    use std::path::Path;

    use crate::Result;
    use crate::error::Error;
    use crate::lifecycle::hooks::{Context, Phase};
    use crate::model::BranchName;
    use crate::services::ports;

    const REFUSED: &[char] = &[
        '\'', '"', '`', '$', ';', '&', '|', '<', '>', '(', ')', '\\', '{', '}', '*', '?', '[', ']',
        '\n', '\r',
    ];

    /// What a variable's value is called in the text, and what it is filled in with.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Variables {
        /// The branch the unit owns.
        branch: String,
        /// The project's own checkout.
        repo_root: String,
        /// The unit's home.
        unit_path: String,
        /// The port the branch hashes to.
        hash_port: String,
        /// The branch as an identifier.
        sanitize: String,
    }

    impl Variables {
        /// The values one hook context gives.
        ///
        /// # Errors
        /// [`Error::InvalidValue`] when the branch could not be hashed to a port.
        pub fn of(context: &Context) -> Result<Self> {
            Self::about(&context.branch, &context.source, &context.root)
        }

        /// The same values, from the three facts they are made of.
        ///
        /// # Errors
        /// [`Error::InvalidValue`] when the branch could not be hashed to a port.
        pub fn about(branch: &BranchName, source: &Path, root: &Path) -> Result<Self> {
            let branch = branch.to_string();
            Ok(Self {
                hash_port: ports::hashed(&branch)?.to_string(),
                sanitize: sanitize(&branch),
                repo_root: source.to_string_lossy().into_owned(),
                unit_path: root.to_string_lossy().into_owned(),
                branch,
            })
        }

        /// Every name and the value it stands for, in the order the contract lists them.
        #[must_use]
        pub fn pairs(&self) -> [(&'static str, &str); 5] {
            [
                ("branch", self.branch.as_str()),
                ("repo_root", self.repo_root.as_str()),
                ("unit_path", self.unit_path.as_str()),
                ("hash_port", self.hash_port.as_str()),
                ("sanitize", self.sanitize.as_str()),
            ]
        }

        /// Fill every name this command uses, and refuse a value that would become syntax.
        ///
        /// # Errors
        /// [`Error::HookVariable`] when a value the command asks for holds a character
        /// `sh` would read as syntax.
        pub fn expand(&self, phase: Phase, command: &str) -> Result<String> {
            let mut filled = command.to_owned();
            for (name, value) in self.pairs() {
                let placeholder = format!("{{{name}}}");
                if !filled.contains(&placeholder) {
                    continue;
                }
                if let Some(found) = value.chars().find(|char| REFUSED.contains(char)) {
                    return Err(Error::HookVariable {
                        phase,
                        variable: name,
                        value: value.to_owned(),
                        character: found,
                    });
                }
                filled = filled.replace(&placeholder, value);
            }
            Ok(filled)
        }
    }

    fn sanitize(branch: &str) -> String {
        let mut out = String::with_capacity(branch.len());
        for char in branch.chars() {
            if char.is_ascii_alphanumeric() {
                out.extend(char.to_lowercase());
            } else if !out.ends_with('_') {
                out.push('_');
            }
        }
        out.trim_matches('_').to_owned()
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{Variables, sanitize};
        use crate::lifecycle::hooks::{Context, Phase};
        use crate::model::{BranchName, Slug};

        fn context(branch: &str) -> Context {
            Context {
                source: "/p".into(),
                root: "/h".into(),
                unit: "01J8Z6H0000000000000000001".parse().unwrap(),
                slug: Slug::parse("worker-import").unwrap(),
                branch: BranchName::parse(branch).unwrap(),
                parent: None,
                environment: "01J8Z6H0000000000000000002".parse().unwrap(),
            }
        }

        #[test]
        fn every_name_is_filled_in_wherever_it_appears() {
            let variables = Variables::of(&context("nodal/worker-import")).unwrap();
            let filled = variables
                .expand(
                    Phase::PreMerge,
                    "echo {branch} {repo_root} {unit_path} {sanitize} {branch}",
                )
                .unwrap();
            assert_eq!(
                filled,
                "echo nodal/worker-import /p /h nodal_worker_import nodal/worker-import"
            );
        }

        #[test]
        fn a_name_nobody_defined_is_left_as_the_project_wrote_it() {
            let variables = Variables::of(&context("main")).unwrap();
            assert_eq!(
                variables.expand(Phase::PreNew, "echo {codename}").unwrap(),
                "echo {codename}"
            );
        }

        #[test]
        fn one_branch_always_hashes_to_the_same_port_and_two_rarely_share_one() {
            let port = |branch: &str| {
                Variables::of(&context(branch))
                    .unwrap()
                    .expand(Phase::PreNew, "{hash_port}")
                    .unwrap()
            };
            assert_eq!(port("nodal/worker-import"), port("nodal/worker-import"));
            assert_ne!(port("nodal/worker-import"), port("nodal/other"));
        }

        #[test]
        fn a_value_that_would_become_shell_syntax_refuses_the_hook() {
            let variables = Variables::of(&context("nodal/$(id)")).unwrap();
            let refused = variables.expand(Phase::PreMerge, "echo {branch}").unwrap_err();
            let told = refused.to_string();
            assert!(told.contains("pre_merge"), "{told}");
            assert!(told.contains("branch"), "{told}");
            assert_eq!(
                variables.expand(Phase::PreMerge, "echo {sanitize}").unwrap(),
                "echo nodal_id"
            );
        }

        #[test]
        fn a_sanitised_branch_is_an_identifier_and_nothing_else() {
            assert_eq!(sanitize("nodal/Fix-Worker.Import"), "nodal_fix_worker_import");
            assert_eq!(sanitize("--lead--"), "lead");
            assert_eq!(sanitize("--"), "");
            assert_eq!(sanitize("a"), "a");
        }
    }
}
