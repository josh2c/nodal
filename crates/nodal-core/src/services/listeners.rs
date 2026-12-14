//! Which ports have a process listening on them, read from the kernel's own tables.

use std::collections::BTreeSet;

use crate::Result;
use crate::model::{PortName, Ports};

#[cfg(target_os = "linux")]
const SOURCES: &[&str] = &["/proc/net/tcp", "/proc/net/tcp6"];

const LISTEN: &str = "0A";

/// One granted port, and whether anything on this host listens on it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Listening {
    /// What the recipe calls the port.
    pub name: PortName,
    /// The port itself.
    pub port: u16,
    /// Whether a process on this host has it bound and listening.
    pub listening: bool,
}

/// Report, for every port an environment was granted, whether it has a listener.
///
/// # Errors
/// [`crate::Error::ListenerScanUnsupported`] on a host that publishes neither table,
/// [`crate::Error::Io`] when the host has its table but refused to answer for it.
pub fn scan(granted: &Ports) -> Result<Vec<Listening>> {
    let bound = listening_ports()?;
    Ok(granted
        .0
        .iter()
        .map(|(name, port)| Listening {
            name: name.clone(),
            port: *port,
            listening: bound.contains(port),
        })
        .collect())
}

/// Every port a process on this host listens on.
///
/// # Errors
/// As [`scan`].
#[cfg(target_os = "linux")]
pub fn listening_ports() -> Result<BTreeSet<u16>> {
    let mut bound = BTreeSet::new();
    for source in SOURCES {
        let path = std::path::Path::new(source);
        match std::fs::read_to_string(path) {
            Ok(table) => bound.extend(listening_in(&table)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(crate::Error::io(path)(error)),
        }
    }
    Ok(bound)
}

/// Every port a process on this host listens on.
///
/// # Errors
/// As [`scan`].
#[cfg(target_os = "macos")]
pub fn listening_ports() -> Result<BTreeSet<u16>> {
    Ok(listening_in_pcblist(&macos::pcblist()?))
}

/// Every port a process on this host listens on.
///
/// # Errors
/// As [`scan`].
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn listening_ports() -> Result<BTreeSet<u16>> {
    Err(crate::Error::ListenerScanUnsupported { host: std::env::consts::OS })
}

/// The listening ports in the text of one `/proc/net/tcp` table.
#[must_use]
pub fn listening_in(table: &str) -> BTreeSet<u16> {
    table.lines().filter_map(local_port).collect()
}

fn local_port(row: &str) -> Option<u16> {
    let mut columns = row.split_whitespace().skip(1);
    let local = columns.next()?;
    if columns.nth(1)? != LISTEN {
        return None;
    }
    u16::from_str_radix(local.rsplit_once(':')?.1, 16).ok()
}

const XSO_INPCB: u32 = 0x010;

const XSO_TCPCB: u32 = 0x020;

const TCPS_LISTEN: i32 = 1;

const XINPGEN: usize = 24;

const ALIGN: usize = 8;

mod at {
    pub(super) const LENGTH: usize = 0;
    pub(super) const KIND: usize = 4;
    pub(super) const LOCAL_PORT: usize = 18;
    pub(super) const STATE: usize = 36;
}

/// The listening ports in one `net.inet.tcp.pcblist_n` buffer.
#[must_use]
pub fn listening_in_pcblist(table: &[u8]) -> BTreeSet<u16> {
    let mut bound = BTreeSet::new();
    let Some(header) = length_at(table, at::LENGTH) else { return bound };
    let mut next = rounded(header);
    let mut port = None;
    while let Some(record) = table.get(next..) {
        let Some(length) = length_at(record, at::LENGTH) else { break };
        if length <= XINPGEN {
            break;
        }
        match field::<4>(record, at::KIND).map(u32::from_ne_bytes) {
            Some(XSO_INPCB) => port = field::<2>(record, at::LOCAL_PORT).map(u16::from_be_bytes),
            Some(XSO_TCPCB) => {
                if field::<4>(record, at::STATE).map(i32::from_ne_bytes) == Some(TCPS_LISTEN) {
                    bound.extend(port);
                }
                port = None;
            }
            _ => {}
        }
        next = next.saturating_add(rounded(length));
    }
    bound
}

fn length_at(record: &[u8], offset: usize) -> Option<usize> {
    usize::try_from(u32::from_ne_bytes(field::<4>(record, offset)?)).ok()
}

fn field<const N: usize>(record: &[u8], offset: usize) -> Option<[u8; N]> {
    record.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

fn rounded(length: usize) -> usize {
    length.next_multiple_of(ALIGN)
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::CStr;
    use std::path::PathBuf;

    use crate::{Error, Result};

    const TABLE: &CStr = c"net.inet.tcp.pcblist_n";

    const SLACK: usize = 64 * 1024;

    pub(super) fn pcblist() -> Result<Vec<u8>> {
        let mut buffer = vec![0_u8; read(&mut [])?.saturating_add(SLACK)];
        let written = read(&mut buffer)?;
        buffer.truncate(written);
        Ok(buffer)
    }

    fn read(buffer: &mut [u8]) -> Result<usize> {
        let mut size = buffer.len();
        let into =
            if buffer.is_empty() { std::ptr::null_mut() } else { buffer.as_mut_ptr().cast() };
        // SAFETY: `TABLE` is a name that ends in a zero byte. `into` is null for an empty
        // buffer, which asks the kernel for the size alone and writes nothing; otherwise
        // it is `buffer`, which is `size` bytes, and the kernel writes at most that many
        // into it. Either way the kernel sets `size` to the count. The last two arguments
        // are the null that sets no new value.
        let answered = unsafe {
            libc::sysctlbyname(TABLE.as_ptr(), into, &raw mut size, std::ptr::null_mut(), 0)
        };
        if answered == 0 { Ok(size) } else { Err(failed()) }
    }

    fn failed() -> Error {
        Error::Io {
            path: PathBuf::from(TABLE.to_string_lossy().as_ref()),
            source: std::io::Error::last_os_error(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{at, listening_in, listening_in_pcblist, local_port};

    const TABLE: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 26551 1
   1: 0100007F:0FA0 0100007F:C1B2 01 00000000:00000000 00:00000000 00000000  1000        0 26552 1
   2: 0100007F:4E20 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 26553 1
";

    const CAPTURED: &[u8] = include_bytes!("pcblist_n.bin");

    #[test]
    fn only_listening_rows_are_reported() {
        let bound = listening_in(TABLE);
        assert!(bound.contains(&8080), "{bound:?}");
        assert!(bound.contains(&20000), "{bound:?}");
        assert!(!bound.contains(&4000), "an established connection is not a listener");
        assert_eq!(bound.len(), 2);
    }

    #[test]
    fn a_row_that_is_not_a_row_is_skipped() {
        assert_eq!(local_port("  sl  local_address rem_address   st tx_queue"), None);
        assert_eq!(local_port(""), None);
        assert_eq!(local_port("   0: 00000000 00000000:0000 0A"), None);
        assert_eq!(local_port("   0: 00000000:ZZZZ 00000000:0000 0A"), None);
        assert!(listening_in("").is_empty());
    }

    #[test]
    fn only_listening_records_are_reported() {
        let bound = listening_in_pcblist(CAPTURED);
        assert!(bound.contains(&61_216), "{bound:?}");
        assert!(bound.contains(&7_000), "{bound:?}");
        assert!(!bound.contains(&61_409), "an established connection is not a listener");
        assert_eq!(bound.len(), 2);
    }

    #[test]
    fn the_closing_header_is_not_read_as_a_record() {
        let mut table = CAPTURED.to_vec();
        let kind = table.len() - super::XINPGEN + at::KIND;
        table[kind..kind + 4].copy_from_slice(&super::XSO_INPCB.to_ne_bytes());
        assert_eq!(listening_in_pcblist(&table), listening_in_pcblist(CAPTURED));
    }

    #[test]
    fn a_buffer_that_is_not_a_buffer_is_skipped() {
        assert!(listening_in_pcblist(&[]).is_empty());
        assert!(listening_in_pcblist(&[0; 7]).is_empty());
        assert!(listening_in_pcblist(&CAPTURED[..super::XINPGEN]).is_empty());
        assert!(listening_in_pcblist(&CAPTURED[..super::XINPGEN + 8]).is_empty());
    }
}
