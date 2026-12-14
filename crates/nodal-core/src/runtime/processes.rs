//! The process table, read for the variables, the directory and the command a process
//! carries.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::Result;
use crate::model::{Holding, Timestamp};

/// One process, with what a scan keeps about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    /// The process identifier.
    pub pid: u32,
    /// The variables that were kept, by name.
    pub vars: BTreeMap<String, String>,
    /// Its working directory, when this account may read it.
    pub cwd: Option<PathBuf>,
    /// A short form of its command, when the table has one.
    pub command: Option<String>,
    /// The paths it holds in a way that would survive the directory being renamed under
    /// it: a descriptor opened for writing, a writable mapping, or the root it sees.
    pub held: Vec<Held>,
    /// Where it came from, as far as the host will say. Readable for a process this
    /// account may not otherwise read at all, which is the whole reason it is kept.
    pub lineage: Lineage,
    /// What the host refused to show about it, `None` where nothing was refused.
    pub withheld: Option<Withheld>,
}

/// Where a process came from: what started it, and which group it is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lineage {
    /// The process that started it.
    pub parent: Option<u32>,
    /// The process group it is in.
    pub group: Option<u32>,
}

/// One path a process holds, and the hold it has on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// The path, exactly as the host named it.
    pub path: PathBuf,
    /// The hold.
    pub how: How,
}

impl Held {
    /// One hold on one path.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, how: How) -> Self {
        Self { path: path.into(), how }
    }

    /// The hold and the path, in the words a refusal prints.
    #[must_use]
    pub fn describe(&self) -> String {
        format!("{} {}", self.how.label(), self.path.display())
    }
}

/// How a process holds a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    /// A descriptor opened for writing. The process keeps writing into the inode after
    /// the directory above it is renamed, and never learns that it moved.
    Descriptor,
    /// A shared mapping made writable: the same fact reached through memory rather than
    /// through a descriptor, which is how a memory-mapped database holds its file.
    Mapping,
    /// The root directory the process sees. A process rooted inside the home cannot be
    /// moved out from under at all.
    Root,
}

impl How {
    /// The word a refusal and a report use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Descriptor => "writing",
            Self::Mapping => "mapping",
            Self::Root => "rooted at",
        }
    }
}

/// Which readings of occupancy this host publishes.
pub const OCCUPANCY: &[&str] =
    if cfg!(target_os = "linux") { &["cwd", "fd_write", "mmap_write", "root"] } else { &["cwd"] };

/// What the host refused to show about one process, and so what a reader cannot know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Withheld {
    /// The process belongs to another account — or to this one and running a binary the
    /// kernel marks undumpable, which is what a setuid program becomes. Its variables,
    /// its working directory and what it holds are all refused.
    AnotherAccount,
    /// The process runs a restricted binary. Its working directory and its command are
    /// shown, and its variables are not.
    Restricted,
}

impl Running {
    /// A process known by its variables alone, which is what a test supplies.
    #[must_use]
    pub fn new(pid: u32, vars: BTreeMap<String, String>) -> Self {
        Self {
            pid,
            vars,
            cwd: None,
            command: None,
            held: Vec::new(),
            lineage: Lineage::default(),
            withheld: None,
        }
    }

    /// The same process, standing in `cwd`.
    #[must_use]
    pub fn in_directory(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// The same process, running `command`.
    #[must_use]
    pub fn running(mut self, command: impl Into<String>) -> Self {
        self.command = Some(command.into());
        self
    }

    /// The same process, holding these paths, which is what a test supplies where a
    /// machine would have supplied `/proc`.
    #[must_use]
    pub fn holding(mut self, held: Vec<Held>) -> Self {
        self.held = held;
        self
    }

    /// The same process, with where it came from.
    #[must_use]
    pub const fn from(mut self, lineage: Lineage) -> Self {
        self.lineage = lineage;
        self
    }

    /// The same process, with what the host refused to show about it.
    #[must_use]
    pub const fn withholding(mut self, withheld: Withheld) -> Self {
        self.withheld = Some(withheld);
        self
    }

    /// One variable, when the process carries it.
    #[must_use]
    pub fn var(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }
}

/// Where the process table comes from.
pub trait Processes {
    /// Scan all running processes visible to this account.
    ///
    /// # Errors
    /// [`crate::Error::ProcessScanUnsupported`] or I/O errors.
    fn scan(&self) -> Result<Vec<Running>>;

    /// Check liveness and start times for specific `pids`.
    ///
    /// # Errors
    /// Propagates scan errors.
    fn presences(&self, pids: &[u32]) -> Result<BTreeMap<u32, Presence>> {
        let table = self.scan()?;
        Ok(pids
            .iter()
            .map(|pid| {
                let found = table.iter().any(|running| running.pid == *pid);
                (*pid, if found { Presence::Running { started_at: None } } else { Presence::Gone })
            })
            .collect())
    }
}

/// What the process table says about one identifier somebody wrote down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// No process carries that identifier now.
    Gone,
    /// One does, and this is when it started, where the host says so.
    Running {
        /// When the process started, `None` on a host that does not say.
        started_at: Option<Timestamp>,
    },
}

/// The processes of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct Live;

impl Processes for Live {
    fn scan(&self) -> Result<Vec<Running>> {
        scan_this_host()
    }

    fn presences(&self, pids: &[u32]) -> Result<BTreeMap<u32, Presence>> {
        #[cfg(target_os = "linux")]
        {
            Ok(linux::presences(pids))
        }
        #[cfg(target_os = "macos")]
        {
            macos::presences(pids)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = pids;
            Err(crate::Error::ProcessScanUnsupported { host: std::env::consts::OS })
        }
    }
}

#[cfg(target_os = "linux")]
fn scan_this_host() -> Result<Vec<Running>> {
    linux::scan()
}

#[cfg(target_os = "macos")]
fn scan_this_host() -> Result<Vec<Running>> {
    macos::scan()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn scan_this_host() -> Result<Vec<Running>> {
    Err(crate::Error::ProcessScanUnsupported { host: std::env::consts::OS })
}

/// The process that started `pid`, when this host publishes it.
#[must_use]
pub fn parent_of(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        linux::parent_of(pid)
    }
    #[cfg(target_os = "macos")]
    {
        macos::parent_of(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// This process, named by its identifier and pinned to the instant it started.
#[must_use]
pub fn current_process() -> Holding {
    let pid = std::process::id();
    Holding { pid, started_at: started_at(pid) }
}

/// When the process wearing this identifier now started, from this host's own record.
#[must_use]
pub fn started_at(pid: u32) -> Option<Timestamp> {
    match Live.presences(&[pid]).ok()?.get(&pid) {
        Some(Presence::Running { started_at }) => *started_at,
        Some(Presence::Gone) | None => None,
    }
}

/// The POSIX session this process is in, `None` where the host will not say.
#[must_use]
pub fn current_session() -> Option<u32> {
    // SAFETY: `getsid` reads one number about the calling process and takes no pointer.
    // Zero names this process. A failure answers -1, which the conversion rejects.
    let answered = unsafe { libc::getsid(0) };
    u32::try_from(answered).ok()
}

/// Whether the session `sid` names still holds a process on this host.
#[must_use]
pub fn session_is_live(sid: u32) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        linux::session_is_live(std::path::Path::new(linux::PROC), sid)
    }
    #[cfg(target_os = "macos")]
    {
        macos::session_is_live(sid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = sid;
        None
    }
}

/// The same reading, against a process table a test states instead of this machine's.
///
/// # Errors
/// None. `None` is an answer here and not a failure.
#[cfg(target_os = "linux")]
#[must_use]
pub fn session_is_live_in(table: &std::path::Path, sid: u32) -> Option<bool> {
    linux::session_is_live(table, sid)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::{Held, How, Lineage, Presence, Running, Timestamp, Withheld, command_of, kept};
    use crate::{Error, Result};

    pub(super) const PROC: &str = "/proc";

    const ENVIRON: &str = "environ";

    const CWD: &str = "cwd";

    const CMDLINE: &str = "cmdline";

    pub(super) fn scan() -> Result<Vec<Running>> {
        let directory = Path::new(PROC);
        let entries = std::fs::read_dir(directory).map_err(Error::io(directory))?;
        let mut running = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            if let Some(process) = read(pid, &entry.path()) {
                running.push(process);
            }
        }
        Ok(running)
    }

    fn read(pid: u32, directory: &Path) -> Option<Running> {
        let vars =
            std::fs::read(directory.join(ENVIRON)).map(|blob| kept(&blob)).unwrap_or_default();
        let cwd = std::fs::read_link(directory.join(CWD)).ok();
        let line = std::fs::read(directory.join(CMDLINE)).ok();
        let command = line.as_deref().and_then(command_of);
        if vars.is_empty() && cwd.is_none() {
            let real = line.is_some_and(|line| !line.is_empty());
            if !real {
                return None;
            }
            return Some(Running {
                pid,
                vars,
                cwd,
                command,
                held: Vec::new(),
                lineage: lineage(directory),
                withheld: Some(Withheld::AnotherAccount),
            });
        }
        let held = holds(directory);
        Some(Running { pid, vars, cwd, command, held, lineage: lineage(directory), withheld: None })
    }

    const FD: &str = "fd";

    const FDINFO: &str = "fdinfo";

    const MAPS: &str = "maps";

    const ROOT: &str = "root";

    const FLAGS: &str = "flags:";

    const ACCMODE: u32 = 0o3;

    const RDONLY: u32 = 0o0;

    fn holds(directory: &Path) -> Vec<Held> {
        let mut held = Vec::new();
        held.extend(descriptors(directory));
        held.extend(mappings(directory));
        held.extend(rooted(directory));
        held.sort_by(|left, right| (&left.path, left.how).cmp(&(&right.path, right.how)));
        held.dedup();
        held
    }

    fn descriptors(directory: &Path) -> Vec<Held> {
        let Ok(entries) = std::fs::read_dir(directory.join(FD)) else { return Vec::new() };
        let mut held = Vec::new();
        for entry in entries.flatten() {
            let Ok(path) = std::fs::read_link(entry.path()) else { continue };
            if !path.is_absolute() || unlinked(&path) {
                continue;
            }
            let number = entry.file_name();
            let Ok(record) = std::fs::read_to_string(directory.join(FDINFO).join(number)) else {
                continue;
            };
            if writable(&record) {
                held.push(Held::new(path, How::Descriptor));
            }
        }
        held
    }

    fn writable(record: &str) -> bool {
        record
            .lines()
            .find_map(|line| line.strip_prefix(FLAGS))
            .and_then(|octal| u32::from_str_radix(octal.trim(), 8).ok())
            .is_some_and(|flags| flags & ACCMODE != RDONLY)
    }

    fn mappings(directory: &Path) -> Vec<Held> {
        let Ok(listing) = std::fs::read_to_string(directory.join(MAPS)) else { return Vec::new() };
        let mut held = Vec::new();
        for line in listing.lines() {
            let Some(perms) = line.split_whitespace().nth(1) else { continue };
            if !(perms.contains('w') && perms.contains('s')) {
                continue;
            }
            let Some(path) = mapped_path(line) else { continue };
            held.push(Held::new(path, How::Mapping));
        }
        held
    }

    const DELETED: &str = " (deleted)";

    fn unlinked(path: &Path) -> bool {
        path.to_str().is_some_and(|name| name.ends_with(DELETED))
    }

    const BEFORE_THE_PATH: usize = 5;

    fn mapped_path(line: &str) -> Option<&str> {
        let mut rest = line.trim_start();
        for _ in 0..BEFORE_THE_PATH {
            let field = rest.find(char::is_whitespace)?;
            rest = rest[field..].trim_start();
        }
        (rest.starts_with('/') && !rest.ends_with(DELETED)).then_some(rest)
    }

    fn rooted(directory: &Path) -> Vec<Held> {
        std::fs::read_link(directory.join(ROOT))
            .ok()
            .filter(|root| root != Path::new("/"))
            .map(|root| vec![Held::new(root, How::Root)])
            .unwrap_or_default()
    }

    const STAT: &str = "stat";

    const PPID: usize = 1;

    fn stat_field<T: std::str::FromStr>(record: &str, nth: usize) -> Option<T> {
        record.rsplit_once(')')?.1.split_whitespace().nth(nth)?.parse().ok()
    }

    pub(super) fn parent_of(pid: u32) -> Option<u32> {
        let record =
            std::fs::read_to_string(Path::new(PROC).join(pid.to_string()).join(STAT)).ok()?;
        stat_field(&record, PPID)
    }

    const PGRP: usize = 2;

    fn lineage(directory: &Path) -> Lineage {
        let Ok(record) = std::fs::read_to_string(directory.join(STAT)) else {
            return Lineage::default();
        };
        Lineage { parent: stat_field(&record, PPID), group: stat_field(&record, PGRP) }
    }

    const SESSION: usize = 3;

    pub(super) fn session_is_live(table: &Path, sid: u32) -> Option<bool> {
        let entries = std::fs::read_dir(table).ok()?;
        let mut hidden = false;
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            match session_of(table, pid) {
                Said::Session(found) if found == sid => return Some(true),
                Said::Session(_) | Said::Gone => {}
                Said::Hidden => hidden = true,
            }
        }
        (!hidden).then_some(false)
    }

    enum Said {
        /// The process is in this session.
        Session(u32),
        /// There is no such process any more, which is an answer.
        Gone,
        /// This account may not read it, or its record did not parse, so nothing is
        /// said about it. `hidepid` and another account's process both land here.
        Hidden,
    }

    fn session_of(table: &Path, pid: u32) -> Said {
        match std::fs::read_to_string(table.join(pid.to_string()).join(STAT)) {
            Ok(record) => stat_field(&record, SESSION).map_or(Said::Hidden, Said::Session),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Said::Gone,
            Err(_) => Said::Hidden,
        }
    }

    const STARTTIME: usize = 19;

    const BTIME: &str = "btime ";

    pub(super) fn presences(pids: &[u32]) -> BTreeMap<u32, Presence> {
        let clock = Clock::of_this_host();
        pids.iter()
            .map(|pid| {
                let directory = Path::new(PROC).join(pid.to_string());
                if !directory.is_dir() {
                    return (*pid, Presence::Gone);
                }
                (*pid, Presence::Running { started_at: clock.started(&directory) })
            })
            .collect()
    }

    struct Clock {
        /// When this machine booted, in seconds since the epoch.
        booted_at: Option<i64>,
        /// How many of the kernel's ticks make one second.
        ticks: i64,
    }

    impl Clock {
        fn of_this_host() -> Self {
            Self { booted_at: booted_at(), ticks: ticks_per_second() }
        }

        fn started(&self, directory: &Path) -> Option<Timestamp> {
            let booted_at = self.booted_at?;
            let record = std::fs::read_to_string(directory.join(STAT)).ok()?;
            let ticks: i64 = stat_field(&record, STARTTIME)?;
            Timestamp::from_unix_seconds(booted_at.checked_add(ticks / self.ticks)?).ok()
        }
    }

    fn booted_at() -> Option<i64> {
        let record = std::fs::read_to_string(Path::new(PROC).join("stat")).ok()?;
        record.lines().find_map(|line| line.strip_prefix(BTIME))?.trim().parse().ok()
    }

    fn ticks_per_second() -> i64 {
        // SAFETY: `sysconf` reads one configured value and takes no pointer. A name the
        // host does not know answers -1, which the floor below turns into 1.
        let answered = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        answered.max(1)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::BTreeMap;
    use std::ffi::{CStr, OsStr, c_int};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::PathBuf;

    use super::{Lineage, Presence, Running, Timestamp, Withheld, command_of, kept};
    use crate::{Error, Result};

    unsafe extern "C" {
        fn csops(pid: libc::pid_t, ops: u32, useraddr: *mut libc::c_void, size: usize) -> c_int;
    }

    const CS_OPS_STATUS: u32 = 0;

    const CS_RESTRICT: u32 = 0x800;

    const SLACK: usize = 64;

    pub(super) fn scan() -> Result<Vec<Running>> {
        let mut buffer = vec![0_u8; argument_limit()?];
        Ok(pids()?.into_iter().filter_map(|pid| read(pid, &mut buffer)).collect())
    }

    fn read(pid: libc::pid_t, buffer: &mut [u8]) -> Option<Running> {
        let pid_number = u32::try_from(pid).ok()?;
        let cwd = match directory(pid) {
            Ok(cwd) => cwd,
            Err(Unanswered::AnotherAccount) => {
                let hidden = Running::new(pid_number, BTreeMap::new()).from(lineage(pid));
                return Some(hidden.withholding(Withheld::AnotherAccount));
            }
            Err(Unanswered::Gone) => return None,
        };
        let (command, environ) = arguments(pid, buffer).unwrap_or((None, &[]));
        let restricted = is_restricted(pid);
        let vars = if restricted { BTreeMap::new() } else { kept(environ) };
        if vars.is_empty() && cwd.is_none() && !restricted {
            return None;
        }
        Some(Running {
            pid: pid_number,
            vars,
            cwd,
            command,
            held: Vec::new(),
            lineage: lineage(pid),
            withheld: restricted.then_some(Withheld::Restricted),
        })
    }

    enum Unanswered {
        /// The process belongs to another account.
        AnotherAccount,
        /// The process ended, or it has no working directory to give.
        Gone,
    }

    fn pids() -> Result<Vec<libc::pid_t>> {
        // SAFETY: a null buffer of size zero asks for the count alone, and nothing is
        // written.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let count = usize::try_from(count).map_err(|_| failed("proc_listallpids"))?;
        let mut pids: Vec<libc::pid_t> = vec![0; count + SLACK];
        let bytes = c_int::try_from(std::mem::size_of_val(pids.as_slice()))
            .map_err(|_| failed("proc_listallpids"))?;
        // SAFETY: `pids` is `bytes` bytes of `pid_t`, and the kernel writes at most that
        // many. The answer is how many identifiers it wrote.
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let listed = usize::try_from(listed).map_err(|_| failed("proc_listallpids"))?;
        pids.truncate(listed);
        pids.retain(|pid| *pid > 0);
        Ok(pids)
    }

    fn directory(pid: libc::pid_t) -> std::result::Result<Option<PathBuf>, Unanswered> {
        // SAFETY: `proc_vnodepathinfo` is plain integers and byte arrays, so all zeroes is
        // a valid value of it.
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_vnodepathinfo>();
        // SAFETY: `info` is `size` bytes, and the kernel writes at most that many. The
        // answer is the number of bytes written, or zero with `errno` set.
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&raw mut info).cast(),
                c_int::try_from(size).unwrap_or(0),
            )
        };
        if usize::try_from(written).ok() != Some(size) {
            let refused = std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            return Err(if refused { Unanswered::AnotherAccount } else { Unanswered::Gone });
        }
        // SAFETY: the path is `[[c_char; 32]; 32]`, which is 1024 bytes in one block. The
        // kernel ends it with a zero byte, and `from_bytes_until_nul` stops at the first
        // one or refuses a block that has none.
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast(), 32 * 32) };
        let path = CStr::from_bytes_until_nul(bytes).map(CStr::to_bytes).unwrap_or_default();
        Ok((!path.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(path))))
    }

    fn argument_limit() -> Result<usize> {
        let mut limit: c_int = 0;
        let mut size = size_of::<c_int>();
        let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
        // SAFETY: `limit` is `size` bytes, the kernel writes one `c_int` into it, and no
        // new value is set.
        let answered = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                2,
                (&raw mut limit).cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if answered != 0 {
            return Err(failed("kern.argmax"));
        }
        usize::try_from(limit).map_err(|_| failed("kern.argmax"))
    }

    fn arguments(pid: libc::pid_t, buffer: &mut [u8]) -> Option<(Option<String>, &[u8])> {
        let mut size = buffer.len();
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: `buffer` is `size` bytes, the kernel writes at most that many and sets
        // `size` to the count, and no new value is set.
        let answered = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if answered != 0 {
            return None;
        }
        let (argv, environ) = super::split_procargs(buffer.get(..size)?)?;
        Some((command_of(argv), environ))
    }

    fn is_restricted(pid: libc::pid_t) -> bool {
        let mut flags: u32 = 0;
        // SAFETY: `flags` is four bytes, `CS_OPS_STATUS` writes one `u32`, and the size
        // passed is the size of `flags`.
        let answered =
            unsafe { csops(pid, CS_OPS_STATUS, (&raw mut flags).cast(), size_of::<u32>()) };
        answered == 0 && flags & CS_RESTRICT != 0
    }

    pub(super) fn presences(pids: &[u32]) -> Result<BTreeMap<u32, Presence>> {
        pids.iter().map(|pid| Ok((*pid, presence(*pid)?))).collect()
    }

    fn presence(pid: u32) -> Result<Presence> {
        let Ok(number) = libc::pid_t::try_from(pid) else { return Ok(Presence::Gone) };
        match bsd_info(number) {
            Ok(info) => Ok(Presence::Running {
                started_at: i64::try_from(info.pbi_start_tvsec)
                    .ok()
                    .and_then(|seconds| Timestamp::from_unix_seconds(seconds).ok()),
            }),
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(Presence::Gone),
            Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
                Ok(Presence::Running { started_at: None })
            }
            Err(source) => Err(Error::Io { path: PathBuf::from("proc_pidinfo"), source }),
        }
    }

    fn bsd_info(pid: libc::pid_t) -> std::io::Result<libc::proc_bsdinfo> {
        // SAFETY: `proc_bsdinfo` is plain integers and byte arrays, so all zeroes is a
        // valid value of it.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>();
        // SAFETY: `info` is `size` bytes, and the kernel writes at most that many. The
        // answer is the number of bytes written, or zero with `errno` set.
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut info).cast(),
                c_int::try_from(size).unwrap_or(0),
            )
        };
        if usize::try_from(written).ok() == Some(size) {
            return Ok(info);
        }
        let error = std::io::Error::last_os_error();
        Err(if error.raw_os_error() == Some(0) {
            std::io::Error::from_raw_os_error(libc::ESRCH)
        } else {
            error
        })
    }

    pub(super) fn parent_of(pid: u32) -> Option<u32> {
        short_info(libc::pid_t::try_from(pid).ok()?).map(|info| info.pbsi_ppid)
    }

    fn short_info(pid: libc::pid_t) -> Option<libc::proc_bsdshortinfo> {
        // SAFETY: `proc_bsdshortinfo` is plain integers and byte arrays, so all zeroes is
        // a valid value of it.
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdshortinfo>();
        // SAFETY: `info` is `size` bytes, and the kernel writes at most that many.
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                (&raw mut info).cast(),
                c_int::try_from(size).ok()?,
            )
        };
        (usize::try_from(written).ok() == Some(size)).then_some(info)
    }

    fn lineage(pid: libc::pid_t) -> Lineage {
        let short = short_info(pid);
        Lineage {
            parent: short.map(|info| info.pbsi_ppid),
            group: short.map(|info| info.pbsi_pgid),
        }
    }

    pub(super) fn session_is_live(sid: u32) -> Option<bool> {
        let sid = libc::pid_t::try_from(sid).ok()?;
        let mut hidden = false;
        for pid in pids().ok()? {
            // SAFETY: `getsid` takes one integer and no pointer. A failure answers -1
            // with `errno` set.
            let found = unsafe { libc::getsid(pid) };
            if found == sid {
                return Some(true);
            }
            let ended = std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            hidden |= found < 0 && !ended;
        }
        (!hidden).then_some(false)
    }

    fn failed(call: &str) -> Error {
        Error::Io { path: PathBuf::from(call), source: std::io::Error::last_os_error() }
    }
}

const PREFIX: &str = "NODAL_";

fn is_kept(name: &str) -> bool {
    name.starts_with(PREFIX) || crate::runtime::actor::signal_names().contains(&name)
}

fn kept(environ: &[u8]) -> BTreeMap<String, String> {
    environ
        .split(|byte| *byte == 0)
        .filter_map(|record| std::str::from_utf8(record).ok())
        .filter_map(|record| record.split_once('='))
        .filter(|(name, _)| is_kept(name))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn split_procargs(block: &[u8]) -> Option<(&[u8], &[u8])> {
    let (count, rest) = block.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let path = rest.iter().position(|byte| *byte == 0)?;
    let rest = rest.get(path..)?;
    let rest = rest.get(rest.iter().position(|byte| *byte != 0)?..)?;
    let mut arguments = 0;
    for _ in 0..count {
        arguments += rest.get(arguments..)?.iter().position(|byte| *byte == 0)? + 1;
    }
    let (argv, tail) = rest.split_at_checked(arguments)?;
    let mut variables = 0;
    while let Some(length) =
        tail.get(variables..).and_then(|left| left.iter().position(|b| *b == 0))
    {
        if length == 0 {
            break;
        }
        variables += length + 1;
    }
    Some((argv, tail.get(..variables)?))
}

/// The short command of one NUL-separated command line, or nothing when it holds none.
#[must_use]
pub fn command_of(cmdline: &[u8]) -> Option<String> {
    let mut words = cmdline
        .split(|byte| *byte == 0)
        .filter(|word| !word.is_empty())
        .filter_map(|word| std::str::from_utf8(word).ok());
    let program = program_name(words.next()?);
    if program.is_empty() {
        return None;
    }
    let program = &program[..cut(program, PROGRAM)];
    match words.next().filter(|word| is_plain(word)) {
        Some(argument) => Some(format!("{program} {argument}")),
        None => Some(program.to_owned()),
    }
}

fn program_name(argv0: &str) -> &str {
    argv0.rsplit('/').next().unwrap_or(argv0)
}

fn is_plain(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && word.len() <= WORD
        && word.chars().all(|letter| letter.is_ascii_alphanumeric() || "-._".contains(letter))
}

const WORD: usize = 24;

const PROGRAM: usize = 32;

fn cut(text: &str, limit: usize) -> usize {
    if text.len() <= limit {
        return text.len();
    }
    (0..=limit).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{command_of, kept, split_procargs};

    #[test]
    fn a_scan_keeps_the_nodal_set_and_drops_the_rest() {
        let environ = b"NODAL_ID=01ARZ3NDEKTSV4RRFFQ69G5FAV\0USER=josh\0AWS_SECRET_ACCESS_KEY=x\0";
        let vars = kept(environ);
        assert_eq!(vars.get("NODAL_ID").map(String::as_str), Some("01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert_eq!(vars.get("USER").map(String::as_str), Some("josh"));
        assert!(
            !vars.contains_key("AWS_SECRET_ACCESS_KEY"),
            "a scan kept a value it was not asked for"
        );
    }

    fn procargs(count: i32, path: &str, records: &[&str]) -> Vec<u8> {
        let mut block = count.to_ne_bytes().to_vec();
        block.extend(path.as_bytes());
        block.extend([0, 0, 0, 0]);
        for record in records {
            block.extend(record.as_bytes());
            block.push(0);
        }
        block
    }

    #[test]
    fn a_procargs_buffer_splits_into_the_command_and_the_variables() {
        let block = procargs(
            2,
            "/usr/local/bin/node",
            &["node", "dev", "NODAL_ID=01ARZ3NDEKTSV4RRFFQ69G5FAV", "", "executable_path=x"],
        );
        let (argv, environ) = split_procargs(&block).unwrap();
        assert_eq!(command_of(argv).as_deref(), Some("node dev"));
        assert_eq!(environ, b"NODAL_ID=01ARZ3NDEKTSV4RRFFQ69G5FAV\0");
        assert!(
            !kept(environ).contains_key("executable_path"),
            "the kernel's own strings are not variables"
        );
    }

    #[test]
    fn a_procargs_buffer_with_zeroed_variables_has_none() {
        let block = procargs(1, "/bin/zsh", &["-zsh", "", ""]);
        let (argv, environ) = split_procargs(&block).unwrap();
        assert_eq!(command_of(argv).as_deref(), Some("-zsh"));
        assert_eq!(environ, [] as [u8; 0]);
    }

    #[test]
    fn a_procargs_buffer_that_is_cut_short_gives_nothing() {
        assert_eq!(split_procargs(b"\x02\0"), None);
        assert_eq!(split_procargs(&procargs(3, "/bin/sleep", &["sleep", "1"])), None);
        assert_eq!(split_procargs(&(-1_i32).to_ne_bytes()), None);
    }

    #[test]
    fn a_record_that_is_not_text_is_skipped_rather_than_failing() {
        assert!(kept(b"\xff\xfe=x\0").is_empty());
    }

    #[test]
    fn a_command_is_the_program_and_its_subcommand() {
        assert_eq!(command_of(b"/usr/bin/node\0dev\0").as_deref(), Some("node dev"));
        assert_eq!(command_of(b"pnpm\0test\0").as_deref(), Some("pnpm test"));
        assert_eq!(command_of(b"sleep\0").as_deref(), Some("sleep"));
    }

    #[test]
    fn a_word_that_could_carry_a_value_is_left_out() {
        assert_eq!(
            command_of(b"psql\0postgres://user:s3cret@localhost/db\0").as_deref(),
            Some("psql"),
        );
        assert_eq!(command_of(b"env\0TOKEN=s3cret\0").as_deref(), Some("env"));
        assert_eq!(command_of(b"node\0--inspect\0").as_deref(), Some("node"));
        assert_eq!(command_of(b"cat\0/home/j/.nodal/secrets.env\0").as_deref(), Some("cat"));
    }

    #[test]
    fn a_program_name_no_machine_should_have_is_cut_to_a_column() {
        let mut line = b"/usr/bin/".to_vec();
        line.extend(std::iter::repeat_n(b'a', 4_000));
        line.push(0);
        let command = command_of(&line).unwrap();
        assert_eq!(command.len(), 32);
    }

    #[test]
    fn a_program_name_that_is_cut_stays_text() {
        let mut line = "/usr/bin/".as_bytes().to_vec();
        line.extend("é".repeat(40).as_bytes());
        line.push(0);
        assert!(command_of(&line).is_some());
    }

    #[test]
    fn a_command_line_with_nothing_in_it_is_no_command() {
        assert_eq!(command_of(b""), None);
        assert_eq!(command_of(b"\0\0"), None);
        assert_eq!(command_of(b"/\0"), None);
    }
}
