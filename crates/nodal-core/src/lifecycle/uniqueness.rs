//! The one uniqueness check: does this home hold work that exists nowhere else?

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::git::Oid;
use crate::lifecycle::witness::Elsewhere;

/// How many paths or commits one finding names before it says how many more there are.
pub const SAMPLE: usize = 10;

/// One reason a home is not safe to remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Finding {
    /// Tracked paths that differ from `HEAD` or the index, or that are unmerged.
    Uncommitted {
        /// How many there are.
        count: usize,
        /// The first [`SAMPLE`] of them, for the message.
        sample: Vec<PathBuf>,
    },
    /// Paths Git does not track and no ignore rule covers.
    Untracked {
        /// How many there are.
        count: usize,
        /// The first [`SAMPLE`] of them.
        sample: Vec<PathBuf>,
    },
    /// Commits that nothing on this machine can prove exist anywhere else.
    Unpushed {
        /// How many there are.
        count: usize,
        /// The first [`SAMPLE`] of them, newest first.
        sample: Vec<Oid>,
        /// The remotes that were asked. Empty means the repository has none, which is
        /// worth printing: nothing has been pushed because there is nowhere to push.
        remotes: Vec<String>,
        /// Whether anything on this machine could check the home's own remote-tracking
        /// refs. This is what tells "the remote does not have these commits" apart
        /// from "nothing here knows what the remote has", and the two are different
        /// refusals.
        #[serde(default)]
        witness: Witness,
    },
}

/// Whether anything on this machine could check a home's own remote-tracking refs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Witness {
    /// Nothing here reads this home's remote, so the home's own refs were not believed.
    /// The strictest reading, and the default.
    #[default]
    Unchecked,
    /// A clone that reads the remote said which refs are still on it. A clone can only
    /// say what it last saw, so what it does not reach is unproved rather than absent.
    Checked {
        /// The repositories whose reading was used.
        by: Vec<PathBuf>,
        /// The branches that reading says nothing about, each with which of the two
        /// readings it was ([`Unobserved`]).
        #[serde(default)]
        unobserved: Vec<Unobserved>,
    },
    /// The remote itself is on this machine and was read. A project with no remote of
    /// its own is cloned from the person's checkout, so the checkout is the remote, and
    /// what it does not hold the remote does not hold.
    Direct {
        /// Where the remote is.
        by: Vec<PathBuf>,
    },
    /// The repository names no remote, so there is no remote question to answer.
    NoRemote,
}

/// One branch a reading of the remote says nothing about, and which reading it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unobserved {
    /// The branch, as the home's own record of the remote names it.
    pub branch: String,
    /// Which of the two readings left it unanswered.
    pub reading: Unread,
}

/// Why a reading of the remote answers for no state of one branch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unread {
    /// The reading is not later than this home's own record of the branch. It answers for
    /// a state of the branch from before the work, or from before the branch was there at
    /// all, and a later reading settles it.
    #[default]
    Older,
    /// The reading is the later one and names the branch nowhere, while this checkout
    /// still tracks it. The remote dropped the branch and the fetch did not prune, or the
    /// fetch asked the remote about one branch by name and about this one asked nothing.
    /// No record on this disk tells those two apart; a fetch that prunes settles both.
    Unnamed,
}

impl Unread {
    fn about(self, branches: &str) -> String {
        match self {
            Self::Older => format!(
                "that reading was taken before this home wrote its own record of \
                 {branches}, so for those branches it is the older one; fetch in the \
                 checkout and read again"
            ),
            Self::Unnamed => format!(
                "that reading is the later one and does not name {branches} at all, while \
                 this checkout still tracks the branch, so what the remote has now is not \
                 known: the remote may have dropped it, or the fetch may have asked about \
                 one branch by name. Fetch with --prune in the checkout and read again"
            ),
        }
    }
}

impl<'de> Deserialize<'de> for Unobserved {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form {
            /// What an older Nodal wrote: the branch, and no reading.
            Named(String),
            /// What this one writes.
            Row {
                branch: String,
                #[serde(default)]
                reading: Unread,
            },
        }

        Ok(match Form::deserialize(from)? {
            Form::Named(branch) => Self { branch, reading: Unread::Older },
            Form::Row { branch, reading } => Self { branch, reading },
        })
    }
}

const UNREAD: &str = "this home's own remote-tracking refs record its own pushes, and \
     nothing here read the remote to check them. Fetch in the project checkout and \
     reclaim again.";

impl Witness {
    /// The clause a finding adds to say why the remote could not answer.
    #[must_use]
    pub fn because(&self) -> Option<String> {
        match self {
            Self::NoRemote | Self::Direct { .. } => None,
            Self::Checked { by, unobserved } => {
                let mut clause = format!(
                    "the newest reading of the remote here is {}, and it does not reach them",
                    names(by.iter().map(|path| path.display().to_string()))
                );
                for reading in [Unread::Older, Unread::Unnamed] {
                    let left = unobserved.iter().filter(|one| one.reading == reading);
                    let branches = names(left.map(|one| one.branch.clone()));
                    if !branches.is_empty() {
                        clause.push_str("; ");
                        clause.push_str(&reading.about(&branches));
                    }
                }
                Some(clause)
            }
            Self::Unchecked => Some(String::from(UNREAD)),
        }
    }

    /// Whether this reading leaves the remote question open, which is the strictest
    /// reading of the four and the default.
    #[must_use]
    pub fn unchecked(&self) -> bool {
        match self {
            Self::Unchecked => true,
            Self::Checked { unobserved, .. } => !unobserved.is_empty(),
            Self::Direct { .. } | Self::NoRemote => false,
        }
    }

    /// Whether this reading settled the remote question, rather than leaving it open.
    #[must_use]
    pub const fn settled(&self) -> bool {
        matches!(self, Self::NoRemote | Self::Direct { .. })
    }

    /// The repositories whose reading stands behind this one, which is none where
    /// nothing read the remote and none where there is no remote to read.
    #[must_use]
    pub fn by(&self) -> &[PathBuf] {
        match self {
            Self::Checked { by, .. } | Self::Direct { by } => by,
            Self::Unchecked | Self::NoRemote => &[],
        }
    }

    /// A reading of the remote that had nothing it could not observe.
    #[must_use]
    pub const fn checked(by: Vec<PathBuf>) -> Self {
        Self::Checked { by, unobserved: Vec::new() }
    }

    /// Which case this is, for a home with these remotes and this reading of them.
    #[must_use]
    pub fn of(remotes: &[String], found: &Elsewhere) -> Self {
        if remotes.is_empty() {
            return Self::NoRemote;
        }
        if found.witnesses.is_empty() {
            return Self::Unchecked;
        }
        if found.direct {
            return Self::Direct { by: found.witnesses.clone() };
        }
        Self::Checked { by: found.witnesses.clone(), unobserved: found.unobserved.clone() }
    }
}

impl Finding {
    /// The word this finding is reported under.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Uncommitted { .. } => "uncommitted changes",
            Self::Untracked { .. } => "untracked files",
            Self::Unpushed { witness: Witness::NoRemote | Witness::Direct { .. }, .. } => {
                "commits on no remote"
            }
            Self::Unpushed { .. } => "commits no current reading proves a remote has",
        }
    }

    /// How many things this finding is about.
    #[must_use]
    pub const fn count(&self) -> usize {
        match self {
            Self::Uncommitted { count, .. }
            | Self::Untracked { count, .. }
            | Self::Unpushed { count, .. } => *count,
        }
    }

    /// The commits this finding is about, newest first, and none for a finding that is
    /// about paths.
    #[must_use]
    pub fn commits(&self) -> &[Oid] {
        match self {
            Self::Unpushed { sample, .. } => sample,
            Self::Uncommitted { .. } | Self::Untracked { .. } => &[],
        }
    }

    /// What this machine could say about the remote while it read them, and nothing for
    /// a finding the remote has no opinion on.
    #[must_use]
    pub const fn witness(&self) -> Option<&Witness> {
        match self {
            Self::Unpushed { witness, .. } => Some(witness),
            Self::Uncommitted { .. } | Self::Untracked { .. } => None,
        }
    }

    /// The finding as one line: what it is, how many, and a sample of them.
    #[must_use]
    pub fn describe(&self) -> String {
        let listed = match self {
            Self::Uncommitted { sample, .. } | Self::Untracked { sample, .. } => {
                names(sample.iter().map(|path| path.display().to_string()))
            }
            Self::Unpushed { sample, .. } => {
                names(sample.iter().map(|oid| oid.as_str().chars().take(8).collect()))
            }
        };
        let more = self.count().saturating_sub(SAMPLE);
        let tail = if more == 0 { String::new() } else { format!(" and {more} more") };
        let why = match self {
            Self::Unpushed { witness, .. } => {
                witness.because().map(|clause| format!("; {clause}")).unwrap_or_default()
            }
            _ => String::new(),
        };
        format!("{} ({}): {listed}{tail}{why}", self.label(), self.count())
    }

    /// Every finding as one line, for a message that has to name the reason.
    #[must_use]
    pub fn summarise(findings: &[Self]) -> String {
        names(findings.iter().map(Self::describe))
    }
}

/// What the check found about one home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uniqueness {
    /// The home that was read.
    pub home: PathBuf,
    /// What is only here, in the order the check makes it. Empty means the home holds
    /// nothing that removing it would lose.
    pub findings: Vec<Finding>,
}

impl Uniqueness {
    /// Whether the home holds nothing that exists only here.
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.findings.is_empty()
    }
}

fn names(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<String>>().join(", ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::path::PathBuf;

    use super::{Finding, SAMPLE, Uniqueness, Unobserved, Unread, Witness};
    use crate::git::Oid;

    fn checked(unobserved: Vec<Unobserved>) -> Witness {
        Witness::Checked { by: vec![PathBuf::from("/w/project")], unobserved }
    }

    fn branch(name: &str, reading: Unread) -> Unobserved {
        Unobserved { branch: String::from(name), reading }
    }

    fn sample(count: usize) -> Finding {
        Finding::Untracked {
            count,
            sample: (0..count.min(SAMPLE)).map(|n| PathBuf::from(format!("f{n}"))).collect(),
        }
    }

    #[test]
    fn a_home_with_no_finding_is_clear() {
        let clear = Uniqueness { home: PathBuf::from("/h"), findings: Vec::new() };
        assert!(clear.is_clear());
        assert!(!Uniqueness { home: PathBuf::from("/h"), findings: vec![sample(1)] }.is_clear());
    }

    #[test]
    fn a_long_finding_says_how_many_more_it_did_not_name() {
        let described = sample(SAMPLE + 3).describe();
        assert!(described.starts_with("untracked files (13): f0, f1"), "{described}");
        assert!(described.ends_with("and 3 more"), "{described}");
    }

    #[test]
    fn a_short_finding_names_all_of_it_and_promises_no_more() {
        let described = sample(2).describe();
        assert_eq!(described, "untracked files (2): f0, f1");
    }

    #[test]
    fn a_finding_nothing_checked_does_not_claim_the_remote_has_nothing() {
        let unchecked = unpushed(Witness::Unchecked);
        assert_eq!(unchecked.label(), "commits no current reading proves a remote has");
        let described = unchecked.describe();
        assert!(described.contains("nothing here read the remote to check them"), "{described}");
        assert!(described.contains("Fetch in the project checkout"), "{described}");
    }

    #[test]
    fn a_reading_that_does_not_reach_a_commit_names_the_reading() {
        let checked = unpushed(Witness::checked(vec![PathBuf::from("/w/project")]));
        assert_eq!(checked.label(), "commits no current reading proves a remote has");
        let described = checked.describe();
        assert!(described.contains("/w/project"), "{described}");
        assert!(described.contains("does not reach them"), "{described}");
    }

    #[test]
    fn only_a_read_remote_or_no_remote_earns_the_words_on_no_remote() {
        for witness in [Witness::NoRemote, Witness::Direct { by: vec![PathBuf::from("/w")] }] {
            let finding = unpushed(witness);
            assert_eq!(finding.label(), "commits on no remote");
            assert!(finding.describe().ends_with("abababab"), "{}", finding.describe());
        }
    }

    #[test]
    fn a_reading_older_than_the_home_is_described_as_the_older_one() {
        let older = checked(vec![branch("nodal/worker-import", Unread::Older)]).because().unwrap();
        assert!(older.contains("nodal/worker-import"), "{older}");
        assert!(older.contains("was taken before this home wrote its own record"), "{older}");
        assert!(older.contains("it is the older one"), "{older}");
        assert!(older.contains("fetch in the checkout and read again"), "{older}");
    }

    #[test]
    fn a_reading_that_no_longer_names_the_branch_is_described_as_that_and_not_as_an_older_one() {
        let dropped =
            checked(vec![branch("nodal/worker-import", Unread::Unnamed)]).because().unwrap();
        assert!(dropped.contains("nodal/worker-import"), "{dropped}");
        assert!(dropped.contains("is the later one and does not name"), "{dropped}");
        assert!(dropped.contains("--prune"), "the instruction cannot change the answer: {dropped}");
        assert!(
            !dropped.contains("was taken before this home wrote its own record"),
            "the later reading is described as the older one: {dropped}",
        );
    }

    #[test]
    fn a_reading_with_both_kinds_gives_one_clause_for_each_and_not_one_per_branch() {
        let both = checked(vec![
            branch("nodal/one", Unread::Older),
            branch("nodal/two", Unread::Unnamed),
            branch("nodal/three", Unread::Unnamed),
        ])
        .because()
        .unwrap();
        assert_eq!(both.matches("was taken before").count(), 1, "{both}");
        assert_eq!(both.matches("is the later one").count(), 1, "{both}");
        assert!(both.contains("nodal/two, nodal/three"), "the branches are not listed: {both}");

        let clean = checked(Vec::new()).because().unwrap();
        assert!(clean.ends_with("does not reach them"), "{clean}");
    }

    #[test]
    fn a_branch_written_before_this_field_reads_as_the_older_reading() {
        let read: Vec<Unobserved> = serde_json::from_str(r#"["nodal/worker-import"]"#).unwrap();
        assert_eq!(read, vec![branch("nodal/worker-import", Unread::Older)]);

        let row = r#"[{"branch":"nodal/worker-import","reading":"unnamed"}]"#;
        let read: Vec<Unobserved> = serde_json::from_str(row).unwrap();
        assert_eq!(read, vec![branch("nodal/worker-import", Unread::Unnamed)]);
    }

    #[test]
    fn the_reason_is_a_field_of_the_finding_and_not_only_of_the_sentence() {
        let written = serde_json::to_string(&unpushed(Witness::Unchecked)).unwrap();
        assert!(written.contains("\"witness\":{\"kind\":\"unchecked\"}"), "{written}");
    }

    #[test]
    fn a_finding_written_before_this_field_reads_as_the_strictest_case() {
        let older = r#"{"kind":"unpushed","count":1,"sample":[],"remotes":["origin"]}"#;
        let read: Finding = serde_json::from_str(older).unwrap();
        assert_eq!(read.label(), "commits no current reading proves a remote has");
    }

    fn unpushed(witness: Witness) -> Finding {
        Finding::Unpushed {
            count: 1,
            sample: vec![Oid::parse(&"ab".repeat(20)).unwrap()],
            remotes: vec![String::from("origin")],
            witness,
        }
    }

    #[test]
    fn a_summary_names_every_reason_the_check_gave() {
        let summary = Finding::summarise(&[
            Finding::Uncommitted { count: 1, sample: vec![PathBuf::from("a.rs")] },
            sample(1),
        ]);
        assert!(summary.contains("uncommitted changes (1): a.rs"), "{summary}");
        assert!(summary.contains("untracked files (1): f0"), "{summary}");
    }
}
