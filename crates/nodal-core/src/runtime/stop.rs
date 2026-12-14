//! Stopping what a unit is running: ask first, insist afterwards, and say what is left.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// How long a target is given to stop after one signal, before the next one is sent.
pub const GRACE: Duration = Duration::from_secs(5);

/// How often the wait looks to see whether a target has gone.
pub const POLL: Duration = Duration::from_millis(50);

const RESERVED: [u32; 2] = [0, 1];

/// One of the three signals this module sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    /// Interrupt it, which is what a person pressing `Ctrl-C` sends.
    Interrupt,
    /// Ask the process to stop, which it may handle.
    Terminate,
    /// Make it stop, which it may not.
    Kill,
}

/// The three signals in the order they are sent. A target that goes on one rung is
/// never sent the next.
pub const LADDER: [Signal; 3] = [Signal::Interrupt, Signal::Terminate, Signal::Kill];

/// What a signal is sent to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// One process, by identifier.
    Process(u32),
    /// Every process of one group, by group identifier. This is what a tether is.
    Group(u32),
}

impl Target {
    /// Whether this is a whole process group.
    #[must_use]
    pub const fn is_group(&self) -> bool {
        matches!(self, Self::Group(_))
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Process(pid) => write!(out, "process {pid}"),
            Self::Group(pgid) => write!(out, "group {pgid}"),
        }
    }
}

/// Where a signal goes. One implementation for a machine, one for a test.
pub trait Signals {
    /// Send `signal` to `target`; returns `false` if unreachable.
    fn send(&self, target: Target, signal: Signal) -> bool;

    /// Return whether `target` still has a live process.
    fn alive(&self, target: Target) -> bool;

    /// Sleep for `period` between liveness polls.
    fn wait(&self, period: Duration) {
        std::thread::sleep(period);
    }
}

/// The processes of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct Live;

/// What one stop did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    /// Targets that stopped when they were asked, on `SIGINT` or on `SIGTERM`.
    pub asked: Vec<Target>,
    /// Targets that had to be made to stop.
    pub killed: Vec<Target>,
    /// Targets that were still there after every signal.
    pub left: Vec<Target>,
    /// Targets that were never signalled because they are this operation's own.
    pub spared: Vec<Target>,
}

impl Stopped {
    /// How many targets are no longer running because of this.
    #[must_use]
    pub fn count(&self) -> usize {
        self.asked.len() + self.killed.len()
    }

    /// How many of those were whole process groups.
    #[must_use]
    pub fn groups(&self) -> usize {
        self.asked.iter().chain(self.killed.iter()).filter(|target| target.is_group()).count()
    }

    /// How many of those were single processes.
    #[must_use]
    pub fn processes(&self) -> usize {
        self.count() - self.groups()
    }

    /// Whether anything is still running.
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.left.is_empty()
    }
}

/// Stop every target in `targets`, and report what became of each.
#[must_use]
pub fn processes(signals: &dyn Signals, targets: &[Target], grace: Duration) -> Stopped {
    let mut stopped = Stopped::default();
    let mut standing = Vec::new();
    for target in targets.iter().copied() {
        if standing.contains(&target) || stopped.spared.contains(&target) {
            continue;
        }
        if is_spared(target) {
            stopped.spared.push(target);
        } else {
            standing.push(target);
        }
    }
    let mut reached: Vec<(Target, Signal)> = Vec::new();
    for signal in LADDER {
        if standing.is_empty() {
            break;
        }
        let period = if signal == Signal::Kill { POLL } else { grace };
        standing = rung(signals, &standing, signal, period, &mut reached);
    }
    account(&mut stopped, &reached, standing);
    stopped
}

fn rung(
    signals: &dyn Signals,
    standing: &[Target],
    signal: Signal,
    period: Duration,
    reached: &mut Vec<(Target, Signal)>,
) -> Vec<Target> {
    let mut sent = Vec::new();
    for target in standing.iter().copied() {
        if !signals.send(target, signal) {
            continue;
        }
        reached.retain(|(seen, _)| *seen != target);
        reached.push((target, signal));
        sent.push(target);
    }
    settle(signals, &sent, period)
}

fn account(stopped: &mut Stopped, reached: &[(Target, Signal)], standing: Vec<Target>) {
    for (target, signal) in reached.iter().copied() {
        if standing.contains(&target) {
            continue;
        }
        if signal == Signal::Kill {
            stopped.killed.push(target);
        } else {
            stopped.asked.push(target);
        }
    }
    stopped.left = standing;
}

fn settle(signals: &dyn Signals, sent: &[Target], period: Duration) -> Vec<Target> {
    let deadline = Instant::now() + period;
    loop {
        let alive: Vec<Target> =
            sent.iter().copied().filter(|target| signals.alive(*target)).collect();
        if alive.is_empty() || Instant::now() >= deadline {
            return alive;
        }
        signals.wait(POLL);
    }
}

/// Whether this target is one no signal is ever sent to.
#[must_use]
pub fn is_spared(target: Target) -> bool {
    match target {
        Target::Process(pid) => RESERVED.contains(&pid) || spared().contains(&pid),
        Target::Group(pgid) => RESERVED.contains(&pgid) || spared_groups().contains(&pgid),
    }
}

/// The processes this operation will not signal: itself, and whatever started it.
#[must_use]
pub fn spared() -> Vec<u32> {
    vec![std::process::id(), parent_id()]
}

/// The process groups this operation will not signal: the one it is in, and the one
/// whatever started it is in.
#[must_use]
pub fn spared_groups() -> Vec<u32> {
    vec![own_group(), parent_group()]
}

#[cfg(unix)]
fn parent_id() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(not(unix))]
const fn parent_id() -> u32 {
    0
}

/// The process group a process is in, or `None` where this host will not say.
#[cfg(unix)]
#[must_use]
pub fn group_of(pid: u32) -> Option<u32> {
    let pid = i32::try_from(pid).ok()?;
    // SAFETY: `getpgid` takes one integer and no pointer. A process that has gone, and
    // one this account may not ask about, are both a return value of -1 rather than
    // undefined behaviour.
    let group = unsafe { libc::getpgid(pid) };
    u32::try_from(group).ok()
}

/// The same, on a host with no process groups to read.
#[cfg(not(unix))]
#[must_use]
pub const fn group_of(_pid: u32) -> Option<u32> {
    None
}

#[cfg(unix)]
fn own_group() -> u32 {
    // SAFETY: `getpgrp` takes no argument and no pointer, and cannot fail.
    let group = unsafe { libc::getpgrp() };
    u32::try_from(group).unwrap_or(0)
}

#[cfg(unix)]
fn parent_group() -> u32 {
    let Ok(parent) = i32::try_from(parent_id()) else { return 0 };
    // SAFETY: `getpgid` takes one integer and no pointer. A process that has gone is a
    // return value of -1 rather than undefined behaviour.
    let group = unsafe { libc::getpgid(parent) };
    u32::try_from(group).unwrap_or(0)
}

#[cfg(not(unix))]
const fn own_group() -> u32 {
    0
}

#[cfg(not(unix))]
const fn parent_group() -> u32 {
    0
}

#[cfg(unix)]
fn addressed(target: Target) -> Option<i32> {
    match target {
        Target::Process(pid) => i32::try_from(pid).ok(),
        Target::Group(pgid) => i32::try_from(pgid).ok().and_then(i32::checked_neg),
    }
}

#[cfg(target_os = "linux")]
fn proc_state_and_pgrp(stat: &str) -> Option<(char, u32)> {
    let rest = stat.rsplit_once(')')?.1.trim_start();
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let _ppid = fields.next()?;
    let pgrp = fields.next()?.parse().ok()?;
    Some((state, pgrp))
}

#[cfg(target_os = "linux")]
fn linux_pid_alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    proc_state_and_pgrp(&stat).is_some_and(|(state, _)| !matches!(state, 'Z' | 'X'))
}

#[cfg(target_os = "linux")]
fn linux_group_alive(pgid: u32) -> bool {
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pgid}/stat"))
        && let Some((state, pgrp)) = proc_state_and_pgrp(&stat)
        && pgrp == pgid
        && !matches!(state, 'Z' | 'X')
    {
        return true;
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(text) = name.to_str() else { return false };
        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            return false;
        };
        proc_state_and_pgrp(&stat)
            .is_some_and(|(state, pgrp)| pgrp == pgid && !matches!(state, 'Z' | 'X'))
    })
}

#[cfg(unix)]
impl Signals for Live {
    fn send(&self, target: Target, signal: Signal) -> bool {
        let Some(addressee) = addressed(target) else { return false };
        let number = match signal {
            Signal::Interrupt => libc::SIGINT,
            Signal::Terminate => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        // SAFETY: `kill` takes two integers and no pointer. A target this account may
        // not signal, or that has already gone, is a return value rather than undefined
        // behaviour.
        unsafe { libc::kill(addressee, number) == 0 }
    }

    fn alive(&self, target: Target) -> bool {
        let Some(addressee) = addressed(target) else { return false };
        // SAFETY: as above; signal zero delivers nothing and only reports existence. For
        // a group it reports whether the group still holds one process.
        if unsafe { libc::kill(addressee, 0) } == 0 {
            #[cfg(target_os = "linux")]
            return match target {
                Target::Process(pid) => linux_pid_alive(pid),
                Target::Group(pgid) => linux_group_alive(pgid),
            };
            #[cfg(not(target_os = "linux"))]
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(not(unix))]
impl Signals for Live {
    fn send(&self, _target: Target, _signal: Signal) -> bool {
        false
    }

    fn alive(&self, _target: Target) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::cell::RefCell;
    use std::time::Duration;

    use super::{Signal, Signals, Target, processes};

    #[derive(Default)]
    struct Fake {
        alive: RefCell<Vec<Target>>,
        /// What each target ignores. Anything not listed stops on any signal.
        ignores: Vec<(Target, Signal)>,
        sent: RefCell<Vec<(Target, Signal)>>,
    }

    impl Signals for Fake {
        fn send(&self, target: Target, signal: Signal) -> bool {
            self.sent.borrow_mut().push((target, signal));
            if !self.alive.borrow().contains(&target) {
                return false;
            }
            if !self.ignores.contains(&(target, signal)) {
                self.alive.borrow_mut().retain(|standing| *standing != target);
            }
            true
        }

        fn alive(&self, target: Target) -> bool {
            self.alive.borrow().contains(&target)
        }

        fn wait(&self, _period: Duration) {}
    }

    fn machine(alive: &[Target], ignores: &[(Target, Signal)]) -> Fake {
        Fake {
            alive: RefCell::new(alive.to_vec()),
            ignores: ignores.to_vec(),
            sent: RefCell::new(Vec::new()),
        }
    }

    fn ladder(fake: &Fake, target: Target) -> Vec<Signal> {
        fake.sent
            .borrow()
            .iter()
            .filter(|(sent, _)| *sent == target)
            .map(|(_, signal)| *signal)
            .collect()
    }

    #[test]
    fn a_process_that_stops_on_the_interrupt_never_sees_the_other_two() {
        let (first, second) = (Target::Process(4_000_041), Target::Process(4_000_042));
        let fake = machine(&[first, second], &[]);
        let stopped = processes(&fake, &[first, second], Duration::ZERO);
        assert_eq!(stopped.asked, [first, second]);
        assert!(stopped.killed.is_empty() && stopped.is_clear());
        assert_eq!(ladder(&fake, first), [Signal::Interrupt]);
        assert_eq!(ladder(&fake, second), [Signal::Interrupt]);
    }

    #[test]
    fn the_ladder_is_climbed_one_rung_at_a_time_and_only_as_far_as_it_has_to_be() {
        let target = Target::Process(4_000_007);
        let fake = machine(&[target], &[(target, Signal::Interrupt)]);
        let stopped = processes(&fake, &[target], Duration::ZERO);
        assert_eq!(stopped.asked, [target], "it stopped when it was asked, on the second rung");
        assert!(stopped.killed.is_empty() && stopped.is_clear());
        assert_eq!(ladder(&fake, target), [Signal::Interrupt, Signal::Terminate]);
    }

    #[test]
    fn a_target_that_honours_nothing_is_killed_and_the_kill_is_the_last_rung() {
        let target = Target::Process(4_000_007);
        let fake = machine(&[target], &[(target, Signal::Interrupt), (target, Signal::Terminate)]);
        let stopped = processes(&fake, &[target], Duration::ZERO);
        assert_eq!(stopped.killed, [target]);
        assert!(stopped.asked.is_empty() && stopped.is_clear());
        assert_eq!(stopped.count(), 1);
        assert_eq!(ladder(&fake, target), [Signal::Interrupt, Signal::Terminate, Signal::Kill]);
    }

    #[test]
    fn a_tether_is_stopped_as_one_group_rather_than_as_the_processes_in_it() {
        let group = Target::Group(4_000_900);
        let fake = machine(&[group], &[]);
        let stopped = processes(&fake, &[group], Duration::ZERO);
        assert_eq!(stopped.asked, [group]);
        assert_eq!(stopped.groups(), 1);
        assert_eq!(stopped.processes(), 0);
        assert_eq!(ladder(&fake, group), [Signal::Interrupt]);
    }

    #[test]
    fn the_targets_are_signalled_in_the_order_they_were_given() {
        let (group, process) = (Target::Group(4_000_900), Target::Process(4_000_041));
        let fake = machine(&[group, process], &[]);
        let _ = processes(&fake, &[group, process], Duration::ZERO);
        let order: Vec<Target> = fake.sent.borrow().iter().map(|(target, _)| *target).collect();
        assert_eq!(order, [group, process], "the certain target is signalled first");
    }

    #[test]
    fn stopping_what_has_already_stopped_asks_for_nothing() {
        let fake = machine(&[], &[]);
        let stopped = processes(
            &fake,
            &[Target::Process(4_000_007), Target::Group(4_000_009)],
            Duration::ZERO,
        );
        assert_eq!(stopped.count(), 0);
        assert!(stopped.is_clear());
    }

    #[test]
    fn this_process_and_the_one_that_started_it_are_left_alone() {
        let mine = Target::Process(std::process::id());
        let fake = machine(&[mine], &[]);
        let stopped = processes(&fake, &[mine], Duration::ZERO);
        assert_eq!(stopped.spared, [mine]);
        assert!(stopped.left.is_empty(), "spared is not the same answer as would not stop");
        assert!(fake.sent.borrow().is_empty(), "nothing was signalled");
        assert!(fake.alive(mine));
    }

    #[test]
    fn the_group_this_process_is_in_is_never_signalled() {
        let ours = Target::Group(super::own_group());
        let fake = machine(&[ours], &[]);
        let stopped = processes(&fake, &[ours], Duration::ZERO);
        assert_eq!(stopped.spared, [ours], "signalling it would reach the caller's shell");
        assert!(fake.sent.borrow().is_empty());
    }

    #[test]
    fn group_zero_and_process_one_are_never_signalled() {
        let reserved = [Target::Group(0), Target::Process(0), Target::Process(1)];
        let fake = machine(&reserved, &[]);
        let stopped = processes(&fake, &reserved, Duration::ZERO);
        assert_eq!(stopped.spared.len(), reserved.len(), "{stopped:?}");
        assert!(fake.sent.borrow().is_empty());
    }
}
