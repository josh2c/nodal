//! Whether Nodal shares file blocks under the state root, asked once and then read.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{nearest, probe_sharing, sharing_backend};
use crate::model::Timestamp;

/// The record's name, beside the registry in the state root.
pub const FILE_NAME: &str = "sharing.json";

#[cfg(target_os = "linux")]
const FIX: &str = "move the state root to btrfs, to XFS formatted with reflink \
                   (mkfs.xfs -m reflink=1), or to bcachefs.";
#[cfg(target_os = "macos")]
const FIX: &str = "move the state root to a volume in an APFS container.";
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const FIX: &str = "no backend in this build shares blocks on this platform.";

const WINDOWS_DISK: [&str; 2] = ["9p", "drvfs"];

const WINDOWS: &str = "this is a Windows disk mounted into Linux; put the state root on a Linux \
                       disk, not under /mnt.";

const REPROBE: &str = "run nodal init --reprobe to ask again.";

/// Whether Nodal shares blocks, in the three values the question really has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Shares {
    /// A clone was tried in the state root and it shared blocks.
    Yes,
    /// A clone was tried in the state root and the filesystem refused to share blocks.
    No,
    /// The question could not be put. The probe's own write failed, so the filesystem
    /// said nothing about sharing at all.
    CouldNotAsk {
        /// The number the operating system gave, and `None` where the failure did not
        /// come from a system call.
        errno: Option<i32>,
        /// The same failure in words.
        why: String,
    },
}

impl Shares {
    /// The answer a failed probe gives: what went wrong, kept as a number and a line.
    #[must_use]
    pub fn could_not_ask(error: &std::io::Error) -> Self {
        Self::CouldNotAsk { errno: error.raw_os_error(), why: error.to_string() }
    }

    /// One word for a log line and a message. Never "false": the third value exists
    /// because "no" is a claim about a filesystem that a failed write cannot make.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
            Self::CouldNotAsk { .. } => "could-not-ask",
        }
    }
}

/// What the state root is, and whether Nodal shares blocks there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sharing {
    /// The state root the answer is about.
    pub root: PathBuf,
    /// What the filesystem holding that path is called, and `null` where this build
    /// cannot name it. A name is for a person to read; it decides nothing.
    pub filesystem: Option<String>,
    /// Whether Nodal shares blocks between files there.
    pub shares: Shares,
    /// When the question was put. A record is a reading of one moment, and a person
    /// who moved their state root since is entitled to see when it was taken.
    pub probed_at: Timestamp,
    /// The device the state root was on when the question was put. A different device
    /// under the same path is a different filesystem, and is the one thing that re-asks
    /// the question without a person typing anything.
    pub device: Option<u64>,
}

impl Sharing {
    /// The recorded answer for `root`, and `None` where nothing recorded one.
    #[must_use]
    pub fn read(root: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path_in(root)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The recorded answer for `root`, taking it first where there is none to read.
    #[must_use]
    pub fn ensure(root: &Path) -> Self {
        match Self::read(root) {
            Some(record) if record.is_current(root) => record,
            _ => Self::reprobe(root),
        }
    }

    /// Ask the question again and write the answer down, whatever was recorded before.
    /// This is `nodal init --reprobe`, and it is what a person runs after they move
    /// the state root or fix what was stopping the probe.
    #[must_use]
    pub fn reprobe(root: &Path) -> Self {
        drop(std::fs::create_dir_all(root));
        let record = Self::probe(root);
        record.write();
        record
    }

    fn is_current(&self, root: &Path) -> bool {
        self.root == root && self.device.is_some() && self.device == device_of(root)
    }

    /// Ask the filesystem under `root` the materializer's own question, by trying it.
    #[must_use]
    pub fn probe(root: &Path) -> Self {
        let taken = |filesystem, shares, device| Self {
            root: root.to_path_buf(),
            filesystem,
            shares,
            probed_at: Timestamp::now(),
            device,
        };
        let Some(existing) = nearest(root) else {
            return taken(None, Shares::could_not_ask(&missing()), None);
        };
        let device = device_of(existing);
        let Some(backend) = sharing_backend() else {
            return taken(None, Shares::No, device);
        };
        tracing::debug!(
            root = %root.display(),
            asked = %existing.display(),
            backend = backend.name(),
            "the nearest existing ancestor of the state root answers for it"
        );
        let filesystem = backend.filesystem(existing);
        let shares = probe_sharing(existing, |source, to| backend.clone_probe(source, to));
        taken(filesystem, shares, device)
    }

    fn write(&self) {
        let Ok(text) = serde_json::to_string_pretty(self) else { return };
        drop(crate::context::atomic::write(&path_in(&self.root), &text));
    }

    /// The fact, as one line, in whichever of the three cases this machine is in.
    /// `nodal doctor` prints this, so that a person can see which case they are in.
    #[must_use]
    pub fn fact(&self) -> String {
        let (root, filesystem) = (self.root.display(), self.names());
        match &self.shares {
            Shares::Yes => format!(
                "{root} {filesystem}. nodal shares blocks here, so a unit home costs almost no \
                 disk."
            ),
            Shares::No => format!(
                "{root} {filesystem}. nodal does not share blocks here, so each unit home is a \
                 full copy."
            ),
            Shares::CouldNotAsk { errno, why } => format!(
                "{root} {filesystem}. nodal could not ask whether it shares blocks here: {why}{}. \
                 until it can, each unit home is a full copy.",
                errno.map(|number| format!(" (errno {number})")).unwrap_or_default()
            ),
        }
    }

    /// The fact and the fix, as one line, and `None` where there is nothing to fix.
    /// `nodal init` prints this once, at the moment a person sets a project up.
    #[must_use]
    pub fn advice(&self) -> Option<String> {
        let fix = match &self.shares {
            Shares::Yes => return None,
            Shares::No if self.on_a_windows_disk() => WINDOWS,
            Shares::No => FIX,
            Shares::CouldNotAsk { .. } => REPROBE,
        };
        Some(format!("{} {fix}", self.fact()))
    }

    fn names(&self) -> String {
        self.filesystem.as_ref().map_or_else(
            || String::from("is on a filesystem nodal cannot name"),
            |name| format!("is on {name}"),
        )
    }

    fn on_a_windows_disk(&self) -> bool {
        self.filesystem.as_ref().is_some_and(|name| WINDOWS_DISK.contains(&name.as_str()))
    }
}

/// Where the record lives: beside the registry, in the state root.
#[must_use]
pub fn path_in(root: &Path) -> PathBuf {
    root.join(FILE_NAME)
}

/// The line for a state root nothing has recorded an answer for.
#[must_use]
pub fn unrecorded(root: &Path) -> String {
    format!(
        "{root} — nodal has not recorded whether it shares blocks here. {REPROBE}",
        root = root.display()
    )
}

fn missing() -> std::io::Error {
    std::io::Error::from_raw_os_error(libc::ENOENT)
}

#[cfg(unix)]
fn device_of(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;

    std::fs::metadata(path).ok().map(|metadata| metadata.dev())
}

#[cfg(not(unix))]
fn device_of(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail by panicking")]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Shares, Sharing, path_in, unrecorded};
    use crate::model::Timestamp;

    fn answer(shares: bool) -> Sharing {
        record(
            if shares { Shares::Yes } else { Shares::No },
            Some(String::from(if shares { "btrfs" } else { "ext4" })),
        )
    }

    fn record(shares: Shares, filesystem: Option<String>) -> Sharing {
        Sharing {
            root: PathBuf::from("/home/j/.nodal"),
            filesystem,
            shares,
            probed_at: Timestamp::now(),
            device: Some(66),
        }
    }

    fn refused() -> Shares {
        Shares::could_not_ask(&std::io::Error::from_raw_os_error(libc::EROFS))
    }

    #[test]
    fn init_says_nothing_when_nodal_shares_blocks() {
        assert_eq!(answer(true).advice(), None);
        assert!(answer(true).fact().contains("nodal shares blocks here"));
    }

    #[test]
    fn init_names_the_filesystem_and_the_fix_when_nodal_does_not_share_blocks() {
        let line = answer(false).advice().expect("a line about a state root that copies");
        assert!(line.contains("/home/j/.nodal"), "{line}");
        assert!(line.contains("ext4"), "{line}");
        assert!(line.contains("full copy"), "{line}");
        assert_eq!(line.lines().count(), 1, "one line: {line}");
    }

    #[test]
    fn the_fix_names_the_backends_this_build_has() {
        let line = answer(false).advice().expect("a line about a state root that copies");
        if cfg!(target_os = "linux") {
            assert!(line.contains("btrfs"), "{line}");
            assert!(line.contains("bcachefs"), "{line}");
            assert!(line.contains("mkfs.xfs -m reflink=1"), "{line}");
            assert!(!line.contains("APFS"), "{line}");
        } else if cfg!(target_os = "macos") {
            assert!(line.contains("APFS"), "{line}");
            assert!(!line.contains("btrfs"), "{line}");
        }
    }

    #[test]
    fn a_windows_disk_is_named_as_one_on_any_host() {
        for name in ["9p", "drvfs"] {
            let line = record(Shares::No, Some(String::from(name)))
                .advice()
                .expect("a line about a state root that copies");
            assert!(line.contains("Windows disk mounted into Linux"), "{line}");
            assert!(!line.contains("mkfs.xfs"), "{line}");
        }
    }

    #[test]
    fn an_ordinary_filesystem_reads_no_windows_sentence() {
        let line = answer(false).advice().expect("a line about a state root that copies");
        assert!(!line.contains("Windows"), "{line}");
    }

    #[test]
    fn a_state_root_that_could_not_be_asked_is_not_a_filesystem_that_cannot_share() {
        let unasked = record(refused(), Some(String::from("btrfs")));
        let fact = unasked.fact();
        assert!(fact.contains("could not ask"), "{fact}");
        assert!(fact.contains(&format!("errno {}", libc::EROFS)), "{fact}");
        assert!(!fact.contains("does not share blocks"), "{fact}");
        let line = unasked.advice().expect("a line about a state root nobody could ask");
        assert!(line.contains("--reprobe"), "{line}");
    }

    #[test]
    fn an_unnamed_filesystem_is_reported_as_unnamed() {
        let fact = record(Shares::No, None).fact();
        assert!(fact.contains("a filesystem nodal cannot name"), "{fact}");
        assert!(fact.contains("nodal does not share blocks here"), "{fact}");
        assert!(!fact.contains("unknown filesystem cannot"), "{fact}");
    }

    #[test]
    fn a_record_is_json_a_person_can_read() {
        let json = serde_json::to_string(&record(Shares::No, None)).expect("a serialisable answer");
        assert!(json.contains(r#""filesystem":null"#), "{json}");
        assert!(json.contains(r#""shares":"no""#), "{json}");
        let unasked =
            serde_json::to_string(&record(refused(), None)).expect("a serialisable answer");
        assert!(unasked.contains(r#""could-not-ask""#), "{unasked}");
    }

    #[test]
    fn a_record_survives_being_written_and_read() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let taken = Sharing::ensure(directory.path());
        assert!(path_in(directory.path()).is_file(), "the record was not written");
        assert_eq!(Sharing::read(directory.path()), Some(taken));
    }

    #[test]
    fn a_second_reader_reads_the_record_rather_than_asking_again() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let first = Sharing::ensure(directory.path());
        let again = Sharing::ensure(directory.path());
        assert_eq!(first.probed_at, again.probed_at, "the question was put twice");
    }

    #[test]
    fn a_device_that_changed_forces_the_question_again() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let first = Sharing::ensure(directory.path());
        let mut moved = first.clone();
        moved.device = Some(first.device.unwrap_or_default().wrapping_add(1));
        moved.write();
        let again = Sharing::ensure(directory.path());
        assert_eq!(again.device, first.device, "the record was not taken again");
        assert!(again.probed_at >= first.probed_at);
    }

    #[test]
    fn a_state_root_that_cannot_be_written_in_could_not_be_asked() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let root = directory.path().join("read-only");
        std::fs::create_dir(&root).expect("a directory");
        read_only(&root);
        let taken = Sharing::probe(&root);
        writable(&root);
        assert!(
            matches!(taken.shares, Shares::CouldNotAsk { .. }),
            "a read-only state root answered {:?}",
            taken.shares
        );
        assert!(taken.fact().contains("could not ask"), "{}", taken.fact());
    }

    #[test]
    fn a_state_root_with_no_record_is_reported_as_unrecorded() {
        let line = unrecorded(Path::new("/home/j/.nodal"));
        assert!(line.contains("/home/j/.nodal"), "{line}");
        assert!(line.contains("has not recorded"), "{line}");
        assert!(line.contains("--reprobe"), "{line}");
        assert!(!line.contains("full copy"), "{line}");
    }

    fn read_only(path: &Path) {
        set_mode(path, 0o500);
    }

    fn writable(path: &Path) {
        set_mode(path, 0o700);
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;

        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .expect("a directory whose permissions can be set");
    }

    #[cfg(not(unix))]
    fn set_mode(_path: &Path, _mode: u32) {}
}
