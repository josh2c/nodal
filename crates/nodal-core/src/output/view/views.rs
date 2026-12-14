//! Consolidated submodules for `crates/nodal-core/src/output/view`.

/// What `nodal adopt --all` answers with.
pub mod adopt {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use crate::model::Timestamp;
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Table};

    /// How one worktree of `nodal adopt --all` ended.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", tag = "status")]
    pub enum AdoptOutcome {
        /// The worktree is now a unit where it stands.
        Adopted {
            /// The handle the unit was given.
            slug: String,
        },
        /// The row was the main checkout, or it was already a unit.
        Skipped {
            /// Why it was not adopted, in the words the report prints.
            reason: String,
        },
        /// The existing adopt path refused this row for another reason.
        Failed {
            /// What the refusal said.
            reason: String,
        },
    }

    /// One worktree `nodal adopt --all` considered.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct AdoptedRow {
        /// Where the worktree is.
        pub path: PathBuf,
        /// What happened to it.
        pub outcome: AdoptOutcome,
    }

    impl AdoptedRow {
        /// The worktree became a unit with this handle.
        #[must_use]
        pub fn adopted(path: PathBuf, slug: String) -> Self {
            Self { path, outcome: AdoptOutcome::Adopted { slug } }
        }

        /// The worktree was left alone, and the report says why.
        #[must_use]
        pub fn skipped(path: PathBuf, reason: impl Into<String>) -> Self {
            Self { path, outcome: AdoptOutcome::Skipped { reason: reason.into() } }
        }

        /// The existing adopt path refused this worktree.
        #[must_use]
        pub fn failed(path: PathBuf, reason: impl Into<String>) -> Self {
            Self { path, outcome: AdoptOutcome::Failed { reason: reason.into() } }
        }

        /// Whether this row stopped the command from succeeding.
        #[must_use]
        pub const fn is_failed(&self) -> bool {
            matches!(self.outcome, AdoptOutcome::Failed { .. })
        }

        fn cells(&self) -> Vec<String> {
            vec![self.path.display().to_string(), self.result_cell()]
        }

        fn result_cell(&self) -> String {
            match &self.outcome {
                AdoptOutcome::Adopted { slug } => format!("adopted {slug}"),
                AdoptOutcome::Skipped { reason } => format!("skipped {reason}"),
                AdoptOutcome::Failed { reason } => format!("failed {reason}"),
            }
        }
    }

    /// Every worktree of the project, one row each, and a count of what happened.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct AdoptedAll {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// One row per worktree `git worktree list` named, in that order.
        pub rows: Vec<AdoptedRow>,
    }

    impl AdoptedAll {
        /// Whether any worktree failed to become a unit.
        #[must_use]
        pub fn failed(&self) -> bool {
            self.rows.iter().any(AdoptedRow::is_failed)
        }

        fn counts(&self) -> (usize, usize, usize) {
            let mut adopted = 0;
            let mut skipped = 0;
            let mut failed = 0;
            for row in &self.rows {
                match row.outcome {
                    AdoptOutcome::Adopted { .. } => adopted += 1,
                    AdoptOutcome::Skipped { .. } => skipped += 1,
                    AdoptOutcome::Failed { .. } => failed += 1,
                }
            }
            (adopted, skipped, failed)
        }

        fn summary(&self) -> String {
            let (adopted, skipped, failed) = self.counts();
            let summary = format!(
                "adopted {} {}; skipped {}",
                adopted,
                if adopted == 1 { "worktree" } else { "worktrees" },
                skipped
            );
            if failed == 0 {
                return summary;
            }
            format!("{summary}; {failed} failed")
        }
    }

    impl Render for AdoptedAll {
        const KIND: &'static str = "adopted worktrees";

        fn doc(&self) -> Doc {
            let mut table = Table::new(&["worktree", "result"]);
            for row in &self.rows {
                table.push(row.cells());
            }
            Doc::from_iter([Block::table(table), Block::line(self.summary())])
        }
    }

    /// The exact command reclaim prints for a done adopted worktree.
    #[must_use]
    pub fn removal_command(path: &Path) -> String {
        format!("git worktree remove {}", path.display())
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::{AdoptedAll, AdoptedRow};
        use crate::model::Timestamp;
        use crate::output::Render;
        use std::path::PathBuf;

        #[test]
        fn a_summary_counts_worktrees_and_names_skips() {
            let report = AdoptedAll {
                now: Timestamp::parse("2026-09-07T09:00:00Z").unwrap(),
                rows: vec![
                    AdoptedRow::skipped(PathBuf::from("/p"), "the main checkout"),
                    AdoptedRow::adopted(PathBuf::from("/p/a"), String::from("alpha")),
                    AdoptedRow::adopted(PathBuf::from("/p/b"), String::from("beta")),
                    AdoptedRow::skipped(PathBuf::from("/p/c"), "already a unit"),
                ],
            };
            let text = report.doc().to_string();
            assert!(text.contains("adopted 2 worktrees; skipped 2"), "{text}");
            assert!(text.contains("skipped the main checkout"), "{text}");
            assert!(text.contains("adopted alpha"), "{text}");
            assert!(!report.failed());
        }
    }
}

/// What `nodal approve` did: the hook commands this machine now accepts.
pub mod approve {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::model::{Hooks, Phase};
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Table};

    /// One hook command, as the person who is approving it reads it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Approved {
        /// Which hook it is.
        pub phase: Phase,
        /// Its exact text, which is what the approval pins.
        pub command: String,
    }

    /// The approval record after `nodal approve` wrote it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Approval {
        /// The project whose recipe declares them, which is what the record is keyed by.
        pub project: PathBuf,
        /// The file the record was written to.
        pub record: PathBuf,
        /// Every command this machine now accepts for that project, in phase order.
        pub commands: Vec<Approved>,
    }

    impl Approval {
        /// The report for a project whose declared hooks have just been approved.
        #[must_use]
        pub fn of(project: PathBuf, record: PathBuf, hooks: &Hooks) -> Self {
            let commands = crate::model::recipe::PHASES
                .iter()
                .filter_map(|phase| {
                    phase.command(hooks).map(|command| Approved {
                        phase: *phase,
                        command: command.as_str().to_owned(),
                    })
                })
                .collect();
            Self { project, record, commands }
        }
    }

    impl Render for Approval {
        const KIND: &'static str = "approval";

        fn doc(&self) -> Doc {
            if self.commands.is_empty() {
                return Doc::from_iter([Block::line(format!(
                    "{} declares no hook, so nothing is approved",
                    self.project.display()
                ))]);
            }
            let mut table = Table::new(&["hook", "command"]);
            for approved in &self.commands {
                table.push(vec![approved.phase.key().to_owned(), approved.command.clone()]);
            }
            Doc::from_iter([
                Block::line(format!("approved for {}", self.project.display())),
                Block::table(table),
                Block::line(format!("recorded in {}", self.record.display())),
            ])
        }
    }
}

/// The warm bases a project keeps, as `nodal base ls` prints them.
pub mod base {
    use serde::{Deserialize, Serialize};

    use crate::model::readiness::Readiness;
    use crate::model::{Base, Timestamp};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Field, NONE, Table};

    /// One base, with what is true of it now rather than what the registry stores.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BaseRow {
        /// The record itself.
        pub base: Base,
        /// How many units hold this base against eviction.
        pub pins: u32,
        /// What it occupies, when it has been measured.
        pub disk_bytes: Option<u64>,
        /// Whether the tree holds what the build was to put in it, part by part. Read from
        /// the files rather than from the row, because a row says a build finished and a
        /// file says what it left.
        pub readiness: Readiness,
    }

    /// Every base on this machine for a project.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BaseList {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The bases, in the order the producer chose.
        pub bases: Vec<BaseRow>,
    }

    impl Render for BaseList {
        const KIND: &'static str = "base list";

        fn doc(&self) -> Doc {
            if self.bases.is_empty() {
                return Doc::from_iter([Block::line("no base built yet")]);
            }
            let mut table = Table::new(&[
                "base",
                "workspace",
                "platform",
                "commit",
                "pins",
                "disk",
                "used",
                "ready",
            ]);
            for row in &self.bases {
                table.push(vec![
                    short(&row.base.id.to_string()),
                    short(&row.base.ws_fingerprint.0.to_string()),
                    row.base.platform.to_string(),
                    short(&row.base.commit.to_string()),
                    row.pins.to_string(),
                    row.disk_bytes.map_or_else(|| String::from(NONE), human::bytes),
                    human::since(self.now, row.base.last_used),
                    verdict(&row.readiness),
                ]);
            }
            Doc::from_iter([Block::table(table)])
        }
    }

    fn short(value: &str) -> String {
        value.chars().take(8).collect()
    }

    fn verdict(readiness: &Readiness) -> String {
        let cold = readiness.cold();
        if !cold.is_empty() {
            let named: Vec<String> = cold.iter().map(|(part, _)| part.to_string()).collect();
            return format!("cold: {}", named.join(", "));
        }
        if readiness.is_ready() { String::from("ready") } else { String::from("unknown") }
    }

    /// What `nodal base build` did: the base a workspace now has, and how it got it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BaseBuild {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The base, with what is true of it now.
        pub base: BaseRow,
        /// Whether this invocation built it, rather than finding it warm.
        pub built: bool,
        /// Where its content came from, when this invocation built it.
        pub origin: Option<String>,
    }

    impl Render for BaseBuild {
        const KIND: &'static str = "base build";

        fn doc(&self) -> Doc {
            let verb = if self.built { "built" } else { "already warm" };
            let mut fields = vec![
                Field::new("base", self.base.base.id.to_string()),
                Field::new("workspace", self.base.base.ws_fingerprint.0.to_string()),
                Field::new("platform", self.base.base.platform.to_string()),
                Field::new("commit", self.base.base.commit.to_string()),
                Field::new("path", self.base.base.path.display().to_string()),
                Field::new("state", verb),
            ];
            if let Some(origin) = &self.origin {
                fields.push(Field::new("from", origin.clone()));
            }
            for (part, state) in self.base.readiness.parts() {
                let told = state.why().map_or_else(|| String::from("ready"), str::to_owned);
                fields.push(Field::new(part.to_string(), told));
            }
            if let Some(built) = self.base.base.provenance.as_ref() {
                fields.push(Field::new("built by", format!("nodal {}", built.nodal_version)));
            }
            Doc::from_iter([Block::fields(fields)])
        }
    }

    /// What `nodal base gc` removed.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BaseSweep {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// How many idle bases the project was told to keep.
        pub keep: usize,
        /// The bases removed, in the order they were removed.
        pub removed: Vec<Base>,
    }

    impl Render for BaseSweep {
        const KIND: &'static str = "base sweep";

        fn doc(&self) -> Doc {
            if self.removed.is_empty() {
                return Doc::from_iter([Block::line("no base to remove")]);
            }
            let mut table = Table::new(&["removed", "workspace", "path"]);
            for base in &self.removed {
                table.push(vec![
                    short(&base.id.to_string()),
                    short(&base.ws_fingerprint.0.to_string()),
                    base.path.display().to_string(),
                ]);
            }
            Doc::from_iter([Block::table(table)])
        }
    }
}

/// What `nodal reclaim --check` answers with: what a reclaim would take away.
pub mod check {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::doctor::size::Bytes;
    use crate::lifecycle::assess::{
        Assessment, CommitGroup, Copies, PathGroup, Reason, Runtime, SameContent,
    };
    use crate::lifecycle::kernel::Verdict;
    use crate::lifecycle::uniqueness::Witness;
    use crate::model::Timestamp;
    use crate::model::reading::{Answered, Reading, Refs, Store};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Field, JOIN, NONE};
    use crate::runtime::attribute::{Note, Source, Standing};

    pub(crate) fn rests_on(record: &Reading, runtime: Option<&Runtime>) -> String {
        let mut lines = vec![stores_line(&record.stores), refs_line(&record.refs)];
        lines.extend(runtime.map(table_line));
        for gap in &record.not_checked {
            lines.push(format!("not checked — {}: {}", gap.what, gap.why));
        }
        lines.join("\n")
    }

    fn stores_line(stores: &[Store]) -> String {
        if stores.is_empty() {
            return String::from("stores: none on this machine to ask");
        }
        let answered = stores.iter().filter(|store| store.answered == Answered::Yes).count();
        let shown: Vec<String> = stores
            .iter()
            .take(NAMED)
            .map(|store| {
                let what = match store.answered {
                    Answered::Yes => String::from("read"),
                    Answered::No => {
                        format!("would not answer ({})", store.why.as_deref().unwrap_or(""))
                    }
                    Answered::NotAsked => {
                        format!("not asked ({})", store.why.as_deref().unwrap_or(""))
                    }
                };
                format!("{} {what}", store.path.display())
            })
            .collect();
        format!(
            "stores asked for a second copy: {answered} of {} read — {}",
            stores.len(),
            named(&shown, stores.len())
        )
    }

    fn refs_line(walked: &Refs) -> String {
        format!(
            "refs: walked {} ({} commit{}); not walked {}",
            if walked.walked.is_empty() { String::from("none") } else { walked.walked.join(JOIN) },
            walked.commits,
            if walked.commits == 1 { "" } else { "s" },
            if walked.not_walked.is_empty() {
                String::from("nothing")
            } else {
                walked.not_walked.join(JOIN)
            }
        )
    }

    fn table_line(runtime: &Runtime) -> String {
        let occupancy = if runtime.occupancy.is_empty() {
            String::from("nothing was read")
        } else {
            format!("occupancy is {}", runtime.occupancy.join(JOIN))
        };
        format!(
            "process table: {}{} — {} read, {} withheld; {occupancy}",
            runtime.how_far(),
            runtime.at.as_deref().map(|at| format!(" {at}")).unwrap_or_default(),
            runtime.read,
            runtime.withheld,
        )
    }

    const NAMED: usize = 6;

    /// What one reclaim would do, without doing any of it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
    pub struct Preflight {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The unit's handle.
        pub slug: String,
        /// Whether a reclaim run now would go ahead rather than refuse.
        pub safe_to_reclaim: bool,
        /// Where the home would go, for a home Nodal made. `None` for a checkout adopted in
        /// place, which a reclaim unregisters and leaves exactly where it is.
        pub trash: Option<PathBuf>,
        /// The reading itself.
        #[serde(flatten)]
        pub assessment: Assessment,
        /// What the same reading says when every unit of the set goes at once.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub together: Option<Together>,
    }

    /// What a reclaim of a whole set would find about one of its units.
    #[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
    pub struct Together {
        /// Every reason, ranked, with the per-unit ones first and the joint ones added.
        pub reasons: Vec<Reason>,
    }

    impl Together {
        /// What a reclaim of the whole set would find about this unit, from the joint verdict.
        #[must_use]
        pub fn of(verdict: &Verdict) -> Self {
            Self { reasons: verdict.reasons() }
        }

        /// Whether a reclaim of the whole set would go ahead over this unit.
        #[must_use]
        pub fn safe(&self) -> bool {
            !self.reasons.iter().any(|reason| reason.needs.refuses())
        }
    }

    impl Serialize for Together {
        fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeStruct as _;

            let mut joint = out.serialize_struct("Together", 2)?;
            joint.serialize_field("safe", &self.safe())?;
            joint.serialize_field("reasons", &self.reasons)?;
            joint.end()
        }
    }

    /// What a reclaim of several units would do, without doing any of it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
    pub struct Preflights {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// One answer per unit, in the order they were named.
        pub units: Vec<Preflight>,
        /// Whether a reclaim of every one of them would go ahead.
        pub safe_together: bool,
    }

    impl Preflights {
        /// The answer over a set of units already read and already joined.
        #[must_use]
        pub fn new(now: Timestamp, units: Vec<Preflight>) -> Self {
            let safe_together = units.iter().all(|unit| match &unit.together {
                Some(together) => together.safe(),
                None => unit.safe_to_reclaim,
            });
            Self { now, units, safe_together }
        }
    }

    impl Render for Preflights {
        const KIND: &'static str = "reclaim preflight";

        fn doc(&self) -> Doc {
            let mut doc = Doc::new();
            for unit in &self.units {
                for block in unit.doc().blocks() {
                    doc.push(block.clone());
                }
                doc.push(Block::blank());
            }
            doc.push(Block::fields(vec![Field::new("together", self.verdict_cell())]));
            doc
        }
    }

    impl Preflights {
        fn verdict_cell(&self) -> String {
            if self.safe_together {
                return format!(
                    "safe — a reclaim of all {} would go ahead; no copy any of them relies on \
                     lives only in another of them",
                    self.units.len()
                );
            }
            format!(
                "refuse — a reclaim of all {} would stop; per-unit safety is not joint safety",
                self.units.len()
            )
        }
    }

    impl Preflight {
        /// The answer for one unit, from one reading of its home.
        #[must_use]
        pub fn new(
            now: Timestamp,
            slug: String,
            trash: Option<PathBuf>,
            assessment: Assessment,
        ) -> Self {
            let verdict = assessment.verdict(Vec::new(), now);
            Self { now, slug, safe_to_reclaim: verdict.safe(), trash, assessment, together: None }
        }

        /// Record what a reclaim of the whole set would find about this unit.
        pub fn together(&mut self, verdict: &Verdict) {
            self.together = Some(Together::of(verdict));
        }
    }

    impl Render for Preflight {
        const KIND: &'static str = "reclaim preflight";

        fn doc(&self) -> Doc {
            let mut fields = vec![
                Field::new("unit", self.slug.clone()),
                Field::new("home", self.assessment.home.display().to_string()),
                Field::new("verdict", self.verdict_cell()),
                Field::new("because", self.because_cell()),
                Field::new("commits", self.commits_cell()),
                Field::new("content", self.content_cell()),
                Field::new("files", self.paths_cell(false)),
                Field::new("state", self.paths_cell(true)),
                Field::new("runtime", self.runtime_cell()),
                Field::new("trash", self.trash_cell()),
                Field::new("with the rest", self.together_cell()),
                Field::new("rests on", self.evidence_cell()),
            ];
            fields.retain(|field| !field.value.is_empty());
            let mut doc = Doc::from_iter([Block::fields(fields)]);
            for note in &self.assessment.notes {
                doc.push(Block::line(note.clone()));
            }
            if let Some(runtime) = &self.assessment.runtime {
                for line in super::super::ps::note_lines(&runtime.notes) {
                    doc.push(Block::line(line));
                }
            }
            doc.push(Block::line(String::from("this command changed nothing")));
            doc
        }
    }

    impl Preflight {
        fn verdict_cell(&self) -> String {
            if self.safe_to_reclaim {
                String::from("safe — a reclaim would go ahead")
            } else {
                String::from("refuse — a reclaim would stop and change nothing")
            }
        }

        fn because_cell(&self) -> String {
            if self.assessment.reasons.is_empty() {
                return String::from(if self.assessment.moves {
                    "nothing that is only here, and nothing standing in the home"
                } else {
                    "nothing that is only here, and the home is not moved"
                });
            }
            self.assessment
                .reasons
                .iter()
                .map(|reason| format!("{}: {}", reason.needs.label(), reason.detail))
                .collect::<Vec<String>>()
                .join("\n")
        }

        fn commits_cell(&self) -> String {
            if self.assessment.commits.is_empty() {
                return String::from("none this checkout does not already hold");
            }
            self.assessment.commits.iter().map(commit_line).collect::<Vec<String>>().join("\n")
        }

        fn content_cell(&self) -> String {
            self.assessment
                .content
                .iter()
                .map(SameContent::line)
                .collect::<Vec<String>>()
                .join("\n")
        }

        fn paths_cell(&self, ignored: bool) -> String {
            let lines: Vec<String> = self
                .assessment
                .paths
                .iter()
                .filter(|group| group.bytes.is_some() == ignored)
                .map(path_line)
                .collect();
            lines.join("\n")
        }

        fn runtime_cell(&self) -> String {
            let Some(runtime) = &self.assessment.runtime else {
                return String::new();
            };
            let mut lines = vec![owned_line(runtime)];
            if runtime.bystanders.is_empty() {
                lines.push(String::from(if unread(&runtime.notes, Source::Environment) {
                    "nothing was found standing in the home, and the process table could not be read"
                } else {
                    "nothing else is standing in the home"
                }));
            } else {
                lines.push(format!(
                    "standing in the home, never signalled: {}{}",
                    {
                        let standing: Vec<String> =
                            runtime.bystanders.iter().map(Standing::label).collect();
                        let total = standing.len();
                        named(&standing, total)
                    },
                    if self.assessment.moves {
                        "; a reclaim would refuse to move the home"
                    } else {
                        "; the home is not moved, so it stops nothing"
                    }
                ));
            }
            lines.join("\n")
        }

        fn evidence_cell(&self) -> String {
            rests_on(&self.assessment.reading, self.assessment.runtime.as_ref())
        }

        fn together_cell(&self) -> String {
            let Some(together) = &self.together else { return String::new() };
            if together.safe() {
                return String::from("safe with the other units named here too");
            }
            let joined: Vec<String> = together
                .reasons
                .iter()
                .map(|reason| format!("{}: {}", reason.needs.label(), reason.detail))
                .collect();
            format!("refuse with the other units named here — {}", joined.join(JOIN))
        }

        fn trash_cell(&self) -> String {
            match &self.trash {
                Some(path) => format!("would move to {}; nothing was moved", path.display()),
                None => {
                    String::from("the home is a checkout adopted in place; a reclaim leaves it")
                }
            }
        }
    }

    fn commit_line(group: &CommitGroup) -> String {
        let sample = named(
            &group
                .sample
                .iter()
                .map(|oid| oid.as_str().chars().take(8).collect())
                .collect::<Vec<String>>(),
            group.count,
        );
        let (means, because) = if group.copies.survives() {
            ("removing this home does not lose it", None)
        } else {
            ("a reclaim keeps this home", group.copies.witness().and_then(Witness::because))
        };
        let row = format!(
            "{} ({}): {sample} — {means}{}",
            group.copies.label(),
            group.count,
            holder(&group.copies)
        );
        match because {
            Some(clause) => format!("{row}\n{clause}"),
            None => row,
        }
    }

    fn holder(copies: &Copies) -> String {
        match copies {
            Copies::SecondLocalCopy { held_by } => format!(", held by {}", held_by.display()),
            _ => String::new(),
        }
    }

    fn path_line(group: &PathGroup) -> String {
        let names: Vec<String> =
            group.sample.iter().map(|path| path.display().to_string()).collect();
        let weight = group.bytes.as_ref().map_or_else(String::new, weight_of);
        format!(
            "{} ({}): {}{weight} — {}",
            group.held.label(),
            group.count,
            named(&names, group.count),
            group.held.why(group.fate)
        )
    }

    fn weight_of(bytes: &Bytes) -> String {
        let floor = if bytes.complete { "" } else { " at least" };
        format!(",{floor} {} apparent", human::bytes(bytes.apparent))
    }

    fn owned_line(runtime: &Runtime) -> String {
        let parts = [
            plural(runtime.groups.len(), "recorded group", "recorded groups"),
            counted(
                &runtime.notes,
                Source::Environment,
                runtime.processes.len(),
                "process by id",
                "processes by id",
            ),
            counted(
                &runtime.notes,
                Source::Docker,
                runtime.containers.len(),
                "container",
                "containers",
            ),
        ];
        format!("would stop: {}", parts.join(JOIN))
    }

    pub(crate) fn counted(
        notes: &[Note],
        signal: Source,
        count: usize,
        one: &str,
        many: &str,
    ) -> String {
        if unread(notes, signal) {
            return format!("{many} could not be read");
        }
        plural(count, one, many)
    }

    fn unread(notes: &[Note], signal: Source) -> bool {
        notes.iter().any(|note| note.unread(signal))
    }

    fn named(items: &[String], total: usize) -> String {
        if items.is_empty() {
            return String::from(NONE);
        }
        let shown = items.len().min(NAMED);
        let more = total.saturating_sub(shown);
        if more == 0 {
            return items[..shown].join(", ");
        }
        format!("{}, and {more} more", items[..shown].join(", "))
    }

    fn plural(count: usize, one: &str, many: &str) -> String {
        format!("{count} {}", if count == 1 { one } else { many })
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::PathBuf;

        use super::{Preflight, Preflights};
        use crate::doctor::size::Bytes;
        use crate::lifecycle::assess::{
            Assessment, CommitGroup, Copies, Fate, Held, PathGroup, Runtime, SameContent,
        };
        use crate::lifecycle::uniqueness::Witness;
        use crate::model::Timestamp;
        use crate::output::Render;
        use crate::runtime::attribute::{Note, Source, Standing};

        fn now() -> Timestamp {
            Timestamp::parse("2026-09-07T09:00:00Z").unwrap()
        }

        fn preflight(assessment: Assessment) -> Preflight {
            Preflight::new(
                now(),
                String::from("worker-import"),
                Some(PathBuf::from("/state/project/trash/E1")),
                assessment,
            )
        }

        fn clear() -> Assessment {
            Assessment {
                home: PathBuf::from("/state/project/e/E1"),
                moves: true,
                ..Assessment::default()
            }
        }

        #[test]
        fn every_answer_says_that_the_command_changed_nothing() {
            let safe = preflight(clear());
            assert!(safe.safe_to_reclaim);
            let lines = safe.doc().lines().join("\n");
            assert!(lines.contains("this command changed nothing"), "{lines}");
            assert!(lines.contains("nothing was moved"), "{lines}");

            let mut refusing = clear();
            refusing.paths.push(group(Held::Untracked));
            refusing.ranked(now());
            let lines = preflight(refusing).doc().lines().join("\n");
            assert!(lines.contains("this command changed nothing"), "{lines}");
            assert!(lines.contains("refuse"), "{lines}");
        }

        fn group(held: Held) -> PathGroup {
            PathGroup {
                held,
                fate: Fate::Trashed,
                count: 1,
                sample: vec![PathBuf::from("scratch.md")],
                bytes: None,
            }
        }

        #[test]
        fn the_verdict_says_which_way_the_reclaim_would_go() {
            assert!(
                preflight(clear()).doc().lines().join("\n").contains("safe — a reclaim would go")
            );
            let mut refusing = clear();
            refusing.paths.push(group(Held::Uncommitted));
            refusing.ranked(now());
            let report = preflight(refusing);
            assert!(!report.safe_to_reclaim);
            assert!(report.doc().lines().join("\n").contains("refuse — a reclaim would stop"));
        }

        #[test]
        fn each_commit_disposition_says_what_it_means_for_the_work() {
            let mut assessment = clear();
            let by = vec![PathBuf::from("/w/project")];
            for copies in [
                Copies::RemoteProved { witness: Witness::checked(by.clone()) },
                Copies::SecondLocalCopy { held_by: PathBuf::from("/w/project") },
                Copies::OnlyHere { witness: Witness::NoRemote },
                Copies::not_checked(Witness::Unchecked),
            ] {
                assessment.commits.push(CommitGroup {
                    copies,
                    count: 1,
                    sample: vec![crate::git::Oid::parse(&"ab".repeat(20)).unwrap()],
                });
            }
            let lines = preflight(assessment).doc().lines().join("\n");
            for label in ["proved on the remote", "second local copy", "only here", "not checked"] {
                assert!(lines.contains(label), "{label} is missing: {lines}");
            }
            assert!(lines.contains("removing this home does not lose it"), "{lines}");
            assert!(lines.contains("a reclaim keeps this home"), "{lines}");
        }

        #[test]
        fn a_row_that_survives_the_reclaim_does_not_say_the_reading_misses_it() {
            let by = vec![PathBuf::from("/w/project")];
            let line = |copies| {
                let mut assessment = clear();
                assessment.commits.push(CommitGroup {
                    copies,
                    count: 1,
                    sample: vec![crate::git::Oid::parse(&"ab".repeat(20)).unwrap()],
                });
                preflight(assessment).doc().lines().join("\n")
            };

            let proved = line(Copies::RemoteProved { witness: Witness::checked(by.clone()) });
            assert!(proved.contains("proved on the remote"), "{proved}");
            assert!(!proved.contains("does not reach them"), "{proved}");

            let only_here = line(Copies::OnlyHere { witness: Witness::checked(by) });
            assert!(only_here.contains("does not reach them"), "{only_here}");

            let not_checked = line(Copies::not_checked(Witness::Unchecked));
            assert!(
                not_checked.contains("nothing here read the remote to check them"),
                "{not_checked}"
            );
        }

        #[test]
        fn the_witness_clause_is_a_line_under_the_commits_row() {
            let mut assessment = clear();
            assessment.commits.push(CommitGroup {
                copies: Copies::not_checked(Witness::Unchecked),
                count: 1,
                sample: vec![crate::git::Oid::parse(&"ab".repeat(20)).unwrap()],
            });
            let lines = preflight(assessment).doc().lines();
            let row = lines.iter().position(|line| line.contains("not checked (1)")).unwrap();
            assert!(lines[row].ends_with("a reclaim keeps this home"), "{}", lines[row]);
            let clause = lines[row + 1].trim_start();
            assert!(clause.starts_with("this home's own remote-tracking refs"), "{clause}");
            assert!(
                clause.ends_with("Fetch in the project checkout and reclaim again."),
                "{clause}"
            );
        }

        #[test]
        fn two_units_that_hold_each_others_only_copy_are_safe_apart_and_not_together() {
            let homes =
                [PathBuf::from("/state/project/e/E1"), PathBuf::from("/state/project/e/E2")];
            let mut units = Vec::new();
            for (mine, theirs) in [(0, 1), (1, 0)] {
                let mut assessment = clear();
                assessment.home = homes[mine].clone();
                assessment.commits.push(CommitGroup {
                    copies: Copies::SecondLocalCopy { held_by: homes[theirs].clone() },
                    count: 2,
                    sample: vec![crate::git::Oid::parse(&"ab".repeat(20)).unwrap()],
                });
                assessment.ranked(now());
                let mut one = preflight(assessment);
                assert!(one.safe_to_reclaim, "each unit is safe on its own");
                let joint = one.assessment.verdict(homes.to_vec(), now());
                one.together(&joint);
                units.push(one);
            }

            let report = Preflights::new(Timestamp::parse("2026-09-07T09:00:00Z").unwrap(), units);
            assert!(!report.safe_together, "the pair is not safe");
            let lines = report.doc().lines().join("\n");
            assert!(
                lines.contains("safe — a reclaim would go ahead"),
                "the per-unit one stays: {lines}"
            );
            assert!(lines.contains("refuse with the other units named here"), "{lines}");
            assert!(lines.contains("which the same removal takes"), "{lines}");
            assert!(
                lines.contains("refuse — a reclaim of all 2 would stop"),
                "the joint verdict is printed: {lines}"
            );

            let written = serde_json::to_value(&report).unwrap();
            assert_eq!(written["safe_together"], serde_json::json!(false));
            assert_eq!(written["units"][0]["safe_to_reclaim"], serde_json::json!(true));
            assert_eq!(written["units"][0]["together"]["safe"], serde_json::json!(false));
        }

        #[test]
        fn a_copy_outside_the_set_still_counts_when_the_set_goes() {
            let mut assessment = clear();
            assessment.commits.push(CommitGroup {
                copies: Copies::SecondLocalCopy { held_by: PathBuf::from("/w/project") },
                count: 1,
                sample: vec![crate::git::Oid::parse(&"ab".repeat(20)).unwrap()],
            });
            assessment.ranked(now());
            let mut one = preflight(assessment);
            let homes = [PathBuf::from("/state/project/e/E1")];
            let joint = one.assessment.verdict(homes.to_vec(), now());
            one.together(&joint);

            assert!(one.safe_to_reclaim);
            let report =
                Preflights::new(Timestamp::parse("2026-09-07T09:00:00Z").unwrap(), vec![one]);
            assert!(report.safe_together);
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("safe with the other units named here too"), "{lines}");
            assert!(lines.contains("safe — a reclaim of all 1 would go ahead"), "{lines}");
        }

        #[test]
        fn same_content_under_another_id_is_named_and_moves_no_verdict() {
            let mut assessment = clear();
            assessment.commits.push(CommitGroup {
                copies: Copies::OnlyHere { witness: Witness::NoRemote },
                count: 1,
                sample: vec![crate::git::Oid::parse(&"ab".repeat(20)).unwrap()],
            });
            assessment.ranked(now());
            let without = preflight(assessment.clone());

            assessment.content.push(SameContent {
                commit: crate::git::Oid::parse(&"ab".repeat(20)).unwrap(),
                reference: String::from("refs/nodal/origin/nodal/payroll"),
                tip: crate::git::Oid::parse(&"cd".repeat(20)).unwrap(),
                tree: crate::git::Oid::parse(&"ef".repeat(20)).unwrap(),
            });
            assessment.ranked(now());
            let with = preflight(assessment);

            assert_eq!(with.safe_to_reclaim, without.safe_to_reclaim, "the row is not evidence");
            assert!(!with.safe_to_reclaim);
            let lines = with.doc().lines().join("\n");
            assert!(lines.contains("same content as refs/nodal/origin/nodal/payroll"), "{lines}");
            assert!(lines.contains("under a different id"), "{lines}");
            assert!(lines.contains("a reclaim keeps this home"), "{lines}");

            let written = serde_json::to_string(&with).unwrap();
            assert!(written.contains("\"disposition\":\"reconstructable\""), "{written}");
        }

        #[test]
        fn a_size_says_that_it_is_apparent_and_why_that_is_not_what_comes_back() {
            let mut assessment = clear();
            assessment.paths.push(PathGroup {
                held: Held::Generated,
                fate: Fate::Trashed,
                count: 1,
                sample: vec![PathBuf::from("target")],
                bytes: Some(Bytes {
                    apparent: 4096,
                    complete: true,
                    exclusive_unknown: String::from("shared blocks"),
                }),
            });
            let report = preflight(assessment);
            assert!(
                report.doc().lines().join("\n").contains("apparent"),
                "{:?}",
                report.doc().lines()
            );
            let written = serde_json::to_string(&report).unwrap();
            assert!(written.contains("exclusive_unknown"), "{written}");
            assert!(written.contains("\"disposition\":\"reconstructable\""), "{written}");
        }

        #[test]
        fn a_signal_that_could_not_be_read_is_never_printed_as_a_zero() {
            let mut assessment = clear();
            assessment.runtime = Some(Runtime {
                notes: vec![Note::new(
                    Source::Environment,
                    "a process scan reads /proc, which macos does not have",
                )],
                ..Runtime::default()
            });
            let lines = preflight(assessment).doc().lines().join("\n");
            assert!(lines.contains("processes by id could not be read"), "{lines}");
            assert!(!lines.contains("0 processes by id"), "{lines}");
            assert!(lines.contains("the process table could not be read"), "{lines}");
        }

        #[test]
        fn nothing_standing_in_the_home_is_said_only_where_the_table_was_read() {
            let unread = Runtime {
                notes: vec![Note::new(
                    Source::Environment,
                    "a process scan reads /proc, which macos does not have",
                )],
                ..Runtime::default()
            };
            for moves in [true, false] {
                let mut assessment = clear();
                assessment.moves = moves;
                assessment.runtime = Some(unread.clone());
                assessment.ranked(now());
                let report = preflight(assessment);
                let lines = report.doc().lines().join("\n");
                assert!(!lines.contains("nothing standing in the home"), "{lines}");
                assert_eq!(report.safe_to_reclaim, !moves, "{lines}");
            }
        }

        #[test]
        fn a_bystander_is_named_and_the_line_says_the_home_would_not_move() {
            let mut assessment = clear();
            assessment.runtime = Some(Runtime {
                bystanders: vec![Standing::new(4711, Some(String::from("tmux")))],
                ..Runtime::default()
            });
            assessment.ranked(now());
            let lines = preflight(assessment).doc().lines().join("\n");
            assert!(lines.contains("tmux (pid 4711)"), "{lines}");
            assert!(lines.contains("never signalled"), "{lines}");
            assert!(lines.contains("would refuse to move the home"), "{lines}");
        }

        #[test]
        fn a_group_says_how_many_it_did_not_name_exactly_once() {
            let mut assessment = clear();
            assessment.paths.push(PathGroup {
                held: Held::Uncommitted,
                fate: Fate::Trashed,
                count: 13,
                sample: (0..10).map(|n| PathBuf::from(format!("f{n}.rs"))).collect(),
                bytes: None,
            });
            let line = preflight(assessment).doc().lines().join("\n");
            assert!(line.contains("uncommitted changes (13)"), "{line}");
            assert_eq!(line.matches("more").count(), 1, "{line}");
            assert!(line.contains("and 7 more"), "the count is not against the total: {line}");
        }

        #[test]
        fn the_two_renderings_carry_one_verdict() {
            let mut assessment = clear();
            assessment.paths.push(group(Held::Untracked));
            assessment.ranked(now());
            let report = preflight(assessment);
            let written: serde_json::Value = serde_json::to_value(&report).unwrap();
            assert_eq!(written["safe_to_reclaim"], serde_json::json!(false));
            assert_eq!(written["reasons"][0]["needs"], serde_json::json!("unique_loss"));
            assert!(report.doc().lines().join("\n").contains("refuse"));
        }
    }
}

/// What `nodal new` answers with: the unit it made, and where.
pub mod created {
    use serde::{Deserialize, Serialize};

    use crate::Result;
    use crate::env::files;
    use crate::model::readiness::{Readiness, State};
    use crate::model::{EnvName, Environment, Manifest, Missing, Origin, Timestamp, Unit};
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Field, NONE};
    use crate::output::view::unit::{self, EnvLine, UnitRow};
    use crate::substrate::tools::Pinned;
    use crate::workspace::tracked::Kept;

    /// How a unit came to be, which is the one thing its report cannot work out for itself.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Arrival {
        /// `nodal new`: a home cloned from a base.
        Created,
        /// `nodal adopt --in-place`: the checkout stayed where it was.
        AdoptedInPlace,
        /// `nodal adopt` of a branch: a home was made for work that already had a name.
        Adopted,
    }

    /// A unit that has just been created or adopted, with the home it was given.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Created {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// How the unit came to be.
        pub arrival: Arrival,
        /// The unit itself, and its one environment.
        pub unit: UnitRow,
        /// Every declared name nothing answered. Never a failure, always a line: a working
        /// copy whose mail credential is absent still runs everything that does not send
        /// mail.
        pub missing: Vec<Missing>,
        /// Every default exclusion row the copy kept because the project tracks the path it
        /// names. Empty on all but the rare project that commits into such a directory, and
        /// one line each when it does, because the home is then larger than the table says.
        #[serde(default)]
        pub kept: Vec<Kept>,
        /// Every generated name Nodal gave a stand-in, because no adapter answered it.
        #[serde(default)]
        pub stand_ins: Vec<EnvName>,
        /// Whether the home holds what its tools were to put in it, part by part.
        #[serde(default = "unmeasured")]
        pub readiness: Readiness,
        /// Every tool the project pins, with what this host answered about it.
        #[serde(default)]
        pub toolchain: Vec<Pinned>,
    }

    fn unmeasured() -> Readiness {
        let why = || String::from("this report was written before a home was asked");
        Readiness {
            dependencies: State::Unknown { why: why() },
            build: State::Unknown { why: why() },
        }
    }

    impl Created {
        /// The report for a unit whose home is written and whose rows are committed.
        ///
        /// # Errors
        /// [`Error::Io`] when the manifest cannot be read, and [`Error::Recipe`] when it is
        /// not a manifest.
        pub fn of(
            unit: &Unit,
            environment: &Environment,
            arrival: Arrival,
            now: Timestamp,
        ) -> Result<Self> {
            let manifest = files::read_manifest(&environment.home)?;
            Ok(Self::from_manifest(unit, environment, &manifest, arrival, now))
        }

        /// The same report, over a manifest the caller already has.
        #[must_use]
        pub fn from_manifest(
            unit: &Unit,
            environment: &Environment,
            manifest: &Manifest,
            arrival: Arrival,
            now: Timestamp,
        ) -> Self {
            let mut row = UnitRow::from_unit(unit);
            row.environment = Some(EnvLine::from_environment(environment));
            Self {
                now,
                arrival,
                unit: row,
                missing: manifest.missing.clone(),
                kept: Vec::new(),
                stand_ins: stand_ins_of(manifest),
                readiness: unmeasured(),
                toolchain: Vec::new(),
            }
        }

        /// The same report, with this host asked about every tool the project pins.
        #[must_use]
        pub fn pinning(mut self, toolchain: Vec<Pinned>) -> Self {
            self.toolchain = toolchain;
            self
        }

        /// The same report, with the home asked what its tools left in it.
        #[must_use]
        pub fn ready(mut self, readiness: Readiness) -> Self {
            self.readiness = readiness;
            self
        }

        /// The same report, with the default exclusion rows the copy kept named on it.
        #[must_use]
        pub fn keeping(mut self, kept: Vec<Kept>) -> Self {
            self.kept = kept;
            self
        }
    }

    impl Render for Created {
        const KIND: &'static str = "created unit";

        fn doc(&self) -> Doc {
            let mut fields = vec![
                Field::new("unit", format!("{}  ({})", self.unit.slug, self.unit.branch)),
                Field::new("home", home_cell(&self.unit)),
                Field::new("ports", ports_cell(&self.unit)),
            ];
            if self.unit.objective.is_some() {
                fields.push(Field::new("for", unit::objective_cell(&self.unit)));
            }
            if !self.missing.is_empty() && self.arrival == Arrival::Created {
                fields.push(Field::new("no value", missing_cell(&self.missing)));
            }
            if !self.stand_ins.is_empty() {
                fields.push(Field::new("stand-in", stand_in_cell(&self.stand_ins)));
            }
            if !self.kept.is_empty() {
                fields.push(Field::new("kept", kept_cell(&self.kept)));
            }
            for (part, state) in self.readiness.parts() {
                let label = match state {
                    State::Ready => continue,
                    State::Cold { .. } => "not ready",
                    State::Unknown { .. } => "not checked",
                };
                if let Some(why) = state.why() {
                    fields.push(Field::new(label, format!("{part}: {why}")));
                }
            }
            for pinned in &self.toolchain {
                fields.push(Field::new("toolchain", pinned.line()));
            }
            let mut doc = Doc::from_iter([Block::fields(fields)]);
            if let Some(summary) = self.summary() {
                doc.push(Block::blank());
                doc.push(Block::line(summary));
                for name in &self.missing {
                    doc.push(Block::line(name.name.to_string()).at(2));
                }
            }
            doc
        }
    }

    impl Created {
        fn summary(&self) -> Option<String> {
            let what = match self.arrival {
                Arrival::Created => return None,
                Arrival::AdoptedInPlace => "in place",
                Arrival::Adopted => "into a home of its own",
            };
            Some(format!("adopted {} {what}; {}", self.unit.slug, self.shortfall()))
        }

        fn shortfall(&self) -> String {
            match self.missing.len() {
                0 => String::from("every declared env name has a value here"),
                1 => String::from("1 declared env name missing locally"),
                count => format!("{count} declared env names missing locally"),
            }
        }
    }

    fn home_cell(unit: &UnitRow) -> String {
        unit.environment
            .as_ref()
            .map_or_else(|| String::from(NONE), |env| env.home.display().to_string())
    }

    fn ports_cell(unit: &UnitRow) -> String {
        let Some(environment) = &unit.environment else { return String::from(NONE) };
        if environment.ports.0.is_empty() {
            return String::from(NONE);
        }
        environment
            .ports
            .0
            .iter()
            .map(|(name, port)| format!("{name} :{port}"))
            .collect::<Vec<String>>()
            .join(" · ")
    }

    fn missing_cell(missing: &[Missing]) -> String {
        missing.iter().map(|line| line.name.to_string()).collect::<Vec<String>>().join("\n")
    }

    fn stand_ins_of(manifest: &Manifest) -> Vec<EnvName> {
        manifest
            .env
            .iter()
            .filter(|(_, origin)| **origin == Origin::StandIn)
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn stand_in_cell(names: &[EnvName]) -> String {
        let mut lines: Vec<String> = names.iter().map(ToString::to_string).collect();
        lines.push(String::from("nodal made these values so a generate step can run"));
        lines.push(String::from("no service answers on them; an adapter replaces them"));
        lines.join("\n")
    }

    fn kept_cell(kept: &[Kept]) -> String {
        kept.iter().map(Kept::to_string).collect::<Vec<String>>().join("\n")
    }
}

/// What a machine has left behind: what `nodal doctor` answers with.
pub mod doctor {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::model::Timestamp;
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Field, Table};
    use crate::workspace::sharing::{self, Sharing};

    const HERE: [&str; 5] = ["what", "kind", "size", "state", "intent"];

    const ELSEWHERE: [&str; 3] = ["what", "kind", "size"];

    const UNPUSHED: [&str; 4] = ["branch", "commits", "last commit", "upstream"];

    const SAFE: [&str; 3] = ["branch", "last commit", "where its commits are"];

    const GONE: &str = "gone";

    const INTENT_WIDTH: usize = 56;

    /// The line that closes every report, in both renderings.
    pub const CLOSING: &str = "nodal read this machine. it removed nothing and moved nothing.";

    /// What kind of thing a row is.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Kind {
        /// Another checkout of this repository, which another tool made. Under the
        /// checkout, beside it, or anywhere else the tool put it.
        Worktree,
        /// Generated build state that nothing has written to for a long time.
        StaleCache,
        /// A container that has stopped and is still there.
        ExitedContainer,
        /// A volume no container refers to.
        DanglingVolume,
        /// A directory named as a Nodal database, with no row in the registry.
        OrphanDatabase,
        /// A project holding more open units than the threshold.
        UnitCount,
        /// A unit home that holds work no other copy on this machine or on a remote has.
        UniqueWork,
    }

    impl Kind {
        /// What this kind is called in a row.
        #[must_use]
        pub const fn label(self) -> &'static str {
            match self {
                Self::Worktree => "worktree",
                Self::StaleCache => "stale cache",
                Self::ExitedContainer => "exited container",
                Self::DanglingVolume => "dangling volume",
                Self::OrphanDatabase => "orphan database",
                Self::UnitCount => "unit count",
                Self::UniqueWork => "unique work",
            }
        }
    }

    /// One thing doctor found.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Finding {
        /// What kind of thing it is.
        pub kind: Kind,
        /// What it is called: a path, a container name, a volume name.
        pub what: String,
        /// What it holds, or `None` when nothing could measure it. A locked worktree has
        /// no size here, because doctor does not read inside one.
        pub bytes: Option<u64>,
        /// Whether the figure is the whole of it. `false` means an entry could not be read,
        /// so the size is a floor.
        #[serde(default)]
        pub partial: bool,
        /// What is true of it, in the words a report uses: `unpushed 3`, `dirty 12`,
        /// `behind 4`, `locked`.
        #[serde(default)]
        pub state: Vec<String>,
        /// Why the thing was made, where a record of that survives.
        #[serde(default)]
        pub intent: Option<String>,
    }

    impl Finding {
        /// A finding of this kind, by this name, with nothing else known yet.
        #[must_use]
        pub fn new(kind: Kind, what: impl Into<String>) -> Self {
            Self {
                kind,
                what: what.into(),
                bytes: None,
                partial: false,
                state: Vec::new(),
                intent: None,
            }
        }

        /// The same finding with a size.
        #[must_use]
        pub const fn sized(mut self, bytes: u64, complete: bool) -> Self {
            self.bytes = Some(bytes);
            self.partial = !complete;
            self
        }

        /// The same finding with one more word of state.
        #[must_use]
        pub fn says(mut self, state: impl Into<String>) -> Self {
            self.state.push(state.into());
            self
        }

        /// The size as a person reads it, with a mark when it is a floor.
        #[must_use]
        pub fn size(&self) -> String {
            match self.bytes {
                None => String::from(human::NONE),
                Some(bytes) if self.partial => format!("{}+", human::bytes(bytes)),
                Some(bytes) => human::bytes(bytes),
            }
        }
    }

    /// Where a local branch's commits already are, which is what says whether losing the
    /// branch would lose work.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Standing {
        /// A reading of the remote itself does not reach the commits of this branch. The
        /// loudest bucket there is: the work is here and the remote has not got it.
        OnlyHere,
        /// This checkout has not seen the commits of this branch on any remote.
        Unpushed,
        /// The default branch does not hold it, and a remote-tracking ref of this checkout
        /// reaches every commit of it.
        SeenOnRemote,
        /// A reading of the remote itself reaches every commit of it.
        OnRemote,
        /// The default branch already holds it.
        Merged,
    }

    impl Standing {
        /// What this bucket is called in a report.
        #[must_use]
        pub const fn label(self) -> &'static str {
            match self {
                Self::OnlyHere => "only here",
                Self::Unpushed => "unpushed",
                Self::OnRemote => "on the remote",
                Self::SeenOnRemote => "seen on a remote",
                Self::Merged => "merged",
            }
        }
    }

    /// One local branch that no worktree has checked out.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BranchRow {
        /// The short name, without `refs/heads/`.
        pub name: String,
        /// Which bucket it is in.
        pub standing: Standing,
        /// How many of its commits this checkout has not seen on any remote.
        pub unpushed: usize,
        /// The remote-tracking branch it is set to follow, `None` when it follows none.
        #[serde(default)]
        pub upstream: Option<String>,
        /// When the commit at its tip was made.
        pub committed: Timestamp,
        /// Whether the upstream it names is not there any more. A `fetch --prune` after
        /// somebody deleted the remote branch leaves this shape, and it is the case where a
        /// person's own tool has stopped telling them where the work is.
        #[serde(default)]
        pub upstream_gone: bool,
    }

    /// The local branches of the surveyed checkout that no worktree has checked out.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
    pub struct Branches {
        /// The branch the merged bucket is measured against, `None` when this repository
        /// has none.
        #[serde(default)]
        pub base: Option<String>,
        /// Every branch, loudest first.
        #[serde(default)]
        pub rows: Vec<BranchRow>,
        /// Whether a reading of the remote itself stood behind the table.
        #[serde(default)]
        pub checked: bool,
        /// Whether the safe buckets print row by row (`--all`).
        #[serde(default, skip_serializing)]
        pub expand: bool,
    }

    impl Branches {
        /// The rows of one bucket, in the order they were found.
        #[must_use]
        pub fn bucket(&self, standing: Standing) -> Vec<&BranchRow> {
            self.rows.iter().filter(|row| row.standing == standing).collect()
        }
    }

    /// The checkout the command was run in, and the project it belongs to.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Checkout {
        /// The top of the working tree.
        pub root: PathBuf,
        /// The project the registry names for that tree, `None` when it knows none. Doctor
        /// works before any unit exists, which is the state it is most needed in.
        pub project: Option<String>,
    }

    /// What a source could not read. A note is not a failure: it is the difference between
    /// "nothing is there" and "I could not see".
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Note {
        /// Which source could not answer.
        pub source: String,
        /// What it said, in one line.
        pub why: String,
    }

    /// What the trash under the state root holds: homes a reclaim took away and `gc` has
    /// not removed yet.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Trash {
        /// How many reclaimed homes are in it.
        pub homes: usize,
        /// What they hold, as the sum of the files under them.
        pub bytes: u64,
        /// Whether every entry was read. `false` means the figure is a floor.
        pub complete: bool,
    }

    impl Default for Trash {
        fn default() -> Self {
            Self { homes: 0, bytes: 0, complete: true }
        }
    }

    impl Trash {
        /// The header line: how many homes and how much disk, or that there are none.
        #[must_use]
        pub fn line(&self) -> String {
            if self.homes == 0 {
                return String::from("no reclaimed home is waiting for gc");
            }
            let size = if self.complete {
                human::bytes(self.bytes)
            } else {
                format!("{}+", human::bytes(self.bytes))
            };
            format!(
                "{} reclaimed {} holding {size}",
                self.homes,
                if self.homes == 1 { "home" } else { "homes" }
            )
        }
    }

    /// What a machine has left behind.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Doctor {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The checkout the command was run in, `None` when it was run outside one.
        pub checkout: Option<Checkout>,
        /// The state root this machine keeps its homes under.
        pub state_root: PathBuf,
        /// What Nodal recorded about sharing file blocks there, and `None` where nothing
        /// has recorded it yet. A state root that cannot share blocks between files makes
        /// every unit home a full copy, and a person who is on one has no other way to
        /// learn it before the first home is made.
        pub sharing: Option<Sharing>,
        /// What belongs to this project, largest first.
        pub here: Vec<Finding>,
        /// What belongs to another project, largest first. Names and sizes only.
        pub elsewhere: Vec<Finding>,
        /// What the trash under the state root holds.
        #[serde(default)]
        pub trash: Trash,
        /// The local branches of this checkout that no worktree has checked out.
        #[serde(default)]
        pub branches: Branches,
        /// What a source could not read.
        pub notes: Vec<Note>,
    }

    impl Doctor {
        fn state_root_line(&self) -> String {
            self.sharing
                .as_ref()
                .map_or_else(|| sharing::unrecorded(&self.state_root), Sharing::fact)
        }
    }

    impl Render for Doctor {
        const KIND: &'static str = "doctor";

        fn doc(&self) -> Doc {
            let mut doc = Doc::new();
            doc.push(
                Block::fields(vec![
                    Field::new("state root", self.state_root_line()),
                    Field::new("trash", self.trash.line()),
                ])
                .at(0),
            );
            doc.push(Block::blank());
            doc.push(Block::fields(vec![Field::new("this project", self.subject())]).at(0));
            doc.push(section(&self.here, &HERE, "nothing of this project is left behind"));
            doc.push(Block::blank());
            doc.push(
                Block::fields(vec![Field::new("not this project", "other projects' leftovers")])
                    .at(0),
            );
            doc.push(section(&self.elsewhere, &ELSEWHERE, "nothing of another project is here"));
            doc.push(Block::blank());
            doc.push(
                Block::fields(vec![Field::new("branches", "local branches with no worktree")])
                    .at(0),
            );
            for block in self.branch_blocks() {
                doc.push(block);
            }
            if !self.notes.is_empty() {
                doc.push(Block::blank());
            }
            for note in &self.notes {
                doc.push(Block::line(format!("{}: {}", note.source, note.why)).at(0));
            }
            doc.push(Block::blank());
            doc.push(Block::line(CLOSING).at(0));
            doc
        }
    }

    impl Doctor {
        fn subject(&self) -> String {
            let Some(checkout) = &self.checkout else {
                return String::from(
                    "no checkout here; every finding is under \"not this project\"",
                );
            };
            let root = checkout.root.display().to_string();
            checkout
                .project
                .as_ref()
                .map_or_else(|| root.clone(), |name| format!("{name}{}{root}", human::JOIN))
        }
    }

    impl Doctor {
        fn branch_blocks(&self) -> Vec<Block> {
            if self.branches.rows.is_empty() {
                return vec![Block::line("no local branch is without a worktree")];
            }
            let mut blocks = vec![self.loud()];
            for standing in [Standing::Merged, Standing::OnRemote, Standing::SeenOnRemote] {
                blocks.extend(self.safe(standing));
            }
            blocks
        }

        fn loud(&self) -> Block {
            let mut unpushed = self.branches.bucket(Standing::OnlyHere);
            unpushed.extend(self.branches.bucket(Standing::Unpushed));
            if unpushed.is_empty() {
                return Block::line(if self.branches.checked {
                    "no branch holds a commit the remote has not got"
                } else {
                    "no branch holds a commit this checkout has not seen on a remote"
                });
            }
            let mut table = Table::new(&UNPUSHED);
            for row in unpushed {
                table.push(vec![
                    row.name.clone(),
                    format!("{} {}", row.standing.label(), row.unpushed),
                    human::span(self.now, row.committed),
                    upstream(row),
                ]);
            }
            Block::table(table)
        }

        fn safe(&self, standing: Standing) -> Vec<Block> {
            let rows = self.branches.bucket(standing);
            if rows.is_empty() {
                return Vec::new();
            }
            let count =
                Block::line(format!("branches {}: {}", self.bucket_name(standing), rows.len()));
            if !self.branches.expand {
                return vec![count];
            }
            let mut table = Table::new(&SAFE);
            for row in rows {
                table.push(vec![
                    row.name.clone(),
                    human::span(self.now, row.committed),
                    self.bucket_name(standing),
                ]);
            }
            vec![count, Block::table(table)]
        }

        fn bucket_name(&self, standing: Standing) -> String {
            match (standing, &self.branches.base) {
                (Standing::Merged, Some(base)) => format!("merged into {base}"),
                (Standing::Merged, None) => String::from("merged"),
                (Standing::SeenOnRemote, _) => {
                    String::from("unmerged, every commit seen on a remote")
                }
                (Standing::OnRemote, _) => String::from("unmerged, every commit on the remote"),
                (Standing::OnlyHere | Standing::Unpushed, _) => String::from("unpushed"),
            }
        }
    }

    fn upstream(row: &BranchRow) -> String {
        if row.upstream_gone {
            return String::from(GONE);
        }
        row.upstream.clone().unwrap_or_else(|| String::from(human::NONE))
    }

    fn section(findings: &[Finding], columns: &[&str], empty: &str) -> Block {
        if findings.is_empty() {
            return Block::line(empty);
        }
        let mut table = Table::new(columns);
        for finding in findings {
            table.push(cells(finding, columns.len()));
        }
        Block::table(table)
    }

    fn cells(finding: &Finding, columns: usize) -> Vec<String> {
        let mut row = vec![finding.what.clone(), finding.kind.label().to_owned(), finding.size()];
        if columns > 3 {
            row.push(human::join(&finding.state));
            row.push(shorten(finding.intent.as_deref()));
        }
        row
    }

    fn shorten(intent: Option<&str>) -> String {
        let Some(intent) = intent else {
            return String::from(human::NONE);
        };
        let one_line: String = intent.split_whitespace().collect::<Vec<&str>>().join(" ");
        if one_line.chars().count() <= INTENT_WIDTH {
            return one_line;
        }
        let cut: String = one_line.chars().take(INTENT_WIDTH - 1).collect();
        format!("{}…", cut.trim_end())
    }

    #[cfg(test)]
    #[allow(clippy::expect_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::PathBuf;

        use super::{
            BranchRow, Branches, CLOSING, Checkout, Doctor, Finding, Kind, Note, Standing, Trash,
            shorten,
        };
        use crate::model::Timestamp;
        use crate::output::Render;
        use crate::workspace::sharing::{Shares, Sharing};

        fn at(text: &str) -> Timestamp {
            Timestamp::parse(text).expect("a fixed instant")
        }

        fn report() -> Doctor {
            Doctor {
                now: at("2026-09-07T12:00:00Z"),
                checkout: Some(Checkout {
                    root: "/home/j/code/storefront".into(),
                    project: Some(String::from("storefront")),
                }),
                here: vec![
                    Finding::new(Kind::Worktree, ".claude/worktrees/auth")
                        .sized(7_850_000_000, true)
                        .says("unpushed 3")
                        .says("dirty 12"),
                    Finding::new(Kind::Worktree, ".claude/worktrees/held").says("locked"),
                ],
                elsewhere: vec![
                    Finding::new(Kind::StaleCache, "/home/j/other/.next")
                        .sized(3_330_000_000, true),
                ],
                branches: branches(),
                state_root: PathBuf::from("/home/j/.nodal"),
                sharing: Some(sharing(Shares::Yes)),
                trash: Trash { homes: 2, bytes: 1_400_000_000, complete: true },
                notes: vec![Note {
                    source: String::from("docker"),
                    why: String::from("docker is not installed"),
                }],
            }
        }

        fn sharing(shares: Shares) -> Sharing {
            let filesystem = if shares == Shares::Yes { "btrfs" } else { "ext4" };
            Sharing {
                root: PathBuf::from("/home/j/.nodal"),
                filesystem: Some(String::from(filesystem)),
                shares,
                probed_at: at("2026-03-02T09:00:00Z"),
                device: Some(66),
            }
        }

        fn branches() -> Branches {
            Branches {
                base: Some(String::from("origin/main")),
                rows: vec![
                    branch("importer/retry", Standing::Unpushed, 33, true),
                    branch("hotfix/logs", Standing::Unpushed, 2, false),
                    branch("shipped", Standing::Merged, 0, false),
                    branch("review/api", Standing::SeenOnRemote, 0, false),
                ],
                expand: false,
                checked: false,
            }
        }

        fn branch(name: &str, standing: Standing, unpushed: usize, gone: bool) -> BranchRow {
            BranchRow {
                name: String::from(name),
                standing,
                unpushed,
                upstream: gone.then(|| format!("origin/{name}")),
                committed: at("2026-09-01T12:00:00Z"),
                upstream_gone: gone,
            }
        }

        #[test]
        fn doctor_says_the_state_root_shares_blocks() {
            let text = report().doc().to_string();
            let line = header(&text);
            assert!(line.contains("/home/j/.nodal"), "{line}");
            assert!(line.contains("btrfs"), "{line}");
            assert!(line.contains("nodal shares blocks here"), "{line}");
            assert!(!line.contains("full copy"), "{line}");
        }

        #[test]
        fn doctor_says_when_nodal_does_not_share_blocks_at_the_state_root() {
            let line = header(&with(sharing(Shares::No)).doc().to_string());
            assert!(line.contains("ext4"), "{line}");
            assert!(line.contains("nodal does not share blocks here"), "{line}");
            assert!(line.contains("full copy"), "{line}");
        }

        #[test]
        fn doctor_says_when_the_question_could_not_be_put() {
            let refused = Shares::could_not_ask(&std::io::Error::from_raw_os_error(libc::EROFS));
            let line = header(&with(sharing(refused)).doc().to_string());
            assert!(line.contains("could not ask"), "{line}");
            assert!(line.contains(&format!("errno {}", libc::EROFS)), "{line}");
            assert!(!line.contains("does not share blocks"), "{line}");
        }

        #[test]
        fn doctor_says_when_there_is_no_record() {
            let mut unrecorded = report();
            unrecorded.sharing = None;
            let line = header(&unrecorded.doc().to_string());
            assert!(line.contains("/home/j/.nodal"), "{line}");
            assert!(line.contains("has not recorded"), "{line}");
            assert!(line.contains("--reprobe"), "{line}");
            assert!(!line.contains("full copy"), "{line}");
        }

        #[test]
        fn doctor_prints_no_fix() {
            let line = header(&with(sharing(Shares::No)).doc().to_string());
            assert!(!line.contains("move the state root"), "{line}");
        }

        fn with(record: Sharing) -> Doctor {
            Doctor { sharing: Some(record), ..report() }
        }

        fn header(text: &str) -> String {
            text.lines()
                .find(|line| line.contains("state root"))
                .expect("the state root line")
                .into()
        }

        #[test]
        fn every_branch_holding_commits_no_remote_has_is_a_row_of_its_own() {
            let text = report().doc().to_string();
            let line = text.lines().find(|line| line.contains("importer/retry")).expect("the row");
            assert!(line.contains("33"), "the count of commits nobody else has: {line}");
            assert!(line.contains('d'), "how old the last commit is: {line}");
            assert!(line.contains("gone"), "and that its upstream is not there: {line}");
            assert!(text.contains("hotfix/logs"), "{text}");
        }

        #[test]
        fn a_branch_whose_commits_are_elsewhere_is_a_count_and_not_a_row() {
            let text = report().doc().to_string();
            assert!(text.contains("branches merged into origin/main: 1"), "{text}");
            assert!(text.contains("branches unmerged, every commit seen on a remote: 1"), "{text}");
            assert!(!text.contains("shipped"), "a safe branch is not a row by default: {text}");
            assert!(!text.contains("review/api"), "{text}");
        }

        #[test]
        fn all_opens_the_safe_buckets_without_changing_what_was_found() {
            let mut opened = report();
            opened.branches.expand = true;
            let text = opened.doc().to_string();
            assert!(text.contains("shipped"), "{text}");
            assert!(text.contains("review/api"), "{text}");
            assert!(
                text.contains("branches merged into origin/main: 1"),
                "the counts stay: {text}"
            );
            assert!(text.contains("importer/retry"), "and so does the loud bucket: {text}");
        }

        #[test]
        fn a_checkout_whose_branches_all_have_worktrees_says_so() {
            let mut quiet = report();
            quiet.branches = Branches::default();
            let text = quiet.doc().to_string();
            assert!(text.contains("no local branch is without a worktree"), "{text}");
        }

        #[test]
        fn a_checkout_with_no_unpushed_branch_says_that_and_still_counts_the_rest() {
            let mut safe = report();
            safe.branches.rows.retain(|row| row.standing != Standing::Unpushed);
            let text = safe.doc().to_string();
            assert!(
                text.contains("no branch holds a commit this checkout has not seen on a remote"),
                "{text}"
            );
            assert!(text.contains("branches merged into origin/main: 1"), "{text}");
        }

        #[test]
        fn the_report_ends_by_saying_nothing_was_removed() {
            let text = report().doc().to_string();
            assert!(text.trim_end().ends_with(CLOSING), "{text}");
        }

        #[test]
        fn no_word_of_the_report_says_anything_was_taken_away() {
            let text = report().doc().to_string().to_lowercase();
            for word in ["deleted", "removed the", "cleaned", "freed", "pruned", "dropped"] {
                assert!(!text.contains(word), "{word:?} is in a report that only reads: {text}");
            }
        }

        #[test]
        fn the_second_section_carries_names_and_sizes_and_no_more() {
            let text = report().doc().to_string();
            let (_, tail) = text.split_once("not this project").expect("the second section");
            assert!(tail.contains("3.3 GB"), "{tail}");
            assert!(!tail.to_uppercase().contains("INTENT"), "{tail}");
            assert!(!tail.to_uppercase().contains("STATE"), "{tail}");
        }

        #[test]
        fn a_locked_worktree_has_no_size_because_doctor_did_not_look_inside() {
            let text = report().doc().to_string();
            let line = text.lines().find(|line| line.contains("held")).expect("the locked row");
            assert!(line.contains("locked"), "{line}");
            assert!(line.contains(crate::output::human::NONE), "{line}");
        }

        #[test]
        fn a_long_intent_is_cut_to_one_line() {
            let long = "a ".repeat(80);
            let cut = shorten(Some(&long));
            assert!(cut.chars().count() <= 56, "{cut}");
            assert!(cut.ends_with('…'), "{cut}");
            assert_eq!(shorten(Some("two\nlines")), "two lines");
            assert_eq!(shorten(None), crate::output::human::NONE);
        }
    }
}

/// What `nodal done` answers with.
pub mod done {
    use serde::{Deserialize, Serialize};

    use crate::model::{BranchName, Slug, Timestamp, UnitStatus};
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Field};

    const NETWORK: &str =
        "one `git push`, run through your own git; nothing else left this machine";

    const NO_PULL_REQUEST: &str = "none opened; nodal opens none";

    /// What one `nodal done` did.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Done {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The unit's handle.
        pub slug: Slug,
        /// The branch that was pushed.
        pub branch: BranchName,
        /// The remote it went to, by name.
        pub remote: String,
        /// The host that remote names, when it names one rather than a path.
        pub host: Option<String>,
        /// The refs that were sent, in the order they were given to `git push`.
        pub pushed: Vec<String>,
        /// The work-in-progress ref the push carried, which is only ever the one `--wip`
        /// asked to send. A snapshot that stayed here is a note, not this field.
        pub snapshot: Option<String>,
        /// Where the change is opened, when the host is one Nodal knows a page for.
        pub compare: Option<String>,
        /// The state the unit is in now.
        pub status: UnitStatus,
        /// What could not be answered. A note is never a failure.
        pub notes: Vec<String>,
    }

    impl Render for Done {
        const KIND: &'static str = "done unit";

        fn doc(&self) -> Doc {
            let mut doc = Doc::from_iter([Block::fields(vec![
                Field::new("unit", format!("{} ({})", self.slug, status_label(self.status))),
                Field::new("pushed", self.pushed_cell()),
                Field::new("network", NETWORK),
                Field::new("compare", self.compare_cell()),
                Field::new("pull request", NO_PULL_REQUEST),
            ])]);
            for note in &self.notes {
                doc.push(Block::line(note.clone()));
            }
            doc
        }
    }

    impl Done {
        fn pushed_cell(&self) -> String {
            let refs = self.pushed.join(" and ");
            format!("{refs} to {}", self.remote)
        }

        fn compare_cell(&self) -> String {
            if let Some(url) = &self.compare {
                return url.clone();
            }
            match &self.host {
                Some(host) => format!("no compare page is known for {host}; the branch is pushed"),
                None => format!("{} names a path, which serves no compare page", self.remote),
            }
        }
    }

    const fn status_label(status: UnitStatus) -> &'static str {
        match status {
            UnitStatus::Open => "open",
            UnitStatus::Review => "review",
            UnitStatus::Merged => "merged",
            UnitStatus::Archived => "archived",
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use super::Done;
        use crate::model::{BranchName, Slug, Timestamp, UnitStatus};
        use crate::output::Render;

        fn done() -> Done {
            Done {
                now: Timestamp::parse("2026-09-07T09:00:00Z").unwrap(),
                slug: Slug::parse("worker-import").unwrap(),
                branch: BranchName::parse("nodal/worker-import").unwrap(),
                remote: String::from("origin"),
                host: Some(String::from("github.com")),
                pushed: vec![
                    String::from("refs/heads/nodal/worker-import"),
                    String::from("refs/nodal/01J/wip"),
                ],
                snapshot: Some(String::from("refs/nodal/01J/wip")),
                compare: Some(String::from("https://github.com/a/b/compare/nodal/worker-import")),
                status: UnitStatus::Review,
                notes: Vec::new(),
            }
        }

        #[test]
        fn the_report_names_every_ref_that_went_and_the_one_command_that_sent_them() {
            let lines = done().doc().lines().join("\n");
            assert!(lines.contains("refs/heads/nodal/worker-import"), "{lines}");
            assert!(lines.contains("refs/nodal/01J/wip"), "{lines}");
            assert!(lines.contains("one `git push`"), "{lines}");
            assert!(lines.contains("worker-import (review)"), "{lines}");
        }

        #[test]
        fn the_report_says_that_no_pull_request_was_opened() {
            let lines = done().doc().lines().join("\n");
            assert!(lines.contains("pull request"), "{lines}");
            assert!(lines.contains("nodal opens none"), "{lines}");
        }

        #[test]
        fn a_host_with_no_known_page_is_said_so_rather_than_guessed_at() {
            let mut report = done();
            report.compare = None;
            report.host = Some(String::from("git.example.invalid"));
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("no compare page is known for git.example.invalid"), "{lines}");
        }
    }
}

/// What a home is activated with: the names, where each came from, and what is missing.
pub mod env {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::model::manifest::{Manifest, Missing, Origin, Want};
    use crate::model::{EnvName, Slug, Timestamp};
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Field, Table};

    /// One variable of an activated home, as a report may speak of it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct VarLine {
        /// The name.
        pub name: EnvName,
        /// Who supplied the value.
        pub origin: Origin,
    }

    /// The answer to `nodal env`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct EnvReport {
        /// When the report was taken.
        pub now: Timestamp,
        /// The home it is about.
        pub home: PathBuf,
        /// The unit's handle.
        pub unit: Slug,
        /// Every name the home carries, in the order `.nodal/env` lists them.
        pub vars: Vec<VarLine>,
        /// Every declared name no source answered.
        pub missing: Vec<Missing>,
    }

    impl EnvReport {
        /// The report a home's manifest describes.
        #[must_use]
        pub fn from_manifest(manifest: &Manifest, now: Timestamp) -> Self {
            Self {
                now,
                home: manifest.home.clone(),
                unit: manifest.slug.clone(),
                vars: manifest
                    .env
                    .iter()
                    .map(|(name, origin)| VarLine { name: name.clone(), origin: *origin })
                    .collect(),
                missing: manifest.missing.clone(),
            }
        }
    }

    impl Render for EnvReport {
        const KIND: &'static str = "environment report";

        fn doc(&self) -> Doc {
            let mut doc = Doc::from_iter([Block::fields(vec![
                Field::new("unit", self.unit.to_string()),
                Field::new("home", self.home.display().to_string()),
            ])]);
            doc.push(Block::blank());
            doc.push(Block::table(vars_table(&self.vars)));
            if let Some(line) = self.stand_in_line() {
                doc.push(Block::blank());
                doc.push(Block::line(line));
            }
            if self.missing.is_empty() {
                return doc;
            }
            doc.push(Block::blank());
            doc.push(Block::line("missing"));
            doc.push(Block::table(missing_table(&self.missing)).at(2));
            doc
        }
    }

    impl EnvReport {
        /// Every name that holds a stand-in, in the order the file lists them.
        #[must_use]
        pub fn stand_ins(&self) -> Vec<&EnvName> {
            self.vars
                .iter()
                .filter(|var| var.origin == Origin::StandIn)
                .map(|var| &var.name)
                .collect()
        }

        fn stand_in_line(&self) -> Option<String> {
            let names = self.stand_ins();
            if names.is_empty() {
                return None;
            }
            let list: Vec<String> = names.iter().map(ToString::to_string).collect();
            Some(format!(
                "{list} {holds} a stand-in: nodal made the value so a generate step can run, \
                 and no service answers on it",
                list = list.join(", "),
                holds = if list.len() == 1 { "holds" } else { "hold" },
            ))
        }
    }

    fn vars_table(vars: &[VarLine]) -> Table {
        let mut table = Table::new(&["name", "from"]);
        for var in vars {
            table.push(vec![var.name.to_string(), String::from(origin(var.origin))]);
        }
        table
    }

    fn missing_table(missing: &[Missing]) -> Table {
        let mut table = Table::new(&["name", "wanted from"]);
        for line in missing {
            table.push(vec![line.name.to_string(), String::from(want(line.want))]);
        }
        table
    }

    const fn origin(origin: Origin) -> &'static str {
        match origin {
            Origin::Identity => "nodal",
            Origin::Generated => "this unit",
            Origin::Machine => "your own secrets file",
            Origin::StandIn => "a stand-in",
        }
    }

    const fn want(want: Want) -> &'static str {
        match want {
            Want::Generated => "a service of this unit",
            Want::Secret | Want::RequiredLocal => crate::env::secrets::DISPLAY_PATH,
        }
    }
}

/// The ledger: what has happened in a unit, as `nodal explain` prints it.
pub mod event {
    use serde::{Deserialize, Serialize};

    use crate::model::{Epistemic, Event, EventKind, Slug, Timestamp};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Table};

    /// Events, in the order the producer chose, with the unit they belong to when they all
    /// belong to one.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct EventLog {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The unit, when the log is of one unit rather than of a project.
        pub unit: Option<Slug>,
        /// The events themselves, most recent last.
        pub events: Vec<Event>,
    }

    impl Render for EventLog {
        const KIND: &'static str = "event log";

        fn doc(&self) -> Doc {
            if self.events.is_empty() {
                return Doc::from_iter([Block::line("nothing recorded yet")]);
            }
            Doc::from_iter([Block::table(table(&self.events, self.now))])
        }
    }

    const COLUMNS: [&str; 5] = ["when", "kind", "actor", "how", "what"];

    pub(crate) fn table(events: &[Event], now: Timestamp) -> Table {
        let mut table = Table::new(&COLUMNS);
        for event in events {
            table.push(vec![
                human::since(now, event.ts),
                kind_label(event.kind).to_owned(),
                event.actor.name.to_string(),
                epistemic_label(event.epistemic).to_owned(),
                event.body.lines().next().unwrap_or("").to_owned(),
            ]);
        }
        table
    }

    /// The word an event kind carries in output, in one place.
    #[must_use]
    pub fn kind_label(kind: EventKind) -> &'static str {
        match kind {
            EventKind::Attached => "attached",
            EventKind::Detached => "detached",
            EventKind::Command => "command",
            EventKind::Commit => "commit",
            EventKind::TestResult => "test",
            EventKind::Failure => "failure",
            EventKind::FileTouched => "touched",
            EventKind::Finding => "finding",
            EventKind::Decision => "decision",
            EventKind::Question => "question",
            EventKind::Handoff => "handoff",
            EventKind::Sync => "sync",
            EventKind::Note => "note",
            EventKind::Verdict => "verdict",
        }
    }

    pub(crate) fn epistemic_label(epistemic: Epistemic) -> &'static str {
        match epistemic {
            Epistemic::Observed => "saw",
            Epistemic::Stated => "said",
        }
    }
}

/// Why a unit is the way it is: what `nodal explain` answers with.
pub mod explain {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::model::{BaseId, CommitId, Platform, Slug, Timestamp, WorkspaceFp};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Field, NONE, Table};

    const FINGERPRINT_WIDTH: usize = 12;

    /// Where a unit's home came from.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", tag = "origin")]
    pub enum Origin {
        /// The checkout was already there and Nodal adopted it where it stood.
        Adopted {
            /// Whether the directory carries work Nodal never made: always true here, and
            /// stated because it is the reason the home is never moved.
            root: bool,
        },
        /// The home is a copy-on-write clone of a base.
        Cloned {
            /// Which base.
            base: BaseId,
            /// Where that base is.
            path: PathBuf,
            /// The workspace key it is warm for, which is why this base and not another.
            fingerprint: WorkspaceFp,
            /// The platform it was built on; a base is not warm on another.
            platform: Platform,
            /// The commit its tree was put at.
            commit: CommitId,
            /// When the build finished.
            built_at: Timestamp,
        },
        /// The environment names a base this registry no longer has, or names none at all.
        Unrecorded {
            /// What is known, in words.
            why: String,
        },
    }

    /// One path a clone left out, and why.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Exclusion {
        /// The path, relative to the tree.
        pub path: String,
        /// Why a home does not receive it.
        pub reason: String,
        /// Who decided: `nodal` for the built-in table, `project` for `base.exclude`.
        pub decided_by: String,
    }

    /// One cache a relocation removed after the clone was made.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Invalidation {
        /// When it happened.
        pub at: Timestamp,
        /// How many caches went.
        pub removed: String,
        /// The path the content had been made at.
        pub from: String,
        /// What was done, in the words the relocation recorded.
        pub body: String,
    }

    /// One port the unit holds, and where it came from.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct PortLine {
        /// What the recipe calls it.
        pub name: String,
        /// The port itself.
        pub port: u16,
        /// Where it came from, in words.
        pub source: String,
    }

    /// One generated name that holds a stand-in, and where the value came from.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct StandInLine {
        /// The name.
        pub name: String,
        /// Where the value came from, in words.
        pub source: String,
    }

    /// Why one unit is as it is.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Explained {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// Which unit.
        pub slug: Slug,
        /// Where its home is, when it has one.
        pub home: Option<PathBuf>,
        /// Where that home came from.
        pub origin: Origin,
        /// What the clone left out. Empty for a checkout adopted in place, because nothing
        /// was copied and so nothing was left out.
        pub excluded: Vec<Exclusion>,
        /// What was removed from the copy after it was made.
        pub invalidated: Vec<Invalidation>,
        /// The ports the unit holds.
        pub ports: Vec<PortLine>,
        /// The generated names that hold a stand-in rather than a produced value.
        #[serde(default)]
        pub stand_ins: Option<Vec<StandInLine>>,
    }

    impl Render for Explained {
        const KIND: &'static str = "explanation";

        fn doc(&self) -> Doc {
            let mut doc = Doc::from_iter([Block::fields(self.heading())]);
            doc.push(Block::blank());
            doc.push(Block::line("what the home did not receive").at(1));
            doc.push(section(exclusion_table(&self.excluded), self.nothing_excluded()));
            doc.push(Block::blank());
            doc.push(Block::line("what was removed from it after it was made").at(1));
            doc.push(section(invalidation_table(&self.invalidated, self.now), NOTHING_INVALIDATED));
            doc.push(Block::blank());
            doc.push(Block::line("where the ports came from").at(1));
            doc.push(section(port_table(&self.ports), NOTHING_GRANTED));
            doc.push(Block::blank());
            doc.push(Block::line("where the stand-in values came from").at(1));
            match &self.stand_ins {
                Some(lines) => doc.push(section(stand_in_table(lines), NO_STAND_IN)),
                None => doc.push(Block::line(MANIFEST_UNREAD).at(2)),
            }
            doc
        }
    }

    impl Explained {
        fn heading(&self) -> Vec<Field> {
            let mut fields = vec![
                Field::new("unit", self.slug.to_string()),
                Field::new(
                    "home",
                    self.home
                        .as_ref()
                        .map_or_else(|| String::from(NONE), |home| home.display().to_string()),
                ),
            ];
            fields.extend(origin_fields(&self.origin, self.now));
            fields
        }

        fn nothing_excluded(&self) -> &'static str {
            match self.origin {
                Origin::Adopted { .. } => {
                    "nothing was copied, so nothing was left out: the checkout was already here"
                }
                Origin::Cloned { .. } | Origin::Unrecorded { .. } => {
                    "the clone left nothing out; the whole tree was copied"
                }
            }
        }
    }

    const NOTHING_INVALIDATED: &str = "no cache was removed: nothing in the home recorded a \
                                       path other than its own";

    const NOTHING_GRANTED: &str = "no port is granted to this unit";

    const NO_STAND_IN: &str = "no name holds a stand-in: every generated name has a real value";

    const MANIFEST_UNREAD: &str = "not read: the home's manifest is not on this machine, so which names hold a \
         stand-in is unknown here";

    const STAND_IN_COLUMNS: [&str; 2] = ["name", "where the value came from"];

    fn stand_in_table(lines: &[StandInLine]) -> Table {
        let mut table = Table::new(&STAND_IN_COLUMNS);
        for line in lines {
            table.push(vec![line.name.clone(), line.source.clone()]);
        }
        table
    }

    fn section(table: Table, empty: &str) -> Block {
        if table.is_empty() { Block::line(empty).at(2) } else { Block::table(table).at(2) }
    }

    fn origin_fields(origin: &Origin, now: Timestamp) -> Vec<Field> {
        match origin {
            Origin::Adopted { .. } => vec![
                Field::new("origin", String::from("adopted where it stands")),
                Field::new(
                    "why",
                    String::from(
                        "the checkout was already on this machine, so Nodal registered it \
                         rather than copying it; a reclaim unregisters it and never moves it",
                    ),
                ),
            ],
            Origin::Cloned { base, path, fingerprint, platform, commit, built_at } => vec![
                Field::new("origin", format!("a clone of base {base}")),
                Field::new(
                    "why",
                    format!(
                        "it is the base warm for this workspace ({key}) on {platform}, built \
                         at commit {commit}",
                        key = short(fingerprint.0.as_str()),
                        commit = short(&commit.to_string())
                    ),
                ),
                Field::new(
                    "base",
                    format!("{} · built {}", path.display(), human::since(now, *built_at)),
                ),
            ],
            Origin::Unrecorded { why } => vec![Field::new("origin", why.clone())],
        }
    }

    const EXCLUSION_COLUMNS: [&str; 3] = ["path", "decided by", "why"];

    fn exclusion_table(exclusions: &[Exclusion]) -> Table {
        let mut table = Table::new(&EXCLUSION_COLUMNS);
        for exclusion in exclusions {
            table.push(vec![
                exclusion.path.clone(),
                exclusion.decided_by.clone(),
                exclusion.reason.clone(),
            ]);
        }
        table
    }

    const INVALIDATION_COLUMNS: [&str; 3] = ["when", "removed", "made at"];

    fn invalidation_table(invalidations: &[Invalidation], now: Timestamp) -> Table {
        let mut table = Table::new(&INVALIDATION_COLUMNS);
        for invalidation in invalidations {
            table.push(vec![
                human::since(now, invalidation.at),
                invalidation.removed.clone(),
                invalidation.from.clone(),
            ]);
        }
        table
    }

    const PORT_COLUMNS: [&str; 3] = ["name", "port", "from"];

    fn port_table(ports: &[PortLine]) -> Table {
        let mut table = Table::new(&PORT_COLUMNS);
        for line in ports {
            table.push(vec![line.name.clone(), line.port.to_string(), line.source.clone()]);
        }
        table
    }

    fn short(text: &str) -> String {
        text.chars().take(FINGERPRINT_WIDTH).collect()
    }
}

/// What `nodal init` did, and what it left for a person.
pub mod init {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::output::Render;
    use crate::output::human::{Block, Doc, Field};
    use crate::recipe::InitPlan;
    use crate::recipe::change::{Change, Edit};
    use crate::recipe::gap::Gap;

    /// The recipe that was written or proposed, and the questions it carries.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct InitReport {
        /// The file that was written, or would be.
        pub path: PathBuf,
        /// Whether a recipe was already there.
        pub existed: bool,
        /// The exact contents, so a caller can write the file itself.
        pub contents: String,
        /// The keys inference could not answer.
        pub gaps: Vec<Gap>,
        /// Every line writing this recipe changes in the file that is there now.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub changes: Vec<Change>,
    }

    impl InitReport {
        /// The report for a plan.
        #[must_use]
        pub fn from_plan(plan: &InitPlan) -> Self {
            Self {
                path: plan.path.clone(),
                existed: plan.existed(),
                contents: plan.contents.clone(),
                gaps: plan.gaps.clone(),
                changes: if plan.existed() { plan.changes() } else { Vec::new() },
            }
        }
    }

    impl Render for InitReport {
        const KIND: &'static str = "init report";

        fn doc(&self) -> Doc {
            let wrote = if self.existed { "rewrote" } else { "wrote" };
            let mut fields = vec![Field::new(wrote, self.path.display().to_string())];
            if self.gaps.is_empty() {
                fields.push(Field::new("ready", "every key was inferred"));
            } else {
                fields.push(Field::new("needs you", questions(&self.gaps)));
            }
            Doc::from_iter([Block::fields(fields)])
        }
    }

    impl InitReport {
        /// The changed lines, as the warning a person reads before the file is written.
        #[must_use]
        pub fn warning(&self) -> Vec<String> {
            if self.changes.is_empty() {
                return Vec::new();
            }
            let mut lines = vec![headline(&self.changes)];
            lines.extend(self.changes.iter().map(line_of));
            lines
        }
    }

    fn headline(changes: &[Change]) -> String {
        let removed = changes.iter().filter(|change| change.edit == Edit::Removed).count();
        let added = changes.len() - removed;
        format!("lines this rewrite changes: {removed} removed, {added} added")
    }

    fn line_of(change: &Change) -> String {
        format!("  {}{} {}", change.edit.mark(), change.at, change.text)
    }

    fn questions(gaps: &[Gap]) -> String {
        gaps.iter()
            .map(|gap| format!("{}: {}", gap.key.toml_key(), gap.key.question()))
            .collect::<Vec<String>>()
            .join("\n")
    }
}

/// What `nodal doctor --machine` answers with: every clone under the roots, grouped.
pub mod machine {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use crate::model::Timestamp;
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Field, Table};
    use crate::output::view::doctor::CLOSING;

    const COLUMNS: [&str; 8] =
        ["group", "clones", "unpushed", "dirty", "size", "ignored", "last commit", "unique"];

    const IGNORED: usize = 3;

    /// A directory an ignore rule covers, with its logical size.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct IgnoredDir {
        /// The path relative to the clone, or the shared name in a group.
        pub path: String,
        /// Apparent bytes under it, for one clone. A group's row carries the bytes that
        /// remain once a file shared between its clones is counted once.
        pub bytes: u64,
        /// Of `bytes`, how many belong to files another path in this survey holds too.
        #[serde(default)]
        pub repeated: u64,
    }

    impl IgnoredDir {
        /// One ignored directory, none of whose bytes are known to be anywhere else.
        #[must_use]
        pub fn new(path: impl Into<String>, bytes: u64) -> Self {
            Self { path: path.into(), bytes, repeated: 0 }
        }

        /// One ignored directory, with the bytes of it that were counted somewhere else.
        #[must_use]
        pub fn shared(path: impl Into<String>, bytes: u64, repeated: u64) -> Self {
            Self { path: path.into(), bytes, repeated }
        }
    }

    /// One clone the walk found.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct CloneRow {
        /// The working tree, resolved.
        pub path: PathBuf,
        /// The checked-out branch, or `detached`.
        pub branch: String,
        /// The URL of `origin`, `None` when this clone names no such remote.
        #[serde(default)]
        pub origin: Option<String>,
        /// Commits of HEAD that no remote-tracking ref this run checked already holds.
        #[serde(default)]
        pub unpushed: Option<usize>,
        /// The clones whose reading of the remote checked this one's refs, in path order.
        #[serde(default)]
        pub witnesses: Vec<PathBuf>,
        /// Commits of HEAD no other copy on this machine holds, `None` when the proof could
        /// not be made.
        #[serde(default)]
        pub only_copy: Option<usize>,
        /// Why this clone was not checked, `None` when it was.
        #[serde(default)]
        pub unchecked: Option<String>,
        /// Paths a commit would capture.
        pub dirty: usize,
        /// Logical size of the working tree and its `.git`.
        pub bytes: u64,
        /// Of `bytes`, how many belong to files another path in this survey was already
        /// counted for. A group takes these off so a hardlinked file is counted once.
        #[serde(default)]
        pub repeated: u64,
        /// Whether the size is a floor because an entry could not be read.
        #[serde(default)]
        pub partial: bool,
        /// The three largest ignored directories.
        #[serde(default)]
        pub ignored: Vec<IgnoredDir>,
        /// When HEAD was committed, `None` when the clone has no commit.
        #[serde(default)]
        pub committed: Option<Timestamp>,
    }

    /// Clones that share one `origin` URL, or one clone that has no remote.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Group {
        /// The normalised origin URL, or the path of a clone with no remote.
        pub name: String,
        /// How many clones the group holds.
        pub clones: usize,
        /// Commits on no remote, across the clones this run could check.
        pub unpushed: usize,
        /// How many clones had no fresher clone of their remote here to check their refs.
        #[serde(default)]
        pub unwitnessed: usize,
        /// How many clones have uncommitted paths.
        pub dirty: usize,
        /// Logical size of every clone.
        pub bytes: u64,
        /// The three largest ignored directories, summed by name.
        #[serde(default)]
        pub ignored: Vec<IgnoredDir>,
        /// The most recent HEAD commit in the group.
        #[serde(default)]
        pub committed: Option<Timestamp>,
        /// Every clone was checked, and none of them holds work that is only here.
        pub nothing_unique: bool,
        /// How many clones hold commits no other copy on this machine has.
        #[serde(default)]
        pub unique_clones: usize,
        /// How many commits those clones are the only copy of.
        #[serde(default)]
        pub unique_commits: usize,
        /// How many clones this run could not examine.
        #[serde(default)]
        pub unchecked: usize,
        /// Each clone, largest first.
        pub repositories: Vec<CloneRow>,
    }

    /// How many entries the walk looked at, and how long the survey took.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
    pub struct Walked {
        /// Directory entries inspected, including the size walks.
        pub entries: u64,
        /// Wall time of the survey, in whole milliseconds.
        pub millis: u64,
    }

    /// A path the walk did not enter.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Skip {
        /// The directory.
        pub path: PathBuf,
        /// Why it was skipped.
        pub why: String,
    }

    impl Skip {
        /// One skipped path.
        #[must_use]
        pub fn new(path: impl AsRef<Path>, why: impl Into<String>) -> Self {
            Self { path: path.as_ref().to_path_buf(), why: why.into() }
        }
    }

    /// Every clone under the roots, grouped by remote.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct MachineReport {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The roots that were walked.
        pub roots: Vec<PathBuf>,
        /// Directory levels walked from each root.
        pub depth: usize,
        /// What the walk cost.
        pub walked: Walked,
        /// Paths the walk did not enter.
        #[serde(default)]
        pub skipped: Vec<Skip>,
        /// Groups, largest first.
        pub groups: Vec<Group>,
    }

    impl Render for MachineReport {
        const KIND: &'static str = "doctor.machine";

        fn doc(&self) -> Doc {
            let mut doc = Doc::new();
            doc.push(self.header());
            doc.push(self.body());
            for group in &self.groups {
                for block in details(group) {
                    doc.push(block);
                }
            }
            let closing: Vec<Block> =
                [self.not_checked(), self.not_witnessed()].into_iter().flatten().collect();
            if !closing.is_empty() {
                doc.push(Block::blank());
                for line in closing {
                    doc.push(line);
                }
            }
            for skip in &self.skipped {
                doc.push(Block::line(format!("{}: {}", skip.path.display(), skip.why)));
            }
            doc.push(Block::blank());
            doc.push(Block::line(CLOSING).at(0));
            doc
        }
    }

    impl MachineReport {
        fn header(&self) -> Block {
            let roots = self
                .roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(human::JOIN);
            Block::fields(vec![
                Field::new("roots", roots),
                Field::new("depth", self.depth.to_string()),
                Field::new(
                    "walked",
                    format!("{} files · {} ms", self.walked.entries, self.walked.millis),
                ),
            ])
            .at(0)
        }

        fn not_checked(&self) -> Option<Block> {
            let clones: usize = self.groups.iter().map(|group| group.unchecked).sum();
            (clones > 0).then(|| {
                Block::line(format!(
                    "{} not checked; a clone this run could not read is not known to be safe",
                    plural(clones, "clone")
                ))
            })
        }

        fn not_witnessed(&self) -> Option<Block> {
            let clones: usize = self.groups.iter().map(|group| group.unwitnessed).sum();
            (clones > 0).then(|| {
                Block::line(format!(
                    "{} had no fresher clone of their remote here; another copy in this \
                     checkout or the clones beside it holds their commits, and whether a \
                     remote does was not checked",
                    plural(clones, "clone")
                ))
            })
        }

        fn body(&self) -> Block {
            if self.groups.is_empty() {
                return Block::line("no repository under these roots");
            }
            let mut table = Table::new(&COLUMNS);
            for group in &self.groups {
                table.push(row(self.now, group));
            }
            Block::table(table)
        }
    }

    fn row(now: Timestamp, group: &Group) -> Vec<String> {
        vec![
            group.name.clone(),
            group.clones.to_string(),
            group.unpushed.to_string(),
            group.dirty.to_string(),
            human::bytes(group.bytes),
            ignored(&group.ignored),
            group
                .committed
                .map_or_else(|| String::from(human::NONE), |then| human::span(now, then)),
            unique(group),
        ]
    }

    fn ignored(dirs: &[IgnoredDir]) -> String {
        let cells: Vec<String> = dirs
            .iter()
            .take(IGNORED)
            .map(|dir| format!("{} {}", dir.path, human::bytes(dir.bytes)))
            .collect();
        human::join(&cells)
    }

    fn unique(group: &Group) -> String {
        let mut said = Vec::new();
        if group.unique_clones > 0 {
            let holds = if group.unique_clones == 1 { "holds" } else { "hold" };
            said.push(format!("{} {holds} unique work", plural(group.unique_clones, "clone")));
        } else if group.nothing_unique {
            said.push(String::from("nothing unique"));
        }
        if group.unchecked > 0 {
            said.push(format!("{} not checked", plural(group.unchecked, "clone")));
        }
        let off = group.repositories.iter().filter(|row| off_remote(row) > 0).count();
        if off > group.unique_clones {
            said.push(format!("{} on no remote", off - group.unique_clones));
        }
        if said.is_empty() { String::from(human::NONE) } else { human::join(&said) }
    }

    const LISTED: usize = 10;

    const RESCUE: &str =
        "to send one of these to its remote, run `git push origin HEAD` in the clone";

    const ADOPT: &str = "to let nodal answer for the ignored bytes of one of these, run `nodal adopt <path> \
         --in-place`, then `nodal reclaim <unit> --check`";

    fn details(group: &Group) -> Vec<Block> {
        let only: Vec<&CloneRow> =
            group.repositories.iter().filter(|row| row.only_copy.is_some_and(|n| n > 0)).collect();
        let off: Vec<&CloneRow> = group
            .repositories
            .iter()
            .filter(|row| off_remote(row) > 0 && row.only_copy.is_none_or(|only| only == 0))
            .collect();
        let unread: Vec<&CloneRow> =
            group.repositories.iter().filter(|row| row.unchecked.is_some()).collect();
        if only.is_empty() && off.is_empty() && unread.is_empty() {
            return Vec::new();
        }
        let mut blocks = vec![Block::blank(), Block::line(group.name.clone())];
        blocks.extend(listing(
            "unique work, the only copy in this checkout and the clones beside it",
            &only,
            |row| row.only_copy.unwrap_or(0),
        ));
        blocks.extend(listing("on no remote, held by another clone here", &off, off_remote));
        blocks.extend(unreadable(&unread));
        if !only.is_empty() {
            blocks.push(Block::line(RESCUE).at(2));
        }
        if group.ignored.iter().any(|dir| dir.bytes > 0) {
            blocks.push(Block::line(ADOPT).at(2));
        }
        blocks
    }

    fn listing(title: &str, rows: &[&CloneRow], count: impl Fn(&CloneRow) -> usize) -> Vec<Block> {
        if rows.is_empty() {
            return Vec::new();
        }
        let mut blocks = vec![Block::line(title).at(2)];
        for row in rows.iter().take(LISTED) {
            blocks.push(
                Block::line(format!("{}  {}", row.path.display(), plural(count(row), "commit")))
                    .at(3),
            );
        }
        if rows.len() > LISTED {
            blocks.push(Block::line(format!("and {} more", rows.len() - LISTED)).at(3));
        }
        blocks
    }

    fn unreadable(rows: &[&CloneRow]) -> Vec<Block> {
        if rows.is_empty() {
            return Vec::new();
        }
        let mut blocks = vec![Block::line("not checked").at(2)];
        for row in rows.iter().take(LISTED) {
            let why = row.unchecked.as_deref().unwrap_or("no reason given");
            blocks.push(Block::line(format!("{}  {why}", row.path.display())).at(3));
        }
        blocks
    }

    fn off_remote(row: &CloneRow) -> usize {
        row.unpushed.unwrap_or(0)
    }

    fn plural(count: usize, noun: &str) -> String {
        if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
    }

    #[cfg(test)]
    #[allow(clippy::expect_used, reason = "tests fail by panicking")]
    mod tests {
        use super::{CloneRow, Group, IgnoredDir, MachineReport, Skip, Walked};
        use crate::model::Timestamp;
        use crate::output::Render;
        use crate::output::view::doctor::CLOSING;

        fn at(text: &str) -> Timestamp {
            Timestamp::parse(text).expect("a fixed instant")
        }

        fn report() -> MachineReport {
            MachineReport {
                now: at("2026-09-07T12:00:00Z"),
                roots: vec!["/home/j".into()],
                depth: 6,
                walked: Walked { entries: 12_000, millis: 800 },
                skipped: vec![Skip::new("/home/j/.nodal", "nodal's state directory")],
                groups: vec![Group {
                    name: String::from("github.com/josh2c/nodal"),
                    clones: 3,
                    unpushed: 1,
                    dirty: 1,
                    bytes: 50_000_000,
                    ignored: vec![IgnoredDir::new("target", 40_000_000)],
                    committed: Some(at("2026-09-06T12:00:00Z")),
                    nothing_unique: false,
                    unwitnessed: 0,
                    unique_clones: 1,
                    unique_commits: 1,
                    unchecked: 0,
                    repositories: vec![CloneRow {
                        path: "/tmp/a".into(),
                        branch: String::from("main"),
                        origin: Some(String::from("git@github.com:josh2c/nodal.git")),
                        unpushed: Some(1),
                        witnesses: vec!["/tmp/b".into()],
                        only_copy: Some(1),
                        unchecked: None,
                        dirty: 0,
                        bytes: 20_000_000,
                        repeated: 0,
                        partial: false,
                        ignored: vec![IgnoredDir::new("target", 15_000_000)],
                        committed: Some(at("2026-09-06T12:00:00Z")),
                    }],
                }],
            }
        }

        #[test]
        fn the_table_names_the_group_and_the_safe_to_delete_signal() {
            let text = report().doc().to_string();
            assert!(text.contains("github.com/josh2c/nodal"), "{text}");
            assert!(text.contains("50.0 MB"), "{text}");
            assert!(text.contains("target"), "{text}");
            assert!(!text.contains("nothing unique"), "{text}");
        }

        #[test]
        fn a_clean_pushed_group_says_nothing_unique() {
            let text = clean().doc().to_string();
            assert!(text.contains("nothing unique"), "{text}");
        }

        fn clean() -> MachineReport {
            let mut clean = report();
            clean.groups[0].nothing_unique = true;
            clean.groups[0].unpushed = 0;
            clean.groups[0].dirty = 0;
            clean.groups[0].unique_clones = 0;
            clean.groups[0].unique_commits = 0;
            clean.groups[0].repositories[0].unpushed = Some(0);
            clean.groups[0].repositories[0].only_copy = Some(0);
            clean
        }

        #[test]
        fn a_group_holding_ignored_bytes_names_the_command_that_would_reach_them() {
            let text = report().doc().to_string();
            assert!(text.contains("nodal adopt <path> --in-place"), "{text}");
            assert!(text.contains("nodal reclaim <unit> --check"), "{text}");
        }

        #[test]
        fn a_group_holding_no_ignored_bytes_is_not_told_to_adopt() {
            let mut report = report();
            report.groups[0].ignored = Vec::new();
            report.groups[0].repositories[0].ignored = Vec::new();
            let text = report.doc().to_string();
            assert!(!text.contains("nodal adopt"), "{text}");
        }

        #[test]
        fn a_clone_that_could_not_be_read_is_not_called_clean() {
            let mut report = clean();
            report.groups[0].unchecked = 1;
            report.groups[0].nothing_unique = false;
            report.groups[0].repositories[0].unchecked = Some(String::from("permission denied"));
            let text = report.doc().to_string();
            assert!(!text.contains("nothing unique"), "{text}");
            assert!(text.contains("1 clone not checked"), "{text}");
            assert!(text.contains("permission denied"), "{text}");
        }

        #[test]
        fn a_clone_holding_the_only_copy_is_named_with_its_count() {
            let text = report().doc().to_string();
            assert!(text.contains("1 clone holds unique work"), "{text}");
            assert!(text.contains("/tmp/a  1 commit"), "{text}");
            assert!(text.contains("git push origin HEAD"), "{text}");
        }

        #[test]
        fn the_report_ends_by_saying_nothing_was_removed() {
            let text = report().doc().to_string();
            assert!(text.trim_end().ends_with(CLOSING), "{text}");
        }

        #[test]
        fn no_word_of_the_report_says_anything_was_taken_away() {
            let text = report().doc().to_string().to_lowercase();
            for word in ["deleted", "removed the", "cleaned", "freed", "pruned", "dropped"] {
                assert!(!text.contains(word), "{word:?} is in a report that only reads: {text}");
            }
        }

        #[test]
        fn a_skip_is_printed_with_its_reason() {
            let text = report().doc().to_string();
            assert!(text.contains("/home/j/.nodal: nodal's state directory"), "{text}");
        }
    }
}

/// What `nodal merge` answers with, before it runs and after.
pub mod merge {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::lifecycle::hooks::Ran;
    use crate::model::{Timestamp, Unit};
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Field, Table};
    use crate::output::view::Reclaimed;

    /// One stage of the pipeline as the report prints it: which stage, and one line about
    /// what it will do or did.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct StageLine {
        /// Which stage: `commit`, `squash`, `rebase`, `forward` or `remove`.
        pub name: String,
        /// What it will do, or what it did, in the words the report prints.
        pub detail: String,
    }

    impl StageLine {
        /// A line about the stage of a name.
        pub fn new(name: &str, detail: impl Into<String>) -> Self {
            Self { name: name.to_owned(), detail: detail.into() }
        }
    }

    /// A rebase that stopped, and the two ways out of it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Conflict {
        /// The paths Git could not merge.
        pub paths: Vec<String>,
        /// The home the rebase is stopped in, which is where they are resolved.
        pub home: PathBuf,
        /// The command that carries on once they are resolved.
        pub resume: String,
        /// The command that puts the branch back where the merge found it.
        pub abort: String,
    }

    /// What one merge will do, or did.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Merged {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The unit's handle.
        pub slug: String,
        /// The branch the unit owns.
        pub branch: String,
        /// The branch the work merges into, when one was resolved.
        pub target: Option<String>,
        /// The ref that holds the branch as it was before the squash, while there is one.
        pub premerge: Option<String>,
        /// The stages, in the order they run.
        pub stages: Vec<StageLine>,
        /// The rebase that stopped, when one did. Nothing after it ran.
        pub conflict: Option<Conflict>,
        /// The hooks that ran, in the order they ran.
        pub hooks: Vec<Ran>,
        /// What the reclaim did, when the merge asked for one and it went through.
        pub reclaimed: Option<Box<Reclaimed>>,
        /// Why the reclaim refused, when it did. The merge itself is done either way.
        pub refused: Option<String>,
        /// Whether this is the plan rather than the answer.
        pub planned: bool,
    }

    impl Render for Merged {
        const KIND: &'static str = "merge";

        fn doc(&self) -> Doc {
            let mut doc =
                Doc::from_iter([Block::fields(self.heading()), Block::table(self.table())]);
            if let Some(conflict) = &self.conflict {
                doc.push(Block::blank());
                doc.push(Block::line(format!(
                    "the rebase stopped in {}: {}",
                    conflict.home.display(),
                    names(&conflict.paths)
                )));
                doc.push(Block::line(format!("resolve them and run `{}`", conflict.resume)));
                doc.push(Block::line(format!(
                    "or run `{}` to put the branch back",
                    conflict.abort
                )));
            }
            if let Some(why) = &self.refused {
                doc.push(Block::blank());
                doc.push(Block::line(format!("the unit was not removed: {why}")));
            }
            doc
        }
    }

    impl Merged {
        /// The plan, before a person has agreed to it.
        #[must_use]
        pub fn planned(
            subject: (&Unit, &str),
            stages: Vec<StageLine>,
            premerge: Option<String>,
        ) -> Self {
            let (unit, target) = subject;
            Self {
                now: Timestamp::now(),
                slug: unit.slug.to_string(),
                branch: unit.branch.to_string(),
                target: Some(target.to_owned()),
                premerge,
                stages,
                conflict: None,
                hooks: Vec::new(),
                reclaimed: None,
                refused: None,
                planned: true,
            }
        }

        /// What an abort did.
        #[must_use]
        pub fn aborted(unit: &Unit, stages: Vec<StageLine>) -> Self {
            Self {
                now: Timestamp::now(),
                slug: unit.slug.to_string(),
                branch: unit.branch.to_string(),
                target: None,
                premerge: None,
                stages,
                conflict: None,
                hooks: Vec::new(),
                reclaimed: None,
                refused: None,
                planned: false,
            }
        }

        /// Whether everything the merge was asked to do happened.
        #[must_use]
        pub fn is_complete(&self) -> bool {
            self.conflict.is_none() && self.refused.is_none()
        }

        fn heading(&self) -> Vec<Field> {
            let mut fields = vec![
                Field::new(if self.planned { "plan" } else { "merge" }, self.slug.clone()),
                Field::new("branch", self.headline()),
            ];
            if let Some(reference) = &self.premerge {
                fields.push(Field::new("kept", format!("{reference} holds the branch as it was")));
            }
            if !self.hooks.is_empty() {
                let phases: Vec<String> =
                    self.hooks.iter().map(|ran| ran.phase.to_string()).collect();
                fields.push(Field::new("hooks", names(&phases)));
            }
            fields
        }

        fn headline(&self) -> String {
            match &self.target {
                Some(target) => format!("{} into {target}", self.branch),
                None => self.branch.clone(),
            }
        }

        fn table(&self) -> Table {
            let mut table = Table::new(&["stage", "what"]);
            for stage in &self.stages {
                table.push(vec![stage.name.clone(), stage.detail.clone()]);
            }
            table
        }
    }

    fn names(items: &[String]) -> String {
        items.join(", ")
    }
}

/// What is running on this host, and whose it is: what `nodal ps` answers with.
pub mod ps {
    use serde::{Deserialize, Serialize};

    use crate::model::{HostName, Timestamp};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Table};
    use crate::output::notice::{self, Notice};
    use crate::runtime::attribute::{Attributed, Note};

    const COLUMNS: [&str; 7] = ["unit", "kind", "what", "pid", "port", "confidence", "by"];

    /// Everything attributed to a unit on this host, with the confidence of each row.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Ps {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The host it was taken on. Attribution reads this machine and no other.
        pub host: HostName,
        /// The rows, ordered by unit, then kind, then name.
        pub rows: Vec<Attributed>,
        /// What a signal could not do. A note is not a failure: it is the difference
        /// between "nothing is running" and "I could not see".
        pub notes: Vec<Note>,
    }

    impl Render for Ps {
        const KIND: &'static str = "ps";

        fn doc(&self) -> Doc {
            let mut doc = Doc::new();
            if self.rows.is_empty() {
                doc.push(Block::line(format!("{}: nothing attributed to a unit", self.host)));
            } else {
                doc.push(Block::table(table(&self.rows)));
            }
            for line in note_lines(&self.notes) {
                doc.push(Block::line(line));
            }
            doc
        }
    }

    pub(crate) fn note_lines(notes: &[Note]) -> Vec<String> {
        let notices: Vec<Notice> =
            notes.iter().map(|note| Notice::about(note.signal.label(), &note.why)).collect();
        notice::collapse(&notices, "signals")
    }

    fn table(rows: &[Attributed]) -> Table {
        let mut table = Table::new(&COLUMNS);
        for row in rows {
            table.push(vec![
                row.slug.to_string(),
                row.kind.label().to_owned(),
                human::or_none(row.what.clone()),
                number(row.pid),
                number(row.port),
                row.confidence.label().to_owned(),
                row.signal.label().to_owned(),
            ]);
        }
        table
    }

    fn number<T: ToString>(value: Option<T>) -> String {
        value.map_or_else(|| String::from(human::NONE), |value| value.to_string())
    }
}

/// What `nodal reclaim` and `nodal gc` answer with.
pub mod reclaim {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::lifecycle::hooks::Ran;
    use crate::lifecycle::uniqueness::{Finding, Witness};
    use crate::model::reading::Reading;
    use crate::model::{Outside, Slug, Timestamp, Trashed};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, Field, JOIN, NONE, Table};
    use crate::runtime::attribute::{Note, Source};
    use crate::runtime::stop::Stopped;
    use crate::services::ports::Released;
    use crate::workspace::prune;

    /// What a reclaim did on the remote: the refs of Nodal's own it deleted there.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Pruned {
        /// The remote that was asked, by name, or nothing when none was reached.
        pub remote: Option<String>,
        /// The refs that were deleted there, in full.
        pub refs: Vec<String>,
        /// What could not be done out there. A note is never a failure.
        pub notes: Vec<String>,
    }

    impl Pruned {
        /// A remote that was asked, and what came of it.
        #[must_use]
        pub fn on(remote: &str, refs: Vec<String>, notes: Vec<String>) -> Self {
            Self { remote: Some(remote.to_owned()), refs, notes }
        }

        /// No remote reached, and the sentence saying why.
        #[must_use]
        pub fn nothing(why: impl Into<String>) -> Self {
            Self { remote: None, refs: Vec::new(), notes: vec![why.into()] }
        }

        fn cell(&self) -> String {
            let mut lines = Vec::new();
            match (&self.remote, self.refs.len()) {
                (None, _) => {}
                (Some(remote), 0) => lines.push(format!("{remote} held no ref of nodal's")),
                (Some(remote), _) => {
                    lines.push(format!("deleted {} on {remote}", self.refs.join(JOIN)));
                }
            }
            lines.push(String::from("the branch was left"));
            lines.extend(self.notes.clone());
            lines.join("\n")
        }
    }

    /// One thing that is still attached to a unit after it was reclaimed.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Leftover {
        /// What kind of thing it is: `port`, `lease`, `session`, `tether`, `process`,
        /// `container`, `listener`, `directory` or `row`.
        pub kind: String,
        /// Which one, in the words the report prints.
        pub detail: String,
    }

    impl Leftover {
        /// A leftover of a kind, naming the one thing it is about.
        pub fn new(kind: &str, detail: impl Into<String>) -> Self {
            Self { kind: kind.to_owned(), detail: detail.into() }
        }
    }

    fn named_paths(removals: &[prune::Removal]) -> Vec<String> {
        removals.iter().map(|removal| removal.path.display().to_string()).collect()
    }

    const MEMORIES: &str = "this reclaim wrote into no other unit's home. The next nodal command that reads \
         them writes their WORKUNIT.md again";

    /// What one reclaim did.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Reclaimed {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The unit's handle.
        pub slug: String,
        /// What the uniqueness check found. Empty is the ordinary case; anything here was
        /// overridden by `--force` and is printed so the record says what was accepted.
        pub findings: Vec<Finding>,
        /// The ref a forced reclaim committed the work to, before anything was removed.
        pub snapshot: Option<String>,
        /// The ref the run committed the whole home to before its first step, when the
        /// home had a commit to build on. Every reclaim takes it, forced or not, and it is
        /// where the home as it was can be read back from the trashed repository.
        #[serde(default)]
        pub record: Option<String>,
        /// What was stopped.
        pub stopped: Stopped,
        /// The containers that were removed, by name.
        pub containers: Vec<String>,
        /// The ports and leases that were given back.
        pub released: Released,
        /// Where the home went, when it was a home Nodal made.
        pub trashed: Option<Trashed>,
        /// What the trashed copy lost on the way in: the build output and the installed
        /// dependencies, and the local state the trash kept instead.
        #[serde(default)]
        pub trimmed: prune::Report,
        /// What was deleted on the remote, when a remote was reached at all.
        pub pruned: Option<Pruned>,
        /// What the verdict this reclaim acted on rested on ([`Reading`]).
        #[serde(default)]
        pub reading: Reading,
        /// The process table that reading judged, which is where its counts live
        /// ([`crate::lifecycle::kernel::Evidence::runtime`]). `None` for a reclaim that asked
        /// no occupancy question.
        #[serde(default)]
        pub runtime: Option<crate::lifecycle::assess::Runtime>,
        /// The directory that was left exactly as it is, when the unit was adopted in
        /// place. A root is unregistered, never trashed.
        pub root: Option<PathBuf>,
        /// What `nodal reclaim --prune` would take out of that directory, for the run that
        /// did not ask for it. Empty for a home Nodal made, and for the run that pruned:
        /// [`Reclaimed::trimmed`] then says what went.
        #[serde(default)]
        pub prunable: Vec<prune::Removal>,
        /// The hooks that ran, in the order they ran.
        pub hooks: Vec<Ran>,
        /// The signals that could not be read, and why. A note is not a failure; it is the
        /// difference between "nothing is left" and "I could not look".
        pub notes: Vec<Note>,
        /// What the verification still found. Empty means nothing it could read is left.
        pub leftovers: Vec<Leftover>,
        /// The path of a done adopted worktree, when reclaim may print
        /// `git worktree remove` for it. Never set for a home Nodal made, or when the
        /// uniqueness check found anything unique.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub worktree_remove: Option<PathBuf>,
    }

    impl Render for Reclaimed {
        const KIND: &'static str = "reclaimed unit";

        fn doc(&self) -> Doc {
            let mut fields =
                vec![Field::new("unit", self.slug.clone()), Field::new("check", self.check_cell())];
            if let Some(reference) = &self.record {
                fields.push(Field::new(
                    "record",
                    format!("the home before this reclaim is on {reference}"),
                ));
            }
            fields.extend([
                Field::new("stop", self.stop_cell()),
                Field::new(self.home_label(), self.home_cell()),
            ]);
            if !self.trimmed.kept.is_empty() {
                fields.push(Field::new(self.kept_label(), self.kept_cell()));
            }
            if !self.hooks.is_empty() {
                fields.push(Field::new("hooks", self.hooks_cell()));
            }
            if let Some(pruned) = &self.pruned {
                fields.push(Field::new("remote", pruned.cell()));
            }
            fields.push(Field::new("verify", self.verify_cell()));
            fields.push(Field::new("memory", MEMORIES));
            fields.push(Field::new("rests on", self.evidence_cell()));
            if let Some(path) = &self.worktree_remove {
                fields
                    .push(Field::new("remove", crate::output::view::adopt::removal_command(path)));
            }
            let mut doc = Doc::from_iter([Block::fields(fields)]);
            for line in super::super::ps::note_lines(&self.notes) {
                doc.push(Block::line(line));
            }
            doc
        }
    }

    impl Reclaimed {
        fn check_cell(&self) -> String {
            if self.findings.is_empty() {
                let mut lines = vec![String::from("nothing that is only here")];
                lines.extend(self.rested_lines());
                return lines.join("\n");
            }
            let mut lines: Vec<String> = self
                .findings
                .iter()
                .map(|finding| format!("forced past {}", finding.describe()))
                .collect();
            if let Some(reference) = &self.snapshot {
                lines.push(format!("work committed to {reference}"));
            }
            lines.join("\n")
        }

        fn rested_lines(&self) -> Vec<String> {
            let entry = self.trashed.as_ref();
            entry
                .map(|entry| entry.rested.copies())
                .unwrap_or_default()
                .iter()
                .map(|copy| format!("{} of them are also in {}", copy.commits, copy.describe()))
                .collect()
        }

        fn stop_cell(&self) -> String {
            let parts = [
                plural(self.stopped.groups(), "tether", "tethers"),
                super::super::check::counted(
                    &self.notes,
                    Source::Environment,
                    self.stopped.processes(),
                    "process",
                    "processes",
                ),
                plural(self.containers.len(), "container removed", "containers removed"),
                plural(self.released.allocated.len() + self.released.fixed.len(), "port", "ports"),
            ];
            let mut cell = parts.join(JOIN);
            if !self.stopped.spared.is_empty() {
                cell.push('\n');
                cell.push_str("the process that asked was left running");
            }
            cell
        }

        fn home_label(&self) -> &'static str {
            if self.root.is_some() { "root" } else { "trash" }
        }

        fn kept_label(&self) -> &'static str {
            if self.root.is_some() {
                "local state left where it is"
            } else {
                "local state kept in the trash"
            }
        }

        fn home_cell(&self) -> String {
            if let Some(root) = &self.root {
                let mut lines = vec![format!(
                    "{} left in place; the unit is no longer registered",
                    root.display()
                )];
                lines.push(self.root_prune_line());
                lines.extend(self.trimmed.notes.clone());
                return lines.join("\n");
            }
            let Some(entry) = &self.trashed else { return String::from(NONE) };
            let mut lines = vec![format!(
                "home moved to {}; gc removes it {}",
                entry.path.display(),
                human::until(self.now, entry.expires_at)
            )];
            lines.push(self.dropped_line());
            lines.extend(self.trimmed.notes.clone());
            lines.join("\n")
        }

        fn root_prune_line(&self) -> String {
            if !self.trimmed.changed_nothing() {
                return format!(
                    "removed {} of build output and dependencies: {}",
                    human::bytes(self.trimmed.bytes),
                    human::join(&named_paths(&self.trimmed.removed))
                );
            }
            if self.prunable.is_empty() {
                return String::from("it holds no build output an ignore rule covers");
            }
            let bytes: u64 = self.prunable.iter().map(|removal| removal.bytes).sum();
            format!(
                "it holds {} of build output and dependencies that stay: {}. `nodal reclaim {} \
                 --prune` removes them",
                human::bytes(bytes),
                human::join(&named_paths(&self.prunable)),
                self.slug,
            )
        }

        fn dropped_line(&self) -> String {
            if self.trimmed.changed_nothing() {
                return String::from("the trash holds the whole home; it held no build output");
            }
            format!(
                "dropped {} of build output and dependencies: {}",
                human::bytes(self.trimmed.bytes),
                human::join(&named_paths(&self.trimmed.removed))
            )
        }

        fn kept_cell(&self) -> String {
            let kept = &self.trimmed.kept;
            if kept.len() > prune::NAMED {
                return format!(
                    "{} paths holding {}; nodal show names them",
                    kept.len(),
                    human::bytes(self.trimmed.kept_bytes)
                );
            }
            let names: Vec<String> =
                kept.iter().map(|entry| entry.path.display().to_string()).collect();
            human::join(&names)
        }

        fn hooks_cell(&self) -> String {
            human::join(
                &self.hooks.iter().map(|ran| ran.phase.to_string()).collect::<Vec<String>>(),
            )
        }

        fn verify_cell(&self) -> String {
            if self.leftovers.is_empty() && self.notes.is_empty() {
                return String::from("nothing left by id");
            }
            if self.leftovers.is_empty() {
                return String::from("nothing found by id; a signal could not be read");
            }
            self.leftovers
                .iter()
                .map(|left| format!("{}: {}", left.kind, left.detail))
                .collect::<Vec<String>>()
                .join("\n")
        }
    }

    /// A merged unit whose home `gc` gave back, once its retention had run out.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Retired {
        /// The unit's handle.
        pub slug: Slug,
        /// Where the home went, or nothing for a checkout that was adopted in place and is
        /// therefore left exactly where it is.
        pub trashed: Option<PathBuf>,
    }

    /// A live unit nothing has touched for a while.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Idle {
        /// The unit's handle.
        pub slug: Slug,
        /// Its home, which is still exactly where it was.
        pub home: PathBuf,
        /// The last instant anything is recorded as having happened in it.
        pub since: Timestamp,
    }

    /// One expired home `nodal gc` did not remove.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct HeldBack {
        /// The entry that stays.
        pub entry: Trashed,
        /// What the sweep read in the home: the commits no ref outside it reaches, how many
        /// there are, and what this machine could say about the remote while it read them.
        pub finding: Finding,
        /// The copies the reclaim rested on that no longer reach these commits.
        pub gone: Vec<Outside>,
    }

    impl HeldBack {
        /// What the sweep says about this home: one line per commit, then the reason the
        /// remote question is open, where it is open.
        #[must_use]
        pub fn lines(&self) -> Vec<String> {
            let clause = self.clause();
            let sample = self.finding.commits();
            let mut lines: Vec<String> = sample
                .iter()
                .map(|oid| {
                    format!("kept: {} {clause}", oid.as_str().chars().take(8).collect::<String>())
                })
                .collect();
            let more = self.finding.count().saturating_sub(sample.len());
            if more > 0 {
                lines.push(format!(
                    "kept: and {}",
                    plural(more, "more commit only in this home", "more commits only in this home")
                ));
            }
            lines.extend(self.witness().because().map(|why| format!("kept: {why}")));
            lines
        }

        fn witness(&self) -> &Witness {
            self.finding.witness().unwrap_or(&Witness::Unchecked)
        }

        fn clause(&self) -> String {
            let proved =
                if self.witness().unchecked() { "could not be checked" } else { "is only here" };
            if self.entry.rested.copies().is_empty() {
                return format!("{proved}; this home's reclaim recorded no copy outside it");
            }
            let gone: Vec<String> = self.gone.iter().map(Outside::describe).collect();
            if gone.is_empty() {
                return String::from(proved);
            }
            format!("{proved}; the copy in {} is gone", gone.join(", "))
        }
    }

    /// What one `nodal gc` removed, and what it would not.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Swept {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// The trash entries that were removed, oldest first.
        pub removed: Vec<Trashed>,
        /// The entries whose retention has not run out, and are therefore still there.
        pub kept: Vec<Trashed>,
        /// The expired entries this sweep did not remove, because removing one would have
        /// taken the last copy of a commit with it, or because the home could not be read.
        #[serde(default)]
        pub held: Vec<HeldBack>,
        /// What the removed directories occupied, when it was measured.
        pub freed_bytes: Option<u64>,
        /// Runtime that was stopped because it belonged to a home that is not there.
        pub stopped: Stopped,
        /// Containers removed for the same reason.
        pub containers: Vec<String>,
        /// Leases that had lapsed and were given back.
        pub leases: Vec<String>,
        /// The pre-operation snapshot refs that were removed, because their runs are over
        /// and their retention has run out.
        pub records: Vec<String>,
        /// The merged units whose homes were reclaimed because their retention had run out.
        pub retired: Vec<Retired>,
        /// The live units nothing has touched for longer than the threshold that was asked
        /// for. Reported only; nothing of theirs was stopped. Empty when no threshold was
        /// given, which is not the same as "none", and the report says which it is.
        pub idle: Vec<Idle>,
        /// Whether an idle threshold was asked for at all.
        pub idle_asked: bool,
        /// The signals that could not be read, and why.
        pub notes: Vec<Note>,
        /// What could not be removed, and why. Never a failure, for the reason
        /// [`Reclaimed::leftovers`] is not one.
        pub leftovers: Vec<Leftover>,
    }

    impl Reclaimed {
        fn evidence_cell(&self) -> String {
            super::super::check::rests_on(&self.reading, self.runtime.as_ref())
        }
    }

    impl Render for Swept {
        const KIND: &'static str = "garbage collection";

        fn doc(&self) -> Doc {
            let mut fields = vec![
                Field::new("freed", self.freed_cell()),
                Field::new("kept", self.kept_cell()),
                Field::new("merged", self.retired_cell()),
                Field::new("runtime", self.runtime_cell()),
                Field::new(
                    "records",
                    plural(
                        self.records.len(),
                        "snapshot record removed",
                        "snapshot records removed",
                    ),
                ),
            ];
            if self.idle_asked {
                fields.push(Field::new("idle", self.idle_cell()));
            }
            let mut blocks = vec![Block::fields(fields)];
            if !self.removed.is_empty() {
                blocks.push(Block::table(self.removed_table()));
            }
            blocks.extend(self.held.iter().flat_map(HeldBack::lines).map(Block::line));
            if !self.idle.is_empty() {
                blocks.push(Block::table(self.idle_table()));
            }
            if !self.leftovers.is_empty() {
                blocks.push(Block::table(self.leftovers_table()));
            }
            blocks.extend(super::super::ps::note_lines(&self.notes).into_iter().map(Block::line));
            Doc::from_iter(blocks)
        }
    }

    impl Swept {
        fn kept_cell(&self) -> String {
            let kept = plural(self.kept.len() + self.held.len(), "home in trash", "homes in trash");
            if self.held.is_empty() {
                return kept;
            }
            format!("{kept}{JOIN}{} past its retention and kept", self.held.len())
        }

        fn freed_cell(&self) -> String {
            let homes = plural(self.removed.len(), "home", "homes");
            match self.freed_bytes {
                Some(bytes) => format!("{} ({homes})", human::bytes(bytes)),
                None => homes,
            }
        }

        fn runtime_cell(&self) -> String {
            [
                plural(self.stopped.groups(), "tether", "tethers"),
                plural(self.stopped.processes(), "process", "processes"),
                plural(self.containers.len(), "container", "containers"),
                plural(self.leases.len(), "lapsed lease", "lapsed leases"),
            ]
            .join(JOIN)
        }

        fn retired_cell(&self) -> String {
            let count = plural(self.retired.len(), "unit reclaimed", "units reclaimed");
            if self.retired.is_empty() {
                return count;
            }
            let named =
                self.retired.iter().map(|unit| unit.slug.to_string()).collect::<Vec<String>>();
            format!("{count}: {}", human::join(&named))
        }

        fn idle_cell(&self) -> String {
            let count = plural(self.idle.len(), "live unit", "live units");
            format!("{count} past the threshold; reported only, nothing was stopped")
        }

        fn idle_table(&self) -> Table {
            let mut table = Table::new(&["idle", "quiet for", "home"]);
            for unit in &self.idle {
                table.push(vec![
                    unit.slug.to_string(),
                    human::since(self.now, unit.since),
                    unit.home.display().to_string(),
                ]);
            }
            table
        }

        fn removed_table(&self) -> Table {
            let mut table = Table::new(&["removed", "unit", "path"]);
            for entry in &self.removed {
                table.push(vec![
                    human::since(self.now, entry.trashed_at),
                    entry.slug.to_string(),
                    entry.path.display().to_string(),
                ]);
            }
            table
        }

        fn leftovers_table(&self) -> Table {
            let mut table = Table::new(&["left", "detail"]);
            for left in &self.leftovers {
                table.push(vec![left.kind.clone(), left.detail.clone()]);
            }
            table
        }
    }

    fn plural(count: usize, one: &str, many: &str) -> String {
        format!("{count} {}", if count == 1 { one } else { many })
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::PathBuf;

        use super::{Leftover, Pruned, Reclaimed, plural};
        use crate::model::{Outside, Rested, Timestamp};
        use crate::output::Render;

        fn reclaimed() -> Reclaimed {
            Reclaimed {
                prunable: Vec::new(),
                now: Timestamp::parse("2026-09-07T09:00:00Z").unwrap(),
                slug: String::from("worker-import"),
                findings: Vec::new(),
                snapshot: None,
                record: None,
                stopped: crate::runtime::stop::Stopped::default(),
                containers: Vec::new(),
                released: crate::services::ports::Released::default(),
                trashed: None,
                trimmed: crate::workspace::prune::Report::default(),
                pruned: None,
                reading: crate::model::Reading::default(),
                runtime: None,
                root: None,
                hooks: Vec::new(),
                notes: Vec::new(),
                leftovers: Vec::new(),
                worktree_remove: None,
            }
        }

        #[test]
        fn the_record_line_names_the_ref_the_home_was_committed_to() {
            let mut report = reclaimed();
            assert!(!report.doc().lines().join("\n").contains("record"), "no record, no line");
            report.record = Some(String::from("refs/nodal/01J/pre/01K"));
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("record"), "{lines}");
            assert!(
                lines.contains("the home before this reclaim is on refs/nodal/01J/pre/01K"),
                "{lines}"
            );
        }

        #[test]
        fn the_remote_line_names_what_was_deleted_and_says_the_branch_was_left() {
            let mut report = reclaimed();
            report.pruned =
                Some(Pruned::on("origin", vec![String::from("refs/nodal/01J/wip")], Vec::new()));
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("refs/nodal/01J/wip"), "{lines}");
            assert!(lines.contains("the branch was left"), "{lines}");
        }

        #[test]
        fn a_remote_that_refused_is_a_note_and_not_a_failure() {
            let mut report = reclaimed();
            report.pruned =
                Some(Pruned::on("origin", Vec::new(), vec![String::from("origin is unreachable")]));
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("origin is unreachable"), "{lines}");
            assert!(lines.contains("nothing left by id"), "{lines}");
        }

        #[test]
        fn a_verdict_that_rested_on_a_copy_names_the_repository_and_the_ref() {
            let mut report = reclaimed();
            report.trashed = Some(trashed(Rested::Safe {
                copies: vec![Outside {
                    repository: PathBuf::from("/w/project"),
                    references: vec![String::from("refs/remotes/origin/topic")],
                    commits: 3,
                }],
            }));
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("nothing that is only here"), "{lines}");
            assert!(
                lines.contains("3 of them are also in /w/project (refs/remotes/origin/topic)"),
                "{lines}"
            );
        }

        #[test]
        fn a_home_with_nothing_to_hold_prints_no_line_about_where_it_is_held() {
            let mut report = reclaimed();
            report.trashed = Some(trashed(Rested::Safe { copies: Vec::new() }));
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("nothing that is only here"), "{lines}");
            assert!(!lines.contains("also in"), "{lines}");
        }

        const ID: &str = "01J0000000000000000000000A";

        fn trashed(rested: Rested) -> crate::model::Trashed {
            let at = Timestamp::parse("2026-09-07T09:00:00Z").unwrap();
            crate::model::Trashed {
                environment_id: crate::model::EnvId::parse(ID).unwrap(),
                unit_id: crate::model::UnitId::parse(ID).unwrap(),
                project_id: crate::model::ProjectId::parse(ID).unwrap(),
                slug: crate::model::Slug::parse("worker-import").unwrap(),
                home: PathBuf::from("/w/home"),
                path: PathBuf::from("/w/trash/home"),
                snapshot: None,
                pruned_bytes: 0,
                rested,
                trashed_at: at,
                expires_at: at,
            }
        }

        #[test]
        fn one_of_a_thing_is_never_reported_in_the_plural() {
            assert_eq!(plural(1, "process", "processes"), "1 process");
            assert_eq!(plural(0, "process", "processes"), "0 processes");
        }

        #[test]
        fn a_reclaim_that_left_nothing_says_so_in_one_line() {
            let lines = reclaimed().doc().lines().join("\n");
            assert!(lines.contains("nothing left by id"), "{lines}");
            assert!(lines.contains("nothing that is only here"), "{lines}");
        }

        #[test]
        fn a_reclaim_that_stopped_a_tether_counts_it_apart_from_a_process() {
            let mut report = reclaimed();
            report.stopped.asked = vec![
                crate::runtime::stop::Target::Group(900),
                crate::runtime::stop::Target::Process(7),
            ];
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("1 tether"), "{lines}");
            assert!(lines.contains("1 process"), "{lines}");
        }

        #[test]
        fn a_reclaim_run_from_inside_the_home_says_what_it_would_not_stop() {
            let mut report = reclaimed();
            report.stopped.spared = vec![crate::runtime::stop::Target::Process(42)];
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("the process that asked was left running"), "{lines}");
            assert!(lines.contains("nothing left by id"), "and it is not a leftover: {lines}");
        }

        #[test]
        fn a_reclaim_that_left_something_names_it_instead_of_claiming_clean() {
            let mut report = reclaimed();
            report.leftovers.push(Leftover::new("port", "20001 (app)"));
            let lines = report.doc().lines().join("\n");
            assert!(!lines.contains("nothing left"), "{lines}");
            assert!(lines.contains("port: 20001 (app)"), "{lines}");
        }

        #[test]
        fn a_host_that_could_not_look_is_never_told_that_nothing_is_left() {
            let mut report = reclaimed();
            report.notes.push(crate::runtime::attribute::Note::new(
                crate::runtime::attribute::Source::Environment,
                "a process scan reads /proc, which macos does not have",
            ));
            let lines = report.doc().lines().join("\n");
            assert!(!lines.contains("nothing left by id"), "{lines}");
            assert!(lines.contains("nothing found by id"), "{lines}");
            assert!(lines.contains("env: a process scan reads /proc"), "{lines}");
        }

        #[test]
        fn an_adopted_root_is_reported_as_left_in_place() {
            let mut report = reclaimed();
            report.root = Some("/home/u/code/project".into());
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("left in place"), "{lines}");
            assert!(!lines.contains("moved to"), "{lines}");
        }
    }
}

/// What `nodal uninstall` and `nodal upgrade` answer with.
pub mod setup {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::lifecycle::uniqueness::{Finding, Uniqueness};
    use crate::model::Timestamp;
    use crate::output::Render;
    use crate::output::human::{Block, Doc, Field, Table};
    use crate::setup::channel::{Channel, Install};

    /// What kind of thing an item is.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Kind {
        /// The marked block in a shell's start-up file.
        RcBlock,
        /// A shell script in the state directory.
        Shim,
        /// The state directory itself.
        State,
        /// The hooks in one project's `.claude/settings.json`.
        ClaudeHooks,
        /// The tool server declared in one project's `.mcp.json`.
        ToolServer,
    }

    impl Kind {
        /// The word the report prints for this kind.
        #[must_use]
        pub const fn label(self) -> &'static str {
            match self {
                Self::RcBlock => "rc block",
                Self::Shim => "shim",
                Self::State => "state",
                Self::ClaudeHooks => "claude hooks",
                Self::ToolServer => "tool server",
            }
        }
    }

    /// One thing an uninstall would take away.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Item {
        /// What kind of thing it is.
        pub kind: Kind,
        /// Where it is.
        pub path: PathBuf,
        /// What a person needs to know about it before they agree: which shell a block
        /// belongs to, how many homes a state directory holds.
        pub detail: String,
    }

    /// What an uninstall would do, or has done.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Uninstall {
        /// The instant the answer was taken.
        pub now: Timestamp,
        /// Everything that would go, in the order it goes.
        pub items: Vec<Item>,
        /// The homes that hold work nothing else has. Empty is the ordinary case. Anything
        /// here stops the uninstall unless `--force` was given, and is printed either way.
        pub findings: Vec<Uniqueness>,
        /// Whether `--force` accepted the findings above.
        pub forced: bool,
        /// Whether the plan has been applied.
        pub applied: bool,
        /// What could not be read, and why. A note is not a failure; it is the difference
        /// between "no home holds work only it has" and "I could not look".
        pub notes: Vec<String>,
    }

    impl Render for Uninstall {
        const KIND: &'static str = "uninstall";

        fn doc(&self) -> Doc {
            let mut blocks = vec![Block::fields(vec![Field::new(
                if self.applied { "removed" } else { "removes" },
                self.summary(),
            )])];
            if !self.items.is_empty() {
                blocks.push(Block::table(self.items_table()));
            }
            if !self.findings.is_empty() {
                blocks.push(Block::table(self.findings_table()));
                blocks.push(Block::line(self.work_line()));
            }
            for note in &self.notes {
                blocks.push(Block::line(note.clone()));
            }
            Doc::from_iter(blocks)
        }
    }

    impl Uninstall {
        /// Whether the plan can run: nothing to lose, or a `--force` that accepted losing
        /// it.
        #[must_use]
        pub fn is_permitted(&self) -> bool {
            self.forced || self.findings.is_empty()
        }

        /// Whether there is anything to do at all.
        #[must_use]
        pub fn is_empty(&self) -> bool {
            self.items.is_empty()
        }

        fn summary(&self) -> String {
            if self.items.is_empty() {
                return String::from("nothing; nodal has installed nothing on this machine");
            }
            let kinds =
                [Kind::RcBlock, Kind::Shim, Kind::ClaudeHooks, Kind::ToolServer, Kind::State];
            let counts = kinds.map(|kind| {
                let count = self.items.iter().filter(|item| item.kind == kind).count();
                (kind, count)
            });
            let named: Vec<String> = counts
                .iter()
                .filter(|(_, count)| *count > 0)
                .map(|(kind, count)| format!("{count} {}", kind.label()))
                .collect();
            named.join(crate::output::human::JOIN)
        }

        fn items_table(&self) -> Table {
            let mut table = Table::new(&["item", "path", "detail"]);
            for item in &self.items {
                table.push(vec![
                    item.kind.label().to_owned(),
                    item.path.display().to_string(),
                    item.detail.clone(),
                ]);
            }
            table
        }

        fn findings_table(&self) -> Table {
            let mut table = Table::new(&["home", "only here"]);
            for answer in &self.findings {
                table.push(vec![
                    answer.home.display().to_string(),
                    Finding::summarise(&answer.findings),
                ]);
            }
            table
        }

        fn work_line(&self) -> String {
            if self.forced {
                return String::from(
                    "--force was given, so this work goes with the state directory",
                );
            }
            String::from("nothing was done; commit or push this work, or pass --force")
        }
    }

    /// What `nodal shell-init --install` answers with.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Installed {
        /// The shell the integration was written for.
        pub shell: String,
        /// The script that was written, under the state directory.
        pub shim: PathBuf,
        /// The start-up file the block is in.
        pub rc: PathBuf,
        /// Whether this run added the block. `false` means the file already held one, which
        /// is what a second install on one machine reports.
        pub added: bool,
    }

    impl Render for Installed {
        const KIND: &'static str = "shell integration";

        fn doc(&self) -> Doc {
            let state = if self.added { "added" } else { "already there" };
            Doc::from_iter([
                Block::fields(vec![
                    Field::new("shell", self.shell.clone()),
                    Field::new("script", self.shim.display().to_string()),
                    Field::new("start-up file", format!("{} ({state})", self.rc.display())),
                ]),
                Block::line(String::from(
                    "open a new shell to load it; `nodal uninstall` removes both again",
                )),
            ])
        }
    }

    /// What `nodal upgrade` and `nodal update` answer with.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Upgrade {
        /// The version that is running.
        pub version: String,
        /// Where the binary is, what installed it, and what upgrades it.
        #[serde(flatten)]
        pub install: Install,
    }

    impl Render for Upgrade {
        const KIND: &'static str = "upgrade";

        fn doc(&self) -> Doc {
            Doc::from_iter([
                Block::fields(vec![
                    Field::new("version", self.version.clone()),
                    Field::new("binary", self.install.path.display().to_string()),
                    Field::new("installed by", channel_label(self.install.channel).to_owned()),
                    Field::new("upgrade with", self.install.command.clone()),
                ]),
                Block::line(String::from(
                    "nodal fetches nothing and updates nothing itself; the command above does it",
                )),
            ])
        }
    }

    const fn channel_label(channel: Channel) -> &'static str {
        match channel {
            Channel::Cargo => "cargo",
            Channel::Homebrew => "homebrew",
            Channel::System => "a system package",
            Channel::Binary => "a binary placed by hand",
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

        use std::path::PathBuf;

        use super::{Item, Kind, Uninstall, Upgrade};
        use crate::model::Timestamp;
        use crate::output::Render;
        use crate::setup::channel::{self, Channel};

        fn at() -> Timestamp {
            Timestamp::parse("2026-09-07T09:00:00Z").unwrap()
        }

        fn plan(items: Vec<Item>) -> Uninstall {
            Uninstall {
                now: at(),
                items,
                findings: Vec::new(),
                forced: false,
                applied: false,
                notes: Vec::new(),
            }
        }

        #[test]
        fn a_machine_with_nothing_on_it_is_told_so_rather_than_shown_an_empty_table() {
            let lines = plan(Vec::new()).doc().lines().join("\n");
            assert!(lines.contains("nodal has installed nothing"), "{lines}");
        }

        #[test]
        fn every_item_is_named_before_anything_is_removed() {
            let items = vec![
                Item {
                    kind: Kind::RcBlock,
                    path: PathBuf::from("/home/dev/.bashrc"),
                    detail: String::from("the bash block, and nothing else in the file"),
                },
                Item {
                    kind: Kind::State,
                    path: PathBuf::from("/home/dev/.nodal"),
                    detail: String::from("the registry and 2 unit homes"),
                },
            ];
            let lines = plan(items).doc().lines().join("\n");
            assert!(lines.contains("removes"), "the summary is in the future tense: {lines}");
            assert!(lines.contains("/home/dev/.bashrc"), "{lines}");
            assert!(lines.contains("2 unit homes"), "{lines}");
        }

        #[test]
        fn a_home_that_holds_work_nothing_else_has_stops_the_uninstall() {
            let mut answer = plan(Vec::new());
            answer.findings.push(crate::lifecycle::uniqueness::Uniqueness {
                home: PathBuf::from("/home/dev/.nodal/acme/e/01J8Z6H0"),
                findings: vec![crate::lifecycle::uniqueness::Finding::Untracked {
                    count: 1,
                    sample: vec![PathBuf::from("notes.txt")],
                }],
            });
            assert!(!answer.is_permitted());
            let lines = answer.doc().lines().join("\n");
            assert!(lines.contains("nothing was done"), "{lines}");
            assert!(lines.contains("notes.txt"), "{lines}");
        }

        #[test]
        fn a_forced_uninstall_says_what_it_accepted_losing() {
            let mut answer = plan(Vec::new());
            answer.forced = true;
            answer.findings.push(crate::lifecycle::uniqueness::Uniqueness {
                home: PathBuf::from("/home/dev/.nodal/acme/e/01J8Z6H0"),
                findings: vec![crate::lifecycle::uniqueness::Finding::Untracked {
                    count: 1,
                    sample: vec![PathBuf::from("notes.txt")],
                }],
            });
            assert!(answer.is_permitted());
            assert!(answer.doc().lines().join("\n").contains("--force was given"));
        }

        #[test]
        fn an_upgrade_names_the_channel_and_the_one_command_that_upgrades_it() {
            let install =
                channel::describe(std::path::Path::new("/home/dev/.cargo/bin/nodal"), None, None);
            assert_eq!(install.channel, Channel::Cargo);
            let report = Upgrade { version: String::from("0.1.0"), install };
            let lines = report.doc().lines().join("\n");
            assert!(lines.contains("cargo"), "{lines}");
            assert!(lines.contains("cargo install nodal --force"), "{lines}");
            assert!(lines.contains("fetches nothing"), "{lines}");
        }
    }
}

/// The verdict on a checkout's other worktrees: what `nodal` answers with in a
/// repository it has never seen.
pub mod verdict {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};

    use crate::git::integration::Integration;
    use crate::model::{ProjectName, Timestamp};
    use crate::output::Render;
    use crate::output::human::{self, Block, Doc, NONE, Table};

    const COLUMNS: [&str; 7] = ["worktree", "for", "done", "only here", "behind", "size", "age"];

    /// How many characters of an intent a row shows. The same width the doctor's report
    /// uses, so one recovered prompt reads the same in both.
    pub const INTENT_WIDTH: usize = 48;

    /// What is said when nothing could say how far a worktree is behind.
    pub const UNKNOWN: &str = "unknown";

    /// The sentence every verdict ends with, after the count and the size.
    pub const CLOSING: &str = "nodal removed nothing.";

    /// How old the BEHIND reading has to be before the closing line says so, in seconds.
    pub const STALE_AFTER: i64 = 86_400;

    /// How old it has to be before the age is given as a date rather than as a length, in
    /// seconds.
    pub const DATED_AFTER: i64 = 7 * 86_400;

    /// What a row is: a folder Nodal did not make, or a home it did.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum RowKind {
        /// A home Nodal made and the registry holds a row for.
        Unit,
        /// A worktree of this repository that Nodal did not make.
        Worktree,
    }

    impl RowKind {
        /// The word this kind carries in a row.
        #[must_use]
        pub const fn label(self) -> &'static str {
            match self {
                Self::Unit => "unit",
                Self::Worktree => "worktree",
            }
        }
    }

    /// How far a worktree is behind, and what it was measured against.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Behind {
        /// Commits the reference has that this worktree's HEAD does not.
        pub commits: u32,
        /// The revision it was measured against, as it was named.
        pub reference: String,
        /// Whether that revision is the branch's own upstream rather than the checkout's
        /// default branch.
        pub upstream: bool,
    }

    /// One worktree, as the verdict states it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct WorktreeRow {
        /// Whether Nodal made this one.
        pub kind: RowKind,
        /// How the row is named: relative to the checkout when it sits inside it, and by
        /// its whole path when it does not. A worktree beside the checkout is not findable
        /// by any shorter name.
        pub name: String,
        /// Where it is, in full, for a caller reading `--json`.
        pub path: PathBuf,
        /// The branch it has checked out, `None` when its HEAD is detached.
        #[serde(default)]
        pub branch: Option<String>,
        /// What it was made for, recovered or stated, `None` when no record of that
        /// survives.
        #[serde(default)]
        pub intent: Option<String>,
        /// What merging it into the checkout's default branch would do.
        pub done: Integration,
        /// Commits of it that no witnessed reading of the remote reaches, and `None` where
        /// nothing on this machine could check this repository's own remote-tracking refs.
        #[serde(default)]
        pub unpushed: Option<u32>,
        /// Paths in it that carry work no commit holds.
        pub uncommitted: u32,
        /// How far the base has moved under it, `None` when nothing could say.
        #[serde(default)]
        pub behind: Option<Behind>,
        /// What it occupies, `None` when nothing measured it. A locked worktree has no
        /// size, because nothing walked it.
        #[serde(default)]
        pub bytes: Option<u64>,
        /// Whether the size is a floor because an entry could not be read.
        #[serde(default)]
        pub partial: bool,
        /// When it was made, as far as the machine can say, `None` when nothing could.
        #[serde(default)]
        pub made_at: Option<Timestamp>,
        /// What is true of the row instead of a reading: `locked`, `prunable`, `not a
        /// checkout`. A row with one of these was deliberately not read further.
        #[serde(default)]
        pub note: Option<String>,
    }

    impl WorktreeRow {
        /// Whether the row holds something that exists nowhere else.
        #[must_use]
        pub const fn holds_unique_work(&self) -> bool {
            !matches!(self.unpushed, Some(0)) || self.uncommitted > 0
        }

        /// Whether removing this worktree would cost nothing: its work is on the base and
        /// it holds nothing of its own.
        #[must_use]
        pub const fn done_and_empty(&self) -> bool {
            self.done.is_integrated() && !self.holds_unique_work()
        }

        /// The size as a person reads it, with a mark when the figure is a floor.
        #[must_use]
        pub fn size(&self) -> String {
            match self.bytes {
                None => String::from(NONE),
                Some(bytes) if self.partial => format!("{}+", human::bytes(bytes)),
                Some(bytes) => human::bytes(bytes),
            }
        }

        /// What the row holds that exists nowhere else: `^3` commits no witnessed reading of
        /// the remote reaches, `^?` a reading nobody could take, `*2` paths no commit holds.
        #[must_use]
        pub fn only_here(&self) -> String {
            let mut marks = Vec::new();
            match self.unpushed {
                Some(0) => {}
                Some(kept) => marks.push(format!("^{kept}")),
                None => marks.push(String::from("^?")),
            }
            if self.uncommitted > 0 {
                marks.push(format!("*{}", self.uncommitted));
            }
            if marks.is_empty() { String::from(NONE) } else { marks.join(" ") }
        }

        /// How far behind the row is, and what that was measured against.
        #[must_use]
        pub fn behind_cell(&self) -> String {
            match &self.behind {
                None => String::from(UNKNOWN),
                Some(behind) => format!("-{} ({})", behind.commits, behind.reference),
            }
        }

        /// What merging the row would do, or the reason nothing was read about it.
        #[must_use]
        pub fn done_cell(&self) -> String {
            match &self.note {
                Some(note) => note.clone(),
                None => self.done.label(),
            }
        }

        /// What the row was made for, cut to the width of the column.
        #[must_use]
        pub fn for_cell(&self) -> String {
            match &self.intent {
                None => String::from(NONE),
                Some(intent) => truncate(intent, INTENT_WIDTH),
            }
        }

        /// The age of the row, or the placeholder when nothing could date it.
        #[must_use]
        pub fn age_cell(&self, now: Timestamp) -> String {
            self.made_at.map_or_else(|| String::from(NONE), |made| human::span(now, made))
        }
    }

    /// One line of text, cut at `width` with a single character standing for the rest.
    #[must_use]
    pub fn truncate(text: &str, width: usize) -> String {
        let line = text.lines().next().unwrap_or(text).trim();
        if line.chars().count() <= width {
            return line.to_owned();
        }
        let kept: String = line.chars().take(width.saturating_sub(1)).collect();
        format!("{}…", kept.trim_end())
    }

    /// The verdict on one checkout: every worktree its repository names, and what removing
    /// each would cost.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Verdict {
        /// The top of the checkout the command was run in.
        pub checkout: PathBuf,
        /// What the registry calls the project here, `None` when it holds no row for it.
        /// A verdict with `None` is the one printed without anything being initialised.
        #[serde(default)]
        pub project: Option<ProjectName>,
        /// The instant the reading was taken, which every age is measured from.
        pub now: Timestamp,
        /// The revision every row's `done` was measured against, `None` when this
        /// repository has no default branch to measure with.
        #[serde(default)]
        pub base: Option<String>,
        /// When that revision last moved in this checkout, `None` when nothing on disk says.
        #[serde(default)]
        pub base_moved_at: Option<Timestamp>,
        /// The rows, in the order [`crate::runtime::verdict::order`] put them.
        pub rows: Vec<WorktreeRow>,
        /// What a reading could not answer. A note is not a failure: one checkout that
        /// could not be opened must not cost the answer about the other eleven.
        #[serde(default)]
        pub notes: Vec<String>,
    }

    impl Verdict {
        /// The rows that are worktrees: folders Nodal did not make.
        pub fn worktrees(&self) -> impl Iterator<Item = &WorktreeRow> {
            self.rows.iter().filter(|row| row.kind == RowKind::Worktree)
        }

        /// The closing line: how many worktrees could go, what they hold, and the
        /// statement that nothing was done about them.
        #[must_use]
        pub fn closing(&self) -> String {
            let removable: Vec<&WorktreeRow> =
                self.worktrees().filter(|row| row.done_and_empty()).collect();
            let bytes: u64 = removable.iter().filter_map(|row| row.bytes).sum();
            let found = match removable.len() {
                0 => String::from("no worktree here is done and empty."),
                1 => {
                    format!("1 worktree is done and holds nothing unique: {}.", human::bytes(bytes))
                }
                count => {
                    format!(
                        "{count} worktrees are done and hold nothing unique: {}.",
                        human::bytes(bytes)
                    )
                }
            };
            match self.staleness() {
                Some(age) => format!("{found} {age} {CLOSING}"),
                None => format!("{found} {CLOSING}"),
            }
        }

        /// How old the reading behind BEHIND is, when it is old enough to matter.
        #[must_use]
        pub fn staleness(&self) -> Option<String> {
            let reference = self.base.as_deref()?;
            let moved = self.base_moved_at?;
            let seconds = self.now.unix_seconds() - moved.unix_seconds();
            if seconds <= STALE_AFTER {
                return None;
            }
            let when = if seconds > DATED_AFTER {
                format!("on {}", human::date(moved))
            } else {
                human::since(self.now, moved)
            };
            Some(format!("behind is measured against {reference}, which last moved {when}."))
        }

        /// The line above the table: which checkout this is about, and whether Nodal holds
        /// a row for it.
        #[must_use]
        pub fn heading(&self) -> String {
            match &self.project {
                Some(project) => format!("{}  ({})", self.checkout.display(), project),
                None => {
                    format!(
                        "{}  (no project of nodal's; nothing was written)",
                        self.checkout.display()
                    )
                }
            }
        }
    }

    impl Render for Verdict {
        const KIND: &'static str = "verdict";

        fn doc(&self) -> Doc {
            let mut doc = Doc::new();
            doc.push(Block::line(self.heading()));
            doc.push(Block::blank());
            if self.rows.is_empty() {
                doc.push(Block::line("this checkout has no other worktrees."));
            } else {
                doc.push(Block::table(table(&self.rows, self.now)));
            }
            doc.push(Block::blank());
            doc.push(Block::line(self.closing()));
            for note in &self.notes {
                doc.push(Block::line(note.clone()));
            }
            doc
        }
    }

    pub(crate) fn table(rows: &[WorktreeRow], now: Timestamp) -> Table {
        let mut table = Table::new(&COLUMNS);
        for row in rows {
            table.push(vec![
                row.name.clone(),
                row.for_cell(),
                row.done_cell(),
                row.only_here(),
                row.behind_cell(),
                row.size(),
                row.age_cell(now),
            ]);
        }
        table
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "tests fail by panicking")]
    mod tests {
        use std::path::PathBuf;

        use super::{Behind, RowKind, Verdict, WorktreeRow, truncate};
        use crate::git::integration::{Integration, Reason};
        use crate::model::Timestamp;

        fn row(
            name: &str,
            done: Integration,
            unpushed: Option<u32>,
            uncommitted: u32,
        ) -> WorktreeRow {
            WorktreeRow {
                kind: RowKind::Worktree,
                name: String::from(name),
                path: PathBuf::from("/tmp").join(name),
                branch: Some(String::from(name)),
                intent: None,
                done,
                unpushed,
                uncommitted,
                behind: None,
                bytes: Some(1_000_000_000),
                partial: false,
                made_at: None,
                note: None,
            }
        }

        fn hours_before(now: Timestamp, hours: i64) -> Timestamp {
            Timestamp::from_unix_seconds(now.unix_seconds() - hours * 3_600).unwrap()
        }

        fn verdict(rows: Vec<WorktreeRow>) -> Verdict {
            Verdict {
                checkout: PathBuf::from("/home/dev/project"),
                project: None,
                now: Timestamp::now(),
                base: Some(String::from("main")),
                base_moved_at: None,
                rows,
                notes: Vec::new(),
            }
        }

        #[test]
        fn the_closing_line_counts_only_worktrees_that_hold_nothing_of_their_own() {
            let done = Integration::Integrated(Reason::Absorbed);
            let rows = vec![
                row("clean-one", done, Some(0), 0),
                row("clean-two", done, Some(0), 0),
                row("done-but-dirty", done, Some(0), 4),
                row("done-but-unpushed", done, Some(2), 0),
                row("still-open", Integration::Open, Some(0), 0),
            ];
            let line = verdict(rows).closing();
            assert!(
                line.starts_with("2 worktrees are done and hold nothing unique: 2.0 GB"),
                "{line}"
            );
            assert!(line.ends_with("nodal removed nothing."), "{line}");
        }

        #[test]
        fn one_removable_worktree_is_said_in_the_singular() {
            let line =
                verdict(vec![row("only", Integration::Integrated(Reason::Ancestor), Some(0), 0)])
                    .closing();
            assert!(
                line.starts_with("1 worktree is done and holds nothing unique: 1.0 GB"),
                "{line}"
            );
        }

        #[test]
        fn nothing_removable_is_said_and_the_promise_is_still_made() {
            let line = verdict(vec![row("busy", Integration::Open, Some(3), 0)]).closing();
            assert_eq!(line, "no worktree here is done and empty. nodal removed nothing.");
        }

        #[test]
        fn a_unit_row_is_never_counted_as_a_worktree() {
            let mut unit = row("verdict-1", Integration::Integrated(Reason::Ancestor), Some(0), 0);
            unit.kind = RowKind::Unit;
            let line = verdict(vec![unit]).closing();
            assert_eq!(line, "no worktree here is done and empty. nodal removed nothing.");
        }

        #[test]
        fn a_behind_reading_from_a_checkout_fetched_today_says_nothing_about_its_age() {
            let mut seen = verdict(vec![row("busy", Integration::Open, Some(1), 0)]);
            seen.base_moved_at = Some(hours_before(seen.now, 5));
            assert_eq!(seen.staleness(), None);
            assert_eq!(
                seen.closing(),
                "no worktree here is done and empty. nodal removed nothing."
            );
        }

        #[test]
        fn a_behind_reading_older_than_a_week_is_given_the_day_it_was_taken() {
            let mut seen = verdict(vec![row("busy", Integration::Open, Some(1), 0)]);
            seen.base = Some(String::from("origin/main"));
            seen.now = Timestamp::parse("2026-09-12T07:00:00Z").unwrap();
            seen.base_moved_at = Some(Timestamp::parse("2026-08-20T06:55:26Z").unwrap());
            assert_eq!(
                seen.staleness().unwrap(),
                "behind is measured against origin/main, which last moved on 2026-08-20."
            );
            assert!(seen.closing().ends_with("last moved on 2026-08-20. nodal removed nothing."));
        }

        #[test]
        fn a_behind_reading_of_a_few_days_is_given_as_a_length() {
            let mut seen = verdict(vec![row("busy", Integration::Open, Some(1), 0)]);
            seen.base_moved_at = Some(hours_before(seen.now, 72));
            assert_eq!(
                seen.staleness().unwrap(),
                "behind is measured against main, which last moved 3 d ago."
            );
        }

        #[test]
        fn a_reference_nothing_could_date_is_not_called_fresh_or_stale() {
            let seen = verdict(vec![row("busy", Integration::Open, Some(1), 0)]);
            assert_eq!(seen.base_moved_at, None);
            assert_eq!(seen.staleness(), None);
        }

        #[test]
        fn a_checkout_with_no_default_branch_says_nothing_about_an_age() {
            let mut seen = verdict(vec![row("busy", Integration::Open, Some(1), 0)]);
            seen.base = None;
            seen.base_moved_at = Some(hours_before(seen.now, 500));
            assert_eq!(seen.staleness(), None);
        }

        #[test]
        fn a_worktree_with_no_upstream_and_no_base_says_unknown_rather_than_zero() {
            assert_eq!(row("x", Integration::Open, Some(0), 0).behind_cell(), "unknown");
        }

        #[test]
        fn a_behind_count_carries_the_revision_it_was_measured_against() {
            let mut measured = row("x", Integration::Open, Some(0), 0);
            measured.behind = Some(Behind {
                commits: 12,
                reference: String::from("origin/main"),
                upstream: true,
            });
            assert_eq!(measured.behind_cell(), "-12 (origin/main)");
        }

        #[test]
        fn a_note_is_printed_instead_of_a_verdict_that_was_never_asked_for() {
            let mut held = row("x", Integration::Unknown, Some(0), 0);
            held.note = Some(String::from("locked"));
            assert_eq!(held.done_cell(), "locked");
        }

        #[test]
        fn only_here_names_both_kinds_of_work_and_says_nothing_when_there_is_none() {
            assert_eq!(row("x", Integration::Open, Some(3), 2).only_here(), "^3 *2");
            assert_eq!(row("x", Integration::Open, Some(0), 2).only_here(), "*2");
            assert_eq!(row("x", Integration::Open, Some(0), 0).only_here(), "—");
        }

        #[test]
        fn an_intent_is_cut_at_a_character_and_never_inside_one() {
            let wide = "рефакторинг очень длинной подсистемы импорта данных из внешних систем";
            let cut = truncate(wide, 20);
            assert_eq!(cut.chars().count(), 20, "{cut}");
            assert!(cut.ends_with('…'), "{cut}");
        }

        #[test]
        fn an_intent_is_the_first_line_and_nothing_after_it() {
            assert_eq!(truncate("fix the importer\nthen the exporter", 48), "fix the importer");
        }
    }
}
