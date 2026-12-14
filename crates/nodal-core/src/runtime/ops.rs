//! Consolidated submodules for `crates/nodal-core/src/runtime`.

/// Who is running this: a person at a terminal, or an agent.
pub mod actor {
    use std::collections::BTreeMap;

    use crate::Result;
    use crate::model::{Actor, ActorKind, ActorName};

    /// The variable that names the actor outright: an agent's own name.
    pub const OVERRIDE: &str = "NODAL_ACTOR";

    /// The variable a shell leaves that names the person.
    pub const USER: &str = "USER";

    /// What an actor is called when nothing at all says.
    pub const UNKNOWN: &str = "unknown";

    struct Signal {
        /// The variable name to look for. Its value is never read.
        var: &'static str,
        /// What the agent is called in a report and in an event.
        name: &'static str,
    }

    const SIGNALS: &[Signal] = &[
        Signal { var: "CLAUDECODE", name: "claude-code" },
        Signal { var: "CLAUDE_CODE_ENTRYPOINT", name: "claude-code" },
        Signal { var: "CODEX_SANDBOX", name: "codex" },
        Signal { var: "CURSOR_AGENT", name: "cursor" },
        Signal { var: "AIDER_MODEL", name: "aider" },
    ];

    /// Every variable name this module reads, so that a process scan can keep those and
    /// discard the rest of an environment it had to look at.
    #[must_use]
    pub fn signal_names() -> Vec<&'static str> {
        let mut names = vec![OVERRIDE, USER];
        names.extend(SIGNALS.iter().map(|signal| signal.var));
        names
    }

    /// The actor a set of variables describes.
    ///
    /// # Errors
    /// [`crate::Error::InvalidValue`], which cannot happen while [`UNKNOWN`] is a name the
    /// model accepts: an unprintable name falls back to it rather than failing.
    pub fn from_vars(vars: &BTreeMap<String, String>) -> Result<Actor> {
        let lookup =
            |name: &str| vars.get(name).map(String::as_str).filter(|text| !text.is_empty());
        if let Some(named) = lookup(OVERRIDE).and_then(|text| ActorName::parse(text).ok()) {
            return Ok(Actor { kind: ActorKind::Agent, name: named });
        }
        if let Some(agent) = SIGNALS.iter().find(|signal| lookup(signal.var).is_some()) {
            return Ok(Actor { kind: ActorKind::Agent, name: name_or_unknown(agent.name)? });
        }
        let person = lookup(USER).unwrap_or(UNKNOWN);
        Ok(Actor { kind: ActorKind::Human, name: name_or_unknown(person)? })
    }

    /// The actor of the process that is running now.
    ///
    /// # Errors
    /// As [`from_vars`].
    pub fn current() -> Result<Actor> {
        let vars = signal_names()
            .into_iter()
            .filter_map(|name| Some((name.to_owned(), std::env::var(name).ok()?)))
            .collect();
        from_vars(&vars)
    }

    fn name_or_unknown(text: &str) -> Result<ActorName> {
        ActorName::parse(text).or_else(|_| ActorName::parse(UNKNOWN))
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::collections::BTreeMap;

        use super::{OVERRIDE, USER, from_vars};
        use crate::model::ActorKind;

        fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
            pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
        }

        #[test]
        fn the_explicit_answer_wins() {
            let actor = from_vars(&vars(&[(OVERRIDE, "claude-code"), (USER, "josh")])).unwrap();
            assert_eq!(actor.kind, ActorKind::Agent);
            assert_eq!(actor.name.as_str(), "claude-code");
        }

        #[test]
        fn an_agents_own_variable_names_it() {
            let actor = from_vars(&vars(&[("CLAUDECODE", "1"), (USER, "josh")])).unwrap();
            assert_eq!(actor.kind, ActorKind::Agent);
            assert_eq!(actor.name.as_str(), "claude-code");
        }

        #[test]
        fn a_shell_with_no_agent_in_it_is_a_person() {
            let actor = from_vars(&vars(&[(USER, "josh")])).unwrap();
            assert_eq!(actor.kind, ActorKind::Human);
            assert_eq!(actor.name.as_str(), "josh");
        }
    }
}

/// Entering a unit: which home a target names, and how a shell is asked to go there.
pub mod entry {
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;

    use crate::model::{Project, Slug, Unit};
    use crate::store::{environments, projects, units};
    use crate::{Error, Result};

    /// The variable naming the file a waiting shell reads a directory from.
    pub const CD_FILE_VAR: &str = "NODAL_CD_FILE";

    /// Ask the shell that is waiting, if one is, to enter `home`.
    ///
    /// # Errors
    /// [`Error::Io`] when the file the shell named cannot be written.
    pub fn ask_to_enter(home: &Path) -> Result<bool> {
        let Some(path) = std::env::var_os(CD_FILE_VAR).filter(|value| !value.is_empty()) else {
            return Ok(false);
        };
        let path = PathBuf::from(path);
        std::fs::write(&path, home.as_os_str().as_encoded_bytes()).map_err(Error::io(&path))?;
        Ok(true)
    }

    /// The home a target names.
    ///
    /// # Errors
    /// [`Error::NotAHome`] when a directory is in no home, [`Error::UnitNotFound`] when no
    /// unit has that slug, [`Error::UnitAmbiguous`] when two projects have one, and
    /// [`Error::UnitNotMaterialized`] when the unit has no home on any host.
    pub fn home(target: Option<&str>, cwd: &Path, conn: &Connection) -> Result<PathBuf> {
        let Some(target) = target else {
            return crate::env::files::find_home(cwd);
        };
        let path = Path::new(target);
        if path.is_dir() {
            return crate::env::files::find_home(path);
        }
        home_of_unit(conn, &Slug::parse(target)?, cwd)
    }

    /// The home of the unit `slug` names.
    ///
    /// # Errors
    /// As [`home`].
    pub fn home_of_unit(conn: &Connection, slug: &Slug, cwd: &Path) -> Result<PathBuf> {
        materialized_home(conn, &unit_of(conn, slug, cwd)?)
    }

    /// The unit a target names: a slug, or the unit the working directory is in.
    ///
    /// # Errors
    /// [`Error::NotAHome`] when no target was given and the working directory is in no
    /// home, and as [`home_of_unit`] otherwise.
    pub fn unit_named(conn: &Connection, target: Option<&str>, cwd: &Path) -> Result<Unit> {
        let Some(target) = target else { return unit_here(conn, cwd) };
        let path = Path::new(target);
        if path.is_dir() {
            return unit_here(conn, path);
        }
        unit_of(conn, &Slug::parse(target)?, cwd)
    }

    /// The unit and the project a home belongs to, when the registry knows both.
    ///
    /// # Errors
    /// [`Error::Store`] when the registry could not be read.
    pub fn registered(conn: &Connection, home: &Path) -> Result<Option<(Unit, Project)>> {
        let Some(marked) = crate::lifecycle::marker::read(home)? else { return Ok(None) };
        let Some(unit) = units::get(conn, marked)? else { return Ok(None) };
        let Some(project) = projects::get(conn, unit.project_id)? else { return Ok(None) };
        Ok(Some((unit, project)))
    }

    fn unit_here(conn: &Connection, cwd: &Path) -> Result<Unit> {
        let home = crate::env::files::find_home(cwd)?;
        let id = crate::lifecycle::marker::read(&home)?
            .ok_or_else(|| Error::HomeUnmarked { home: home.clone() })?;
        units::get(conn, id)?
            .ok_or_else(|| Error::StoreMissingRow { table: "unit", id: id.to_string() })
    }

    fn unit_of(conn: &Connection, slug: &Slug, cwd: &Path) -> Result<Unit> {
        let unit = match project_at(conn, cwd)? {
            Some(project) => units::find_by_slug(conn, project.id, slug)?,
            None => None,
        };
        match unit {
            Some(unit) => Ok(unit),
            None => search_every_project(conn, slug),
        }
    }

    /// The project a directory belongs to, if the registry knows one.
    ///
    /// # Errors
    /// [`Error::Store`] when the registry could not be read.
    pub fn project_at(conn: &Connection, path: &Path) -> Result<Option<Project>> {
        if let Some(project) = project_of_home(conn, path)? {
            return Ok(Some(project));
        }
        let resolved = crate::paths::resolve(path);
        if let Some(project) = project_of_ancestor(conn, &resolved)? {
            return Ok(Some(project));
        }
        if resolved == path {
            return Ok(None);
        }
        project_of_ancestor(conn, path)
    }

    /// The project a unit belongs to.
    ///
    /// # Errors
    /// [`Error::StoreMissingRow`] when the registry holds the unit and not its project,
    /// which is a registry that has lost a row rather than a question with no answer.
    pub fn project_of_unit(conn: &Connection, unit: &Unit) -> Result<Project> {
        projects::get(conn, unit.project_id)?.ok_or_else(|| Error::StoreMissingRow {
            table: "project",
            id: unit.project_id.to_string(),
        })
    }

    /// The root of the project a directory is in **as the disk declares it**: the nearest
    /// directory at or above `path` that holds a `nodal.toml`.
    #[must_use]
    pub fn declared_at(path: &Path) -> Option<PathBuf> {
        path.ancestors()
            .find(|directory| directory.join(crate::recipe::FILE_NAME).is_file())
            .map(Path::to_path_buf)
    }

    fn project_of_ancestor(conn: &Connection, path: &Path) -> Result<Option<Project>> {
        crate::lifecycle::identity::project_containing(conn, path)
    }

    fn project_of_home(conn: &Connection, path: &Path) -> Result<Option<Project>> {
        let Ok(home) = crate::env::files::find_home(path) else {
            return Ok(None);
        };
        let Some(marked) = crate::lifecycle::marker::read(&home)? else {
            return Ok(None);
        };
        let Some(unit) = units::get(conn, marked)? else {
            return Ok(None);
        };
        projects::get(conn, unit.project_id)
    }

    fn search_every_project(conn: &Connection, slug: &Slug) -> Result<Unit> {
        let mut found: Vec<(Project, Unit)> = Vec::new();
        for project in projects::list(conn)? {
            if let Some(unit) = units::find_by_slug(conn, project.id, slug)? {
                found.push((project, unit));
            }
        }
        match found.len() {
            0 => Err(Error::UnitNotFound { slug: slug.to_string() }),
            1 => Ok(found.remove(0).1),
            _ => Err(Error::UnitAmbiguous {
                slug: slug.to_string(),
                projects: found.iter().map(|(project, _)| project.name.to_string()).collect(),
            }),
        }
    }

    fn materialized_home(conn: &Connection, unit: &Unit) -> Result<PathBuf> {
        environments::latest_for_unit(conn, unit.id)?
            .map(|environment| environment.home)
            .ok_or_else(|| Error::UnitNotMaterialized { slug: unit.slug.to_string() })
    }
}

/// Why a unit is as it is: the decisions behind one home, read back out of the record.
pub mod explain {
    use rusqlite::Connection;

    use crate::env::files;
    use crate::model::manifest::Origin as EnvOrigin;
    use crate::model::{Environment, Project, RefName, Timestamp, Unit};
    use crate::output::view::explain::{
        Exclusion, Explained, Invalidation, Origin, PortLine, StandInLine,
    };
    use crate::recipe;
    use crate::store::{bases, environments, events, port_blocks};
    use crate::workspace::exclude;
    use crate::workspace::relocate::INVALIDATE;
    use crate::{Error, Result};

    const RELOCATOR: &str = "relocator";

    const BY_NODAL: &str = "nodal";
    const BY_PROJECT: &str = "project";

    const RECIPE_REASON: &str = "named by the project in base.exclude";

    /// Why one unit is as it is.
    ///
    /// # Errors
    /// [`Error::UnitNotMaterialized`] when the unit has no home on any host, and whatever
    /// the registry or the recipe reader reported.
    pub fn explain(
        conn: &Connection,
        project: &Project,
        unit: &Unit,
        now: Timestamp,
    ) -> Result<Explained> {
        let environment = environments::latest_for_unit(conn, unit.id)?
            .ok_or_else(|| Error::UnitNotMaterialized { slug: unit.slug.to_string() })?;
        let origin = origin_of(conn, &environment)?;
        Ok(Explained {
            now,
            slug: unit.slug.clone(),
            home: Some(environment.home.clone()),
            excluded: excluded(project, &origin)?,
            invalidated: invalidated(conn, unit)?,
            ports: ports(conn, project, &environment)?,
            stand_ins: stand_ins(conn, project, &environment),
            origin,
        })
    }

    fn origin_of(conn: &Connection, environment: &Environment) -> Result<Origin> {
        if !environment.managed {
            return Ok(Origin::Adopted { root: true });
        }
        let Some(id) = environment.base_id else {
            return Ok(Origin::Unrecorded {
                why: String::from("the registry records no base for this home"),
            });
        };
        let Some(base) = bases::get(conn, id)? else {
            return Ok(Origin::Unrecorded {
                why: format!("base {id} is no longer in the registry; it has been collected"),
            });
        };
        Ok(Origin::Cloned {
            base: base.id,
            path: base.path,
            fingerprint: base.ws_fingerprint,
            platform: base.platform,
            commit: base.commit,
            built_at: base.built_at,
        })
    }

    fn excluded(project: &Project, origin: &Origin) -> Result<Vec<Exclusion>> {
        if matches!(origin, Origin::Adopted { .. }) {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Exclusion> = exclude::ROWS
            .iter()
            .filter(|row| !row.keep)
            .map(|row| Exclusion {
                path: row.path.to_owned(),
                reason: row.reason.to_owned(),
                decided_by: String::from(BY_NODAL),
            })
            .collect();
        for path in &recipe::load(&project.root)?.recipe.base.exclude {
            rows.push(Exclusion {
                path: path.display().to_string(),
                reason: String::from(RECIPE_REASON),
                decided_by: String::from(BY_PROJECT),
            });
        }
        Ok(rows)
    }

    fn invalidated(conn: &Connection, unit: &Unit) -> Result<Vec<Invalidation>> {
        let relocator = RefName::parse(RELOCATOR)?;
        let from = RefName::parse("from")?;
        let removed = RefName::parse("removed")?;
        Ok(events::list_for_unit(conn, unit.id)?
            .into_iter()
            .filter(|event| event.refs.get(&relocator).is_some_and(|name| name == INVALIDATE))
            .map(|event| Invalidation {
                at: event.ts,
                removed: event.refs.get(&removed).cloned().unwrap_or_default(),
                from: event.refs.get(&from).cloned().unwrap_or_default(),
                body: event.body,
            })
            .collect())
    }

    fn ports(
        conn: &Connection,
        project: &Project,
        environment: &Environment,
    ) -> Result<Vec<PortLine>> {
        let block = port_blocks::get(conn, project.id)?;
        let source = match block {
            Some(block) => format!(
                "the block {first}–{last} this project was granted",
                first = block.first,
                last = block.last
            ),
            None => String::from("a block this project no longer holds"),
        };
        Ok(environment
            .ports
            .0
            .iter()
            .map(|(name, port)| PortLine {
                name: name.to_string(),
                port: *port,
                source: source.clone(),
            })
            .collect())
    }

    fn stand_ins(
        conn: &Connection,
        project: &Project,
        environment: &Environment,
    ) -> Option<Vec<StandInLine>> {
        let manifest = files::read_manifest(&environment.home).ok()?;
        let source = match port_blocks::get(conn, project.id) {
            Ok(Some(block)) => format!(
                "nodal, at create: no adapter produced it, so the value is derived from the \
                 unit's handle and a port of the block {first}\u{2013}{last}",
                first = block.first,
                last = block.last
            ),
            Ok(None) | Err(_) => String::from(
                "nodal, at create: no adapter produced it, so the value is derived from the \
                 unit's handle and a port of the project's block",
            ),
        };
        Some(
            manifest
                .env
                .iter()
                .filter(|(_, origin)| **origin == EnvOrigin::StandIn)
                .map(|(name, _)| StandInLine { name: name.to_string(), source: source.clone() })
                .collect(),
        )
    }
}

/// Stating a handoff: what one actor leaves for whoever continues a unit.
pub mod handoff {
    use rusqlite::Connection;

    use crate::model::{Environment, Epistemic, Event, EventId, EventKind, Timestamp, Unit};
    use crate::output::view::EventLog;
    use crate::runtime::actor;
    use crate::store::{environments, events};
    use crate::{Error, Result};

    /// Record a handoff on a unit and answer with the event that was written.
    ///
    /// # Errors
    /// [`Error::Empty`] when the body says nothing, and [`Error::Store`] when the event
    /// could not be written.
    pub fn state(conn: &Connection, unit: &Unit, body: &str) -> Result<EventLog> {
        let body = body.trim();
        if body.is_empty() {
            return Err(Error::EmptyHandoff { slug: unit.slug.to_string() });
        }
        let now = Timestamp::now();
        let event = Event {
            id: EventId::from_ulid(ulid::Ulid::new()),
            unit: unit.id,
            environment: newest(conn, unit)?.map(|environment| environment.id),
            ts: now,
            actor: actor::current()?,
            kind: EventKind::Handoff,
            epistemic: Epistemic::Stated,
            body: body.to_owned(),
            refs: std::collections::BTreeMap::new(),
            raw_ref: None,
        };
        events::append(conn, &event)?;
        Ok(EventLog { now, unit: Some(unit.slug.clone()), events: vec![event] })
    }

    fn newest(conn: &Connection, unit: &Unit) -> Result<Option<Environment>> {
        Ok(environments::list_for_unit(conn, unit.id)?.pop())
    }
}

/// `nodal shell-init`: the shell function and the prompt hook, as text.
pub mod init {
    use std::path::Path;

    use crate::env::files;
    use crate::runtime::shells::Shell;

    const BIN: &str = "@NODAL_BIN@";

    const MANIFEST: &str = "@NODAL_MANIFEST@";

    const BASH: &str = include_str!("../../../../shims/nodal.bash");

    const ZSH: &str = include_str!("../../../../shims/nodal.zsh");

    const FISH: &str = include_str!("../../../../shims/nodal.fish");

    /// The integration for `shell`, with `binary` as the program it calls.
    #[must_use]
    pub fn script(shell: Shell, binary: &Path) -> String {
        let template = match shell {
            Shell::Bash => BASH,
            Shell::Zsh => ZSH,
            Shell::Fish => FISH,
        };
        template.replace(BIN, &binary.to_string_lossy()).replace(MANIFEST, files::MANIFEST)
    }

    #[cfg(test)]
    mod tests {
        use std::path::Path;

        use super::{BASH, BIN, FISH, MANIFEST, ZSH, script};
        use crate::runtime::shells::{EXPORTED, Shell};

        const CLAIMS: &[&str] =
            &["nodal cd", "NODAL_CD_FILE", EXPORTED, "env --export", "nodal is not on the path"];

        #[test]
        fn every_script_makes_the_same_claims() {
            for template in [BASH, ZSH, FISH] {
                for claim in CLAIMS {
                    assert!(template.contains(claim), "a script does not mention {claim}");
                }
            }
        }

        #[test]
        fn rendering_leaves_no_token_behind() {
            for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
                let text = script(shell, Path::new("/opt/nodal/bin/nodal"));
                assert!(!text.contains(BIN) && !text.contains(MANIFEST), "{text}");
                assert!(text.contains("/opt/nodal/bin/nodal"), "{text}");
                assert!(text.contains(".nodal/manifest.toml"), "{text}");
            }
        }

        #[test]
        fn no_script_starts_a_shell_or_asks_a_question() {
            for template in [BASH, ZSH, FISH] {
                for banned in ["exec $SHELL", "read -p", "read -q", "$SHELL -i"] {
                    assert!(!template.contains(banned), "a script contains {banned}");
                }
            }
        }
    }
}

/// `nodal ps`: every signal read once, merged into one answer.
pub mod ps {
    use rusqlite::Connection;

    use crate::Result;
    use crate::model::{EnvState, HostName, Timestamp};
    use crate::output::view::Ps;
    use crate::runtime::attribute::{
        Attributed, Attributor, Home, Note, Reading, Scope, Source, cwd, docker, listeners,
        process_env,
    };
    use crate::runtime::processes::{Processes, Running};
    use crate::services::docker::Docker;
    use crate::store::{environments, units};

    /// The homes on this host, as the registry has them.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement.
    pub fn scope(conn: &Connection, host: &HostName) -> Result<Scope> {
        let mut homes = Vec::new();
        for environment in environments::list_all(conn)? {
            if &environment.host != host || environment.state == EnvState::Absent {
                continue;
            }
            let Some(unit) = units::get(conn, environment.unit_id)? else { continue };
            homes.push(Home {
                unit: unit.id,
                slug: unit.slug,
                environment: environment.id,
                root: environment.home,
                ports: environment.ports,
            });
        }
        Ok(Scope::new(homes))
    }

    /// Read every signal and merge what they saw.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement while the scope is read. A signal that
    /// cannot run is a note, not an error.
    pub fn observe(
        conn: &Connection,
        processes: &dyn Processes,
        docker: &dyn Docker,
        host: &HostName,
        now: Timestamp,
    ) -> Result<Ps> {
        let scope = scope(conn, host)?;
        let (running, mut notes) = table(processes);
        let signals: [&dyn Attributor; 4] = [
            &process_env::FromEnvironment::new(&running),
            &cwd::FromDirectory::new(&running),
            &docker::FromContainers::new(docker),
            &listeners::FromPorts,
        ];
        let mut rows = Vec::new();
        for signal in signals {
            let Reading { rows: seen, note } = signal.read(&scope);
            rows.extend(seen);
            notes.extend(note);
        }
        Ok(Ps { now, host: host.clone(), rows: merge(rows), notes })
    }

    fn table(processes: &dyn Processes) -> (Vec<Running>, Vec<Note>) {
        match processes.scan() {
            Ok(running) => {
                let notes = super::super::attribute::withheld(&running);
                (running, notes)
            }
            Err(error) => {
                let why = error.to_string();
                (
                    Vec::new(),
                    vec![Note::new(Source::Environment, why.clone()), Note::new(Source::Cwd, why)],
                )
            }
        }
    }

    /// One row per thing, ordered, with the better answer kept where two signals saw one
    /// thing.
    #[must_use]
    pub fn merge(mut rows: Vec<Attributed>) -> Vec<Attributed> {
        rows.sort_by(|left, right| {
            (&left.slug, left.kind, &left.what, left.pid, left.port, left.confidence).cmp(&(
                &right.slug,
                right.kind,
                &right.what,
                right.pid,
                right.port,
                right.confidence,
            ))
        });
        rows.dedup_by(|later, kept| {
            (kept.unit, kept.kind, kept.pid, kept.port, &kept.what)
                == (later.unit, later.kind, later.pid, later.port, &later.what)
        });
        rows
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{merge, table};
        use crate::runtime::attribute::fixture::{UNIT, home};
        use crate::runtime::attribute::{Attributed, Confidence, Kind, Source};
        use crate::runtime::processes::{Processes, Running};
        use crate::{Error, Result};

        struct NoTable;

        impl Processes for NoTable {
            fn scan(&self) -> Result<Vec<Running>> {
                Err(Error::ProcessScanUnsupported { host: "macos" })
            }
        }

        fn row(pid: u32, confidence: Confidence, signal: Source) -> Attributed {
            let home = home(UNIT, "worker-import", "/homes/worker-import", 41_230);
            Attributed {
                unit: home.unit,
                slug: home.slug,
                environment: home.environment,
                kind: Kind::Process,
                what: String::from("node dev"),
                pid: Some(pid),
                port: None,
                confidence,
                signal,
            }
        }

        #[test]
        fn one_thing_seen_twice_keeps_the_better_answer() {
            let rows = merge(vec![
                row(11, Confidence::Probable, Source::Cwd),
                row(11, Confidence::Certain, Source::Environment),
            ]);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].confidence, Confidence::Certain);
            assert_eq!(rows[0].signal, Source::Environment);
        }

        #[test]
        fn two_processes_are_two_rows() {
            let rows = merge(vec![
                row(12, Confidence::Certain, Source::Environment),
                row(11, Confidence::Certain, Source::Environment),
            ]);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].pid, Some(11), "rows are ordered so two runs read alike");
        }

        #[test]
        fn a_host_with_no_process_table_says_so_for_both_signals_that_need_one() {
            let (running, notes) = table(&NoTable);
            assert_eq!(running, []);
            assert_eq!(notes.len(), 2);
            assert_eq!(notes[0].signal, Source::Environment);
            assert_eq!(notes[1].signal, Source::Cwd);
            assert!(notes[0].why.contains("/proc"), "{}", notes[0].why);
        }
    }
}

/// `nodal run`: start a command inside a unit, and record that it was run.
pub mod run {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    use rusqlite::Connection;

    use crate::env::files;
    use crate::model::manifest::Origin;
    use crate::model::{
        EnvId, Epistemic, Event, EventId, EventKind, Manifest, RefName, Session, SessionId,
        Timestamp,
    };
    use crate::runtime::actor;
    use crate::runtime::stop::{self, Signals as _, Target};
    use crate::store::{environments, events, sessions, units};
    use crate::{Error, Result};

    /// The reference naming what the command exited with.
    pub const EXIT_CODE: &str = "exit_code";

    /// The reference naming how long it ran, in milliseconds.
    pub const DURATION_MS: &str = "duration_ms";

    /// How a command is started.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum Mode {
        /// In this process's own process group, as any other command a shell starts.
        #[default]
        Plain,
        /// In a process group of its own, recorded as the unit's tether.
        Tether,
    }

    /// What one run produced.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Ran {
        /// The exit code, or `None` when a signal ended the command.
        pub code: Option<i32>,
        /// Whether the run was recorded in the unit's log.
        pub recorded: bool,
        /// The process group a tethered run left still running. `None` when the run was not
        /// tethered, or when the whole group had gone by the time the command exited.
        pub tether: Option<u32>,
    }

    /// Run `argv` in `home`'s environment, from the directory `cwd`.
    ///
    /// # Errors
    /// [`Error::Io`] when the home cannot be read or the command cannot be started,
    /// [`Error::InvalidValue`] when the command is empty, and [`Error::TetherNotRecorded`]
    /// when a tether was asked for in a home the registry does not know.
    pub fn execute(
        home: &Path,
        cwd: &Path,
        argv: &[String],
        conn: Option<&Connection>,
        mode: Mode,
    ) -> Result<Ran> {
        let Some((program, arguments)) = argv.split_first() else {
            return Err(Error::InvalidValue { kind: "command", value: String::new() });
        };
        let manifest = files::read_manifest(home)?;
        let pairs = crate::env::entering(home)?;
        let values: BTreeMap<String, String> =
            pairs.iter().map(|(name, value)| (name.to_string(), value.clone())).collect();
        let tethered = tethered_to(conn, &manifest, home, mode)?;

        let started = std::time::Instant::now();
        let mut command = Command::new(program);
        command.args(arguments).envs(&values).current_dir(cwd);
        grouped(&mut command, mode);
        let mut child = command.spawn().map_err(Error::io(program))?;
        let tether = open(conn, tethered, &child)?;
        let status = child.wait().map_err(Error::io(program))?;
        let elapsed = started.elapsed();

        let body = redact(&argv.join(" "), &manifest, &values);
        let recorded = match conn {
            Some(conn) => record(conn, &manifest, &body, (status.code(), elapsed))?,
            None => false,
        };
        Ok(Ran { code: status.code(), recorded, tether: close(conn, tether) })
    }

    fn tethered_to(
        conn: Option<&Connection>,
        manifest: &Manifest,
        home: &Path,
        mode: Mode,
    ) -> Result<Option<EnvId>> {
        if mode == Mode::Plain {
            return Ok(None);
        }
        let known = match conn {
            Some(conn) => {
                units::get(conn, manifest.unit)?.is_some()
                    && environments::get(conn, manifest.environment)?.is_some()
            }
            None => false,
        };
        if known {
            Ok(Some(manifest.environment))
        } else {
            Err(Error::TetherNotRecorded { home: home.to_path_buf() })
        }
    }

    #[cfg(unix)]
    fn grouped(command: &mut Command, mode: Mode) {
        use std::os::unix::process::CommandExt as _;

        match mode {
            Mode::Plain => command.stdin(Stdio::inherit()),
            Mode::Tether => command.stdin(Stdio::null()).process_group(0),
        };
    }

    #[cfg(not(unix))]
    fn grouped(command: &mut Command, _mode: Mode) {
        command.stdin(Stdio::inherit());
    }

    fn open(
        conn: Option<&Connection>,
        environment: Option<EnvId>,
        child: &Child,
    ) -> Result<Option<(SessionId, u32)>> {
        let (Some(conn), Some(environment)) = (conn, environment) else { return Ok(None) };
        let session = Session {
            id: SessionId::from_ulid(ulid::Ulid::new()),
            environment_id: environment,
            actor: actor::current()?,
            pid: Some(child.id()),
            pgid: Some(child.id()),
            started_at: Timestamp::now(),
            ended_at: None,
        };
        sessions::insert(conn, &session)?;
        tracing::debug!(pgid = child.id(), "the unit holds a tether");
        Ok(Some((session.id, session.pgid.unwrap_or_default())))
    }

    fn close(conn: Option<&Connection>, tether: Option<(SessionId, u32)>) -> Option<u32> {
        let (Some(conn), Some((session, pgid))) = (conn, tether) else { return None };
        if stop::Live.alive(Target::Group(pgid)) {
            return Some(pgid);
        }
        if let Err(error) = sessions::end(conn, session, Timestamp::now()) {
            tracing::debug!(%error, "the tether's row was not closed");
        }
        None
    }

    /// Replace every value the home carries with the name that holds it.
    #[must_use]
    pub fn redact(text: &str, manifest: &Manifest, values: &BTreeMap<String, String>) -> String {
        let mut body = text.to_owned();
        for (name, origin) in &manifest.env {
            if *origin == Origin::Identity {
                continue;
            }
            let Some(value) = values.get(name.as_str()).filter(|value| !value.is_empty()) else {
                continue;
            };
            body = body.replace(value.as_str(), &format!("${name}"));
        }
        body
    }

    fn record(
        conn: &Connection,
        manifest: &Manifest,
        body: &str,
        outcome: (Option<i32>, std::time::Duration),
    ) -> Result<bool> {
        if units::get(conn, manifest.unit)?.is_none() {
            tracing::debug!(unit = %manifest.unit, "the registry has no such unit; the run is not recorded");
            return Ok(false);
        }
        let (code, elapsed) = outcome;
        let mut refs = BTreeMap::new();
        if let Ok(name) = RefName::parse(EXIT_CODE) {
            refs.insert(name, code.map_or_else(|| String::from("signal"), |code| code.to_string()));
        }
        if let Ok(name) = RefName::parse(DURATION_MS) {
            refs.insert(name, elapsed.as_millis().to_string());
        }
        events::append(
            conn,
            &Event {
                id: EventId::from_ulid(ulid::Ulid::new()),
                unit: manifest.unit,
                environment: Some(manifest.environment),
                ts: Timestamp::now(),
                actor: actor::current()?,
                kind: EventKind::Command,
                epistemic: Epistemic::Observed,
                body: body.to_owned(),
                refs,
                raw_ref: None,
            },
        )?;
        Ok(true)
    }
}

/// Sessions, derived rather than declared.
pub mod sessions {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use rusqlite::Connection;

    use crate::model::{
        Actor, EnvId, Environment, HostName, Session, SessionId, Timestamp, UnitId,
    };
    use crate::runtime::actor;
    use crate::runtime::processes::{Processes, Running};
    use crate::runtime::stop::{self, Signals as _, Target};
    use crate::store::{environments, sessions};
    use crate::{Result, env};

    /// One process seen inside a unit's home.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Attached {
        /// The process identifier.
        pub pid: u32,
        /// The unit the process is in.
        pub unit: UnitId,
        /// The home it names, which is what says which materialisation it is in.
        pub root: PathBuf,
        /// Who the process belongs to.
        pub actor: Actor,
    }

    /// What one reconciliation changed.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Reconciled {
        /// Sessions opened, because a process was seen that no open row covers.
        pub opened: usize,
        /// Sessions ended, because an open row's process is gone.
        pub ended: usize,
    }

    /// The processes that are inside a unit, from a scan of the process table.
    ///
    /// # Errors
    /// [`crate::Error::InvalidValue`] only through [`actor::from_vars`], which falls back
    /// rather than failing.
    pub fn derive(running: &[Running]) -> Result<Vec<Attached>> {
        let mut attached = Vec::new();
        for process in running {
            let Some(unit) = process.var(env::vars::ID).and_then(|id| UnitId::parse(id).ok())
            else {
                continue;
            };
            let root = process.var(env::vars::ROOT).unwrap_or_default();
            attached.push(Attached {
                pid: process.pid,
                unit,
                root: PathBuf::from(root),
                actor: actor::from_vars(&process.vars)?,
            });
        }
        Ok(attached)
    }

    /// Scan this machine and bring the registry's session rows up to date.
    ///
    /// # Errors
    /// Whatever the scan reports, and [`crate::Error::Store`] on a failed statement.
    pub fn observe(
        conn: &Connection,
        processes: &dyn Processes,
        host: &HostName,
        now: Timestamp,
    ) -> Result<Reconciled> {
        let running = processes.scan()?;
        let attached = derive(&running)?;
        reconcile(conn, host, &attached, now)
    }

    /// Bring this machine's session rows up to date, and say nothing when it cannot.
    pub fn observe_quietly(conn: &Connection) {
        let host = crate::model::HostName::current();
        let now = Timestamp::now();
        match close_dead_groups(conn, &host, now) {
            Ok(closed) => tracing::debug!(closed, "recorded groups that have gone"),
            Err(error) => tracing::debug!(%error, "the recorded groups were not read"),
        }
        match observe(conn, &crate::runtime::processes::Live, &host, now) {
            Ok(change) => tracing::debug!(opened = change.opened, ended = change.ended, "sessions"),
            Err(error) => tracing::debug!(%error, "the session scan did not run"),
        }
    }

    /// Close the row of every recorded process group on this host whose group has gone, and
    /// answer with how many were closed.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement.
    pub fn close_dead_groups(conn: &Connection, host: &HostName, now: Timestamp) -> Result<usize> {
        let mut closed = 0;
        for row in sessions::list_open_all(conn)? {
            let Some(pgid) = row.pgid else { continue };
            let group = Target::Group(pgid);
            if stop::is_spared(group) || stop::Live.alive(group) {
                continue;
            }
            if !on_host(conn, row.environment_id, host)? {
                continue;
            }
            if sessions::end(conn, row.id, now)? {
                closed += 1;
            }
        }
        Ok(closed)
    }

    fn on_host(conn: &Connection, environment: EnvId, host: &HostName) -> Result<bool> {
        Ok(environments::get(conn, environment)?.is_some_and(|row| &row.host == host))
    }

    /// Open a row for each process that has none, and end each row whose process is gone.
    ///
    /// # Errors
    /// [`crate::Error::Store`] on a failed statement.
    pub fn reconcile(
        conn: &Connection,
        host: &HostName,
        attached: &[Attached],
        now: Timestamp,
    ) -> Result<Reconciled> {
        let mut homes = Homes::default();
        let live = resolve(conn, attached, &mut homes)?;
        let open = sessions::list_open_all(conn)?;
        let mut change = Reconciled::default();
        for (environment, process) in &live {
            if open
                .iter()
                .any(|row| row.environment_id == *environment && row.pid == Some(process.pid))
            {
                continue;
            }
            sessions::insert(conn, &row_for(*environment, process, now))?;
            change.opened += 1;
        }
        for row in &open {
            if !ends_here(conn, row, host, &live)? {
                continue;
            }
            if sessions::end(conn, row.id, now)? {
                change.ended += 1;
            }
        }
        Ok(change)
    }

    #[derive(Debug, Default)]
    struct Homes(BTreeMap<UnitId, Vec<Environment>>);

    impl Homes {
        fn of(&mut self, conn: &Connection, unit: UnitId) -> Result<&[Environment]> {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.0.entry(unit) {
                slot.insert(environments::list_for_unit(conn, unit)?);
            }
            Ok(self.0.get(&unit).map_or(&[][..], Vec::as_slice))
        }
    }

    fn resolve<'a>(
        conn: &Connection,
        attached: &'a [Attached],
        homes: &mut Homes,
    ) -> Result<Vec<(EnvId, &'a Attached)>> {
        let mut live = Vec::new();
        for process in attached {
            let found = homes
                .of(conn, process.unit)?
                .iter()
                .find(|environment| environment.home == process.root)
                .map(|environment| environment.id);
            if let Some(environment) = found {
                live.push((environment, process));
            }
        }
        Ok(live)
    }

    fn ends_here(
        conn: &Connection,
        row: &Session,
        host: &HostName,
        live: &[(EnvId, &Attached)],
    ) -> Result<bool> {
        if row.pgid.is_some() {
            return Ok(false);
        }
        if live.iter().any(|(environment, process)| {
            *environment == row.environment_id && Some(process.pid) == row.pid
        }) {
            return Ok(false);
        }
        on_host(conn, row.environment_id, host)
    }

    fn row_for(environment_id: EnvId, process: &Attached, now: Timestamp) -> Session {
        Session {
            id: SessionId::from_ulid(ulid::Ulid::new()),
            environment_id,
            actor: process.actor.clone(),
            pid: Some(process.pid),
            pgid: None,
            started_at: now,
            ended_at: None,
        }
    }
}

/// `nodal shell`: the entry a script and a second machine use.
pub mod shell {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use crate::{Error, Result};

    /// The variable naming the shell to start.
    pub const SHELL_VAR: &str = "SHELL";

    /// The shell to start when the environment names none.
    pub const FALLBACK: &str = "/bin/sh";

    /// What starting a shell in a home needs: the program, and the environment it carries.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Entry {
        /// The shell to start.
        pub program: PathBuf,
        /// The variables to add to the environment it inherits.
        pub vars: BTreeMap<String, String>,
        /// The directory it starts in.
        pub home: PathBuf,
    }

    /// What `nodal shell` will do in `home`, without doing it.
    ///
    /// # Errors
    /// [`Error::Io`] when the home's `.nodal/env` cannot be read.
    pub fn plan(home: &Path) -> Result<Entry> {
        let program = std::env::var_os(SHELL_VAR)
            .filter(|value| !value.is_empty())
            .map_or_else(|| PathBuf::from(FALLBACK), PathBuf::from);
        let vars = crate::env::entering(home)?
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect();
        Ok(Entry { program, vars, home: home.to_path_buf() })
    }

    /// Become the shell.
    ///
    /// # Errors
    /// [`Error::Io`] when the shell cannot be started.
    #[cfg(unix)]
    pub fn enter(entry: &Entry) -> Result<std::convert::Infallible> {
        use std::os::unix::process::CommandExt as _;

        let error = std::process::Command::new(&entry.program)
            .envs(&entry.vars)
            .current_dir(&entry.home)
            .exec();
        Err(Error::io(&entry.program)(error))
    }

    /// Windows has no `exec`, so the shell is a child and this process waits for it.
    ///
    /// # Errors
    /// [`Error::Io`] when the shell cannot be started.
    #[cfg(not(unix))]
    pub fn enter(entry: &Entry) -> Result<std::convert::Infallible> {
        let status = std::process::Command::new(&entry.program)
            .envs(&entry.vars)
            .current_dir(&entry.home)
            .status()
            .map_err(Error::io(&entry.program))?;
        std::process::exit(status.code().unwrap_or(1));
    }
}

/// The shells Nodal speaks to, and the one thing they disagree about.
pub mod shells {
    use std::path::Path;

    use crate::env::files;
    use crate::model::EnvName;
    use crate::{Error, Result};

    /// The variable an activation writes to name the variables it set.
    pub const EXPORTED: &str = "NODAL_EXPORTED";

    /// A shell Nodal can write an activation for.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    pub enum Shell {
        /// bash, and the default when nothing says otherwise.
        #[default]
        Bash,
        /// zsh.
        Zsh,
        /// fish, which is not a POSIX shell and gets its own rendering.
        Fish,
    }

    struct Dialect {
        name: &'static str,
        rc_file: &'static str,
    }

    const DIALECTS: &[(Shell, Dialect)] = &[
        (Shell::Bash, Dialect { name: "bash", rc_file: "~/.bashrc" }),
        (Shell::Zsh, Dialect { name: "zsh", rc_file: "~/.zshrc" }),
        (Shell::Fish, Dialect { name: "fish", rc_file: "~/.config/fish/config.fish" }),
    ];

    impl Shell {
        /// The shell this text names.
        ///
        /// # Errors
        /// [`Error::UnknownShell`] when no supported shell has that name.
        pub fn parse(text: &str) -> Result<Self> {
            DIALECTS
                .iter()
                .find(|(_, dialect)| dialect.name == text)
                .map(|(shell, _)| *shell)
                .ok_or_else(|| Error::UnknownShell { name: text.to_owned() })
        }

        /// The shell a path names, for reading `$SHELL`. `None` when it names none of them.
        #[must_use]
        pub fn of_path(path: &Path) -> Option<Self> {
            let name = path.file_name()?.to_str()?;
            Self::parse(name).ok()
        }

        /// The shell `$SHELL` names, when it names a supported one.
        #[must_use]
        pub fn detect() -> Option<Self> {
            Self::of_path(Path::new(&std::env::var_os("SHELL")?))
        }

        /// What this shell is called.
        #[must_use]
        pub fn name(self) -> &'static str {
            self.dialect().name
        }

        /// The start-up file the install line belongs in.
        #[must_use]
        pub fn rc_file(self) -> &'static str {
            self.dialect().rc_file
        }

        /// This shell's start-up file under the directory `home`.
        #[must_use]
        pub fn rc_path(self, home: &Path) -> std::path::PathBuf {
            home.join(self.rc_file().trim_start_matches("~/"))
        }

        /// The name of every supported shell, in the order they are supported for.
        #[must_use]
        pub fn names() -> Vec<&'static str> {
            DIALECTS.iter().map(|(_, dialect)| dialect.name).collect()
        }

        fn dialect(self) -> &'static Dialect {
            DIALECTS
                .iter()
                .find(|(shell, _)| *shell == self)
                .map_or(&DIALECTS[0].1, |(_, dialect)| dialect)
        }
    }

    /// The assignments that give this shell a home's environment.
    #[must_use]
    pub fn assignments(shell: Shell, pairs: &[(EnvName, String)]) -> String {
        let names = pairs.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(" ");
        match shell {
            Shell::Bash | Shell::Zsh => {
                let mut text = files::export_lines(pairs);
                text.push_str("export ");
                text.push_str(EXPORTED);
                text.push_str("='");
                text.push_str(&names);
                text.push_str("'\n");
                text
            }
            Shell::Fish => {
                let mut text = String::new();
                for (name, value) in pairs {
                    text.push_str(&fish_assignment(name.as_str(), value));
                }
                text.push_str(&fish_assignment(EXPORTED, &names));
                text
            }
        }
    }

    fn fish_assignment(name: &str, value: &str) -> String {
        let quoted = value.replace('\\', "\\\\").replace('\'', "\\'");
        format!("set -gx {name} '{quoted}'\n")
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{DIALECTS, EXPORTED, Shell, assignments};
        use crate::model::EnvName;

        fn pairs() -> Vec<(EnvName, String)> {
            vec![
                (EnvName::parse("PORT").unwrap(), String::from("3011")),
                (EnvName::parse("SECRET").unwrap(), String::from("a'b\\c $d")),
            ]
        }

        #[test]
        fn every_shell_has_a_row() {
            for (shell, dialect) in DIALECTS {
                assert_eq!(shell.name(), dialect.name);
                assert_eq!(Shell::parse(dialect.name).unwrap(), *shell);
            }
        }

        #[test]
        fn a_shell_nodal_does_not_speak_is_a_message() {
            assert!(Shell::parse("tcsh").is_err());
            assert_eq!(Shell::of_path(std::path::Path::new("/usr/bin/zsh")), Some(Shell::Zsh));
        }

        #[test]
        fn the_posix_form_quotes_a_value_and_names_what_it_set() {
            let text = assignments(Shell::Bash, &pairs());
            assert!(text.contains(r"export SECRET='a'\''b\c $d'"), "{text}");
            assert!(text.ends_with(&format!("export {EXPORTED}='PORT SECRET'\n")), "{text}");
        }

        #[test]
        fn the_fish_form_quotes_a_value_and_names_what_it_set() {
            let text = assignments(Shell::Fish, &pairs());
            assert!(text.contains(r"set -gx SECRET 'a\'b\\c $d'"), "{text}");
            assert!(text.ends_with(&format!("set -gx {EXPORTED} 'PORT SECRET'\n")), "{text}");
        }
    }
}

/// One unit in full: what `nodal show` answers with.
pub mod show {
    use rusqlite::Connection;

    use crate::doctor::size;
    use crate::git::{refs, snapshot};
    use crate::lifecycle::journal;
    use crate::model::{EnvState, OperationId, Unit};
    use crate::output::view::{Disk, Snapshot, Taker, UnitDetail, UnitList, UnitRow};
    use crate::store::events;
    use crate::substrate::tools::Pinned;
    use crate::{Error, Result};

    const HISTORY: u32 = 20;

    /// Everything known about one unit: its row of `listed`, its log under it, and what
    /// this host answers about every tool the project pins.
    ///
    /// # Errors
    /// [`Error::UnitNotFound`] when the list has no such unit, and [`Error::Store`] when the
    /// log could not be read.
    pub fn detail(
        conn: &Connection,
        listed: UnitList,
        unit: &Unit,
        toolchain: Vec<Pinned>,
    ) -> Result<UnitDetail> {
        let now = listed.now;
        let mut row = listed
            .units
            .into_iter()
            .find(|row| row.id == unit.id)
            .ok_or_else(|| Error::UnitNotFound { slug: unit.slug.to_string() })?;
        measure(&mut row);
        let mut history = events::list_recent(conn, unit.id, HISTORY)?;
        history.reverse();
        let snapshots = snapshots(conn, &row, unit);
        Ok(UnitDetail { now, unit: row, snapshots, history, toolchain })
    }

    fn snapshots(conn: &Connection, row: &UnitRow, unit: &Unit) -> Vec<Snapshot> {
        let Some(environment) = row.environment.as_ref() else { return Vec::new() };
        let Ok(taken) = snapshot::list(&environment.home, &unit.id.to_string()) else {
            return Vec::new();
        };
        taken
            .into_iter()
            .map(|one| Snapshot {
                taken_by: taker(conn, &one.reference, unit),
                reference: one.reference,
                commit: one.commit.as_str().to_owned(),
                taken_at: one.taken_at,
            })
            .collect()
    }

    fn taker(conn: &Connection, reference: &str, unit: &Unit) -> Taker {
        let unit_id = unit.id.to_string();
        if let Some(operation) = refs::operation_in(reference, &unit_id) {
            let run = OperationId::parse(operation)
                .ok()
                .and_then(|id| journal::get(conn, id).ok().flatten());
            return Taker::Operation {
                operation: operation.to_owned(),
                outcome: run.as_ref().map(|run| run.state),
                op: run.map(|run| run.kind),
            };
        }
        match reference.strip_prefix(&format!("{}{unit_id}/", refs::NAMESPACE)) {
            Some("wip") => Taker::WorkInProgress,
            Some("premerge") => Taker::PreMerge,
            _ => Taker::Other,
        }
    }

    fn measure(row: &mut UnitRow) {
        let Some(environment) = row.environment.as_mut() else { return };
        if environment.state == EnvState::Absent {
            return;
        }
        environment.disk = Disk::measured(size::measure(&environment.home).reading());
    }
}
