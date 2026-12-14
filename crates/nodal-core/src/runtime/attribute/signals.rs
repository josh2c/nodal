//! Consolidated submodules for `crates/nodal-core/src/runtime/attribute`.

/// The probable signal: a process that stands in a home.
pub mod cwd {
    use crate::env;
    use crate::runtime::attribute::{
        Attributed, Attributor, Confidence, Reading, Scope, Source, process_row,
    };
    use crate::runtime::processes::Running;

    /// The signal, over a process table that has already been read.
    #[derive(Debug, Clone, Copy)]
    pub struct FromDirectory<'a> {
        /// The processes to attribute.
        pub running: &'a [Running],
    }

    impl<'a> FromDirectory<'a> {
        /// The signal over this table.
        #[must_use]
        pub const fn new(running: &'a [Running]) -> Self {
            Self { running }
        }
    }

    impl Attributor for FromDirectory<'_> {
        fn source(&self) -> Source {
            Source::Cwd
        }

        fn read(&self, scope: &Scope) -> Reading {
            Reading::saw(rows(self.running, scope))
        }
    }

    /// One row for every process that stands in a home and does not name a unit itself.
    #[must_use]
    pub fn rows(running: &[Running], scope: &Scope) -> Vec<Attributed> {
        running.iter().filter_map(|process| row(process, scope)).collect()
    }

    fn row(process: &Running, scope: &Scope) -> Option<Attributed> {
        if process.var(env::vars::ID).is_some() {
            return None;
        }
        let home = scope.containing(process.cwd.as_ref()?)?;
        let what = process.command.clone().unwrap_or_default();
        Some(process_row(home, process.pid, what, Confidence::Probable, Source::Cwd))
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::collections::BTreeMap;

        use super::rows;
        use crate::runtime::attribute::fixture::{UNIT, scope};
        use crate::runtime::attribute::{Confidence, Source};
        use crate::runtime::processes::Running;

        fn standing(pid: u32, cwd: &str) -> Running {
            Running::new(pid, BTreeMap::new()).in_directory(cwd)
        }

        #[test]
        fn a_process_inside_a_home_is_probable() {
            let table = [standing(21, "/homes/worker-import/apps/web").running("node dev")];
            let rows = rows(&table, &scope());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].slug.as_str(), "worker-import");
            assert_eq!(rows[0].confidence, Confidence::Probable);
            assert_eq!(rows[0].signal, Source::Cwd);
        }

        #[test]
        fn a_process_outside_every_home_is_not_a_row() {
            let table = [standing(22, "/tmp"), Running::new(23, BTreeMap::new())];
            assert_eq!(rows(&table, &scope()), []);
        }

        #[test]
        fn a_process_that_names_its_unit_is_not_guessed_about() {
            let mut vars = BTreeMap::new();
            vars.insert(String::from("NODAL_ID"), String::from(UNIT));
            let table = [Running::new(24, vars).in_directory("/homes/worker-import")];
            assert!(rows(&table, &scope()).is_empty(), "one process made two rows");
        }
    }
}

/// Containers: certain by label, probable by mount.
pub mod docker {
    use crate::model::UnitId;
    use crate::runtime::attribute::{
        Attributed, Attributor, Confidence, Home, Kind, Reading, Scope, Source,
    };
    use crate::services::docker::{Container, Docker, ENV_LABEL, Survey, UNIT_LABEL, survey};

    /// The signal, over the machine's Docker.
    #[derive(Clone, Copy)]
    pub struct FromContainers<'a> {
        /// The tool containers are read through.
        pub docker: &'a dyn Docker,
    }

    impl<'a> FromContainers<'a> {
        /// The signal over this Docker.
        #[must_use]
        pub const fn new(docker: &'a dyn Docker) -> Self {
            Self { docker }
        }
    }

    impl Attributor for FromContainers<'_> {
        fn source(&self) -> Source {
            Source::Docker
        }

        fn read(&self, scope: &Scope) -> Reading {
            match survey(self.docker) {
                Ok(Survey::Ran(containers)) => Reading::saw(rows(&containers, scope)),
                Ok(Survey::Unavailable { why }) => Reading::nothing(Source::Docker, why),
                Err(error) => Reading::nothing(Source::Docker, error.to_string()),
            }
        }
    }

    /// One row for every container that belongs to a home in `scope`.
    #[must_use]
    pub fn rows(containers: &[Container], scope: &Scope) -> Vec<Attributed> {
        containers.iter().filter_map(|container| row(container, scope)).collect()
    }

    fn row(container: &Container, scope: &Scope) -> Option<Attributed> {
        let (home, confidence) = labelled(container, scope)
            .map_or_else(|| mounted(container, scope), |home| Some((home, Confidence::Certain)))?;
        Some(Attributed {
            unit: home.unit,
            slug: home.slug.clone(),
            environment: home.environment,
            kind: Kind::Container,
            what: container.name.clone(),
            pid: None,
            port: None,
            confidence,
            signal: Source::Docker,
        })
    }

    fn labelled<'a>(container: &Container, scope: &'a Scope) -> Option<&'a Home> {
        let unit = UnitId::parse(container.label(UNIT_LABEL)?).ok()?;
        let environment = container.label(ENV_LABEL);
        scope
            .homes
            .iter()
            .find(|home| {
                home.unit == unit && environment == Some(home.environment.to_string().as_str())
            })
            .or_else(|| scope.of(unit))
    }

    fn mounted<'a>(container: &Container, scope: &'a Scope) -> Option<(&'a Home, Confidence)> {
        let home = container.mounts.iter().find_map(|mount| scope.containing(mount))?;
        Some((home, Confidence::Probable))
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::collections::BTreeMap;
        use std::path::PathBuf;

        use super::rows;
        use crate::runtime::attribute::fixture::{OTHER, UNIT, scope};
        use crate::runtime::attribute::{Confidence, Kind};
        use crate::services::docker::{Container, ENV_LABEL, UNIT_LABEL};

        fn container(name: &str, labels: &[(&str, &str)], mounts: &[&str]) -> Container {
            Container {
                name: String::from(name),
                labels: labels
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                    .collect::<BTreeMap<String, String>>(),
                mounts: mounts.iter().map(PathBuf::from).collect(),
            }
        }

        #[test]
        fn a_labelled_container_is_certain() {
            let containers = [container("nodal-worker-import-db", &[(UNIT_LABEL, UNIT)], &[])];
            let rows = rows(&containers, &scope());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].slug.as_str(), "worker-import");
            assert_eq!(rows[0].confidence, Confidence::Certain);
            assert_eq!(rows[0].kind, Kind::Container);
            assert_eq!(rows[0].what, "nodal-worker-import-db");
            assert_eq!(rows[0].pid, None);
        }

        #[test]
        fn a_container_that_only_mounts_a_home_is_probable() {
            let containers =
                [container("redis", &[], &["/homes/payroll-export/tmp/redis", "/etc/localtime"])];
            let rows = rows(&containers, &scope());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].slug.as_str(), "payroll-export");
            assert_eq!(rows[0].confidence, Confidence::Probable);
        }

        #[test]
        fn a_container_of_no_unit_here_is_not_a_row() {
            let containers = [
                container("postgres", &[], &["/var/lib/postgresql"]),
                container("elsewhere", &[(UNIT_LABEL, "01ARZ3NDEKTSV4RRFFQ69G5FZZ")], &[]),
                container("nonsense", &[(UNIT_LABEL, "not-an-identifier")], &[]),
            ];
            assert_eq!(rows(&containers, &scope()), []);
        }

        #[test]
        fn the_environment_label_decides_which_materialisation() {
            let scope = scope();
            let environment = scope.of(crate::model::UnitId::parse(OTHER).unwrap()).unwrap();
            let named = environment.environment.to_string();
            let labels = [(UNIT_LABEL, OTHER), (ENV_LABEL, named.as_str())];
            let containers = [container("nodal-payroll-export-db", &labels, &[])];
            let rows = rows(&containers, &scope);
            assert_eq!(rows[0].environment, environment.environment);
            assert_eq!(rows[0].confidence, Confidence::Certain);
        }

        #[test]
        fn a_label_wins_over_a_mount_that_says_otherwise() {
            let containers = [container(
                "nodal-worker-import-db",
                &[(UNIT_LABEL, UNIT)],
                &["/homes/payroll-export"],
            )];
            let rows = rows(&containers, &scope());
            assert_eq!(rows[0].slug.as_str(), "worker-import");
            assert_eq!(rows[0].confidence, Confidence::Certain);
        }
    }
}

/// Ports: a granted port with something listening on it.
pub mod listeners {
    use std::collections::BTreeSet;

    use crate::runtime::attribute::{
        Attributed, Attributor, Confidence, Kind, Reading, Scope, Source,
    };
    use crate::services::listeners;

    /// The signal, over the machine's own listening ports.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct FromPorts;

    impl Attributor for FromPorts {
        fn source(&self) -> Source {
            Source::Listener
        }

        fn read(&self, scope: &Scope) -> Reading {
            match listeners::listening_ports() {
                Ok(bound) => Reading::saw(rows(&bound, scope)),
                Err(error) => Reading::nothing(Source::Listener, error.to_string()),
            }
        }
    }

    /// One row for every granted port that has a listener.
    #[must_use]
    pub fn rows(bound: &BTreeSet<u16>, scope: &Scope) -> Vec<Attributed> {
        let mut rows = Vec::new();
        for home in &scope.homes {
            for (name, port) in &home.ports.0 {
                if !bound.contains(port) {
                    continue;
                }
                rows.push(Attributed {
                    unit: home.unit,
                    slug: home.slug.clone(),
                    environment: home.environment,
                    kind: Kind::Listener,
                    what: name.to_string(),
                    pid: None,
                    port: Some(*port),
                    confidence: Confidence::Probable,
                    signal: Source::Listener,
                });
            }
        }
        rows
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::collections::BTreeSet;

        use super::rows;
        use crate::runtime::attribute::fixture::scope;
        use crate::runtime::attribute::{Confidence, Kind};

        #[test]
        fn a_bound_grant_is_attributed_to_the_home_that_holds_it() {
            let bound = BTreeSet::from([41_231, 5_432]);
            let rows = rows(&bound, &scope());
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0].slug.as_str(), "payroll-export");
            assert_eq!(rows[0].kind, Kind::Listener);
            assert_eq!(rows[0].what, "app");
            assert_eq!(rows[0].port, Some(41_231));
            assert_eq!(rows[0].confidence, Confidence::Probable);
        }

        #[test]
        fn a_grant_nothing_listens_on_is_not_a_row() {
            assert_eq!(rows(&BTreeSet::new(), &scope()), []);
        }
    }
}

/// The certain signal: a process that carries the unit's own variable.
pub mod process_env {
    use std::path::Path;

    use crate::env;
    use crate::model::UnitId;
    use crate::runtime::attribute::{
        Attributed, Attributor, Confidence, Home, Reading, Scope, Source, process_row,
    };
    use crate::runtime::processes::Running;

    /// The signal, over a process table that has already been read.
    #[derive(Debug, Clone, Copy)]
    pub struct FromEnvironment<'a> {
        /// The processes to attribute.
        pub running: &'a [Running],
    }

    impl<'a> FromEnvironment<'a> {
        /// The signal over this table.
        #[must_use]
        pub const fn new(running: &'a [Running]) -> Self {
            Self { running }
        }
    }

    impl Attributor for FromEnvironment<'_> {
        fn source(&self) -> Source {
            Source::Environment
        }

        fn read(&self, scope: &Scope) -> Reading {
            Reading::saw(rows(self.running, scope))
        }
    }

    /// One row for every process that names a unit this host has a home for.
    #[must_use]
    pub fn rows(running: &[Running], scope: &Scope) -> Vec<Attributed> {
        running.iter().filter_map(|process| row(process, scope)).collect()
    }

    fn row(process: &Running, scope: &Scope) -> Option<Attributed> {
        let unit = UnitId::parse(process.var(env::vars::ID)?).ok()?;
        let home = home(process, unit, scope)?;
        let what = process.command.clone().unwrap_or_default();
        Some(process_row(home, process.pid, what, Confidence::Certain, Source::Environment))
    }

    fn home<'a>(process: &Running, unit: UnitId, scope: &'a Scope) -> Option<&'a Home> {
        process
            .var(env::vars::ROOT)
            .and_then(|root| scope.at(Path::new(root)))
            .filter(|home| home.unit == unit)
            .or_else(|| scope.of(unit))
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::collections::BTreeMap;

        use super::rows;
        use crate::runtime::attribute::fixture::{OTHER, UNIT, scope};
        use crate::runtime::attribute::{Confidence, Kind};
        use crate::runtime::processes::Running;

        fn process(pid: u32, pairs: &[(&str, &str)]) -> Running {
            let vars: BTreeMap<String, String> = pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            Running::new(pid, vars)
        }

        #[test]
        fn a_process_that_carries_the_unit_is_certain() {
            let table =
                [process(11, &[("NODAL_ID", UNIT), ("NODAL_ROOT", "/homes/worker-import")])
                    .running("node dev")];
            let rows = rows(&table, &scope());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].slug.as_str(), "worker-import");
            assert_eq!(rows[0].confidence, Confidence::Certain);
            assert_eq!(rows[0].kind, Kind::Process);
            assert_eq!(rows[0].what, "node dev");
            assert_eq!(rows[0].pid, Some(11));
        }

        #[test]
        fn a_process_of_a_unit_this_host_has_no_home_for_is_not_a_row() {
            let table = [process(12, &[("NODAL_ID", "01ARZ3NDEKTSV4RRFFQ69G5FZZ")])];
            assert_eq!(rows(&table, &scope()), []);
        }

        #[test]
        fn a_process_that_names_no_unit_or_names_nonsense_is_not_a_row() {
            let table = [
                process(13, &[("USER", "josh")]),
                process(14, &[("NODAL_ID", "not-an-identifier")]),
            ];
            assert_eq!(rows(&table, &scope()), []);
        }

        #[test]
        fn the_home_a_process_names_decides_which_materialisation_it_is_in() {
            let table =
                [process(15, &[("NODAL_ID", OTHER), ("NODAL_ROOT", "/homes/worker-import")])];
            let rows = rows(&table, &scope());
            assert_eq!(rows[0].slug.as_str(), "payroll-export");
        }

        #[test]
        fn a_process_with_no_command_still_makes_a_row() {
            let table = [process(16, &[("NODAL_ID", UNIT)])];
            let rows = rows(&table, &scope());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].what, "");
        }
    }
}
