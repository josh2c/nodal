//! The port allocator: a block per project, a port per name, and who holds a fixed one.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::model::{EnvId, PortAllocation, PortBlock, PortName, Ports, ProjectId, ResourceKey};
use crate::store::{Store, leases, port_allocations, port_blocks, row};
use crate::{Error, Result};

/// The lowest port any block starts at.
pub const RANGE_FIRST: u16 = 20_000;

/// The highest port any block covers.
pub const RANGE_LAST: u16 = 29_999;

/// How many ports one project's block holds. One hundred services in one unit is far
/// past what a project has, and it leaves a hundred blocks in the range.
pub const BLOCK_SPAN: u16 = 100;

/// The lowest port a name hashes to.
pub const HASH_FIRST: u16 = 30_000;

/// The highest port a name hashes to. Below 32768, where Linux starts handing out
/// ephemeral ports, for the reason [`RANGE_FIRST`] gives.
pub const HASH_LAST: u16 = 32_767;

const RESOURCE_KIND: &str = "port:";

/// The port a name hashes to, which is the same port on every machine and every run.
///
/// # Errors
/// [`Error::InvalidValue`] when the digest could not be produced.
pub fn hashed(name: &str) -> Result<u16> {
    let digest = crate::fingerprint::compute_port(name)?;
    let span = u32::from(HASH_LAST - HASH_FIRST) + 1;
    let read = u32::from_str_radix(&digest.as_str()[..8], 16)
        .map_err(|_| Error::InvalidValue { kind: "port digest", value: digest.to_string() })?;
    let offset = u16::try_from(read % span)
        .map_err(|_| Error::InvalidValue { kind: "port offset", value: read.to_string() })?;
    Ok(HASH_FIRST + offset)
}

/// The port inside `block` that `key` derives to, which is the same port every run.
///
/// # Errors
/// [`Error::InvalidValue`] when the digest could not be produced.
pub fn derived(block: PortBlock, key: &str) -> Result<u16> {
    let digest = crate::fingerprint::compute_port(key)?;
    let span = u32::from(block.last - block.first) + 1;
    let read = u32::from_str_radix(&digest.as_str()[..8], 16)
        .map_err(|_| Error::InvalidValue { kind: "port digest", value: digest.to_string() })?;
    let offset = u16::try_from(read % span)
        .map_err(|_| Error::InvalidValue { kind: "port offset", value: read.to_string() })?;
    Ok(block.first + offset)
}

/// What reclaim gave back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    /// Ports returned to the project's block, lowest first.
    pub allocated: Vec<u16>,
    /// Fixed ports whose lease was given up, lowest first.
    pub fixed: Vec<u16>,
}

/// The block a project hands ports out from, giving it one if it has none.
///
/// # Errors
/// [`Error::PortBlockRangeFull`] when every block is taken, [`Error::Store`] on a
/// failed statement.
pub fn ensure_block(store: &mut Store, project_id: ProjectId) -> Result<PortBlock> {
    if let Some(block) = port_blocks::get(store.conn(), project_id)? {
        return Ok(block);
    }
    let tx = store.transaction()?;
    let block = if let Some(block) = port_blocks::get(&tx, project_id)? {
        block
    } else {
        let block = free_block(&port_blocks::list(&tx)?, project_id)?;
        port_blocks::insert(&tx, &block)?;
        block
    };
    tx.commit().map_err(row::store_error(store.conn()))?;
    Ok(block)
}

/// Grant an environment one port for each name, and record every grant.
///
/// # Errors
/// [`Error::PortBlockFull`] when every port in the block is held, [`Error::Store`] on a
/// failed statement.
pub fn allocate(
    conn: &Connection,
    block: PortBlock,
    environment: EnvId,
    names: &[PortName],
) -> Result<Ports> {
    let mut granted = BTreeMap::new();
    for name in names {
        granted.insert(name.clone(), allocate_one(conn, block, environment, name)?);
    }
    Ok(Ports(granted))
}

/// Give back every port an environment holds: the block ports and the fixed leases.
///
/// # Errors
/// [`Error::Store`] on a failed statement, [`Error::StoreRow`] when a column does not
/// hold a value the model accepts.
pub fn release(conn: &Connection, environment: EnvId) -> Result<Released> {
    let allocated: Vec<u16> =
        port_allocations::list_for_environment(conn, environment)?.iter().map(|a| a.port).collect();
    port_allocations::release_all(conn, environment)?;
    Ok(Released { allocated, fixed: release_fixed(conn, environment)? })
}

/// The resource key a port is leased under.
///
/// # Errors
/// [`Error::InvalidValue`] never happens for a number, and is propagated rather than
/// hidden so that the key's shape stays the model's rule and not this module's.
pub fn resource(port: u16) -> Result<ResourceKey> {
    ResourceKey::parse(format!("{RESOURCE_KIND}{port}"))
}

/// The port a resource key names, `None` when the key is not a port.
#[must_use]
pub fn port_of(resource: &ResourceKey) -> Option<u16> {
    resource.as_str().strip_prefix(RESOURCE_KIND)?.parse().ok()
}

fn free_block(taken: &[PortBlock], project_id: ProjectId) -> Result<PortBlock> {
    let starts: BTreeSet<u16> = taken.iter().map(|block| block.first).collect();
    let mut first = RANGE_FIRST;
    while u32::from(first) + u32::from(BLOCK_SPAN) - 1 <= u32::from(RANGE_LAST) {
        if !starts.contains(&first) {
            return Ok(PortBlock { project_id, first, last: first + BLOCK_SPAN - 1 });
        }
        first += BLOCK_SPAN;
    }
    Err(Error::PortBlockRangeFull { first: RANGE_FIRST, last: RANGE_LAST })
}

fn held(conn: &Connection, environment: EnvId, name: &PortName) -> Result<Option<u16>> {
    Ok(port_allocations::find_by_name(conn, environment, name)?.map(|held| held.port))
}

fn allocate_one(
    conn: &Connection,
    block: PortBlock,
    environment: EnvId,
    name: &PortName,
) -> Result<u16> {
    if let Some(port) = held(conn, environment, name)? {
        return Ok(port);
    }
    let taken: BTreeSet<u16> = port_allocations::list_in_range(conn, block.first, block.last)?
        .iter()
        .map(|allocation| allocation.port)
        .collect();
    for port in block.ports().filter(|port| !taken.contains(port)) {
        let allocation = PortAllocation {
            port,
            project_id: block.project_id,
            environment_id: environment,
            name: name.clone(),
        };
        if port_allocations::claim(conn, &allocation)? {
            return Ok(port);
        }
    }
    held(conn, environment, name)?.ok_or(Error::PortBlockFull {
        environment,
        first: block.first,
        last: block.last,
    })
}

fn release_fixed(conn: &Connection, environment: EnvId) -> Result<Vec<u16>> {
    let mut released = Vec::new();
    for lease in leases::list_for_environment(conn, environment)? {
        if let Some(port) = port_of(&lease.resource)
            && leases::release(conn, &lease.resource, environment)?
        {
            released.push(port);
        }
    }
    released.sort_unstable();
    Ok(released)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use super::{
        BLOCK_SPAN, PortBlock, ProjectId, RANGE_FIRST, RANGE_LAST, free_block, port_of, resource,
    };

    fn project(last: char) -> ProjectId {
        format!("01J8Z6H000000000000000000{last}").parse().unwrap()
    }

    fn block(first: u16) -> PortBlock {
        PortBlock { project_id: project('1'), first, last: first + BLOCK_SPAN - 1 }
    }

    #[test]
    fn the_first_project_gets_the_first_block() {
        let block = free_block(&[], project('2')).unwrap();
        assert_eq!((block.first, block.last), (RANGE_FIRST, RANGE_FIRST + BLOCK_SPAN - 1));
        assert!(block.contains(RANGE_FIRST));
        assert!(!block.contains(RANGE_FIRST + BLOCK_SPAN));
    }

    #[test]
    fn a_block_is_the_lowest_one_nobody_holds() {
        let taken = [block(RANGE_FIRST), block(RANGE_FIRST + BLOCK_SPAN)];
        let free = free_block(&taken, project('2')).unwrap();
        assert_eq!(free.first, RANGE_FIRST + 2 * BLOCK_SPAN);
    }

    #[test]
    fn a_hole_left_by_a_removed_project_is_filled_before_the_end() {
        let taken = [block(RANGE_FIRST), block(RANGE_FIRST + 2 * BLOCK_SPAN)];
        assert_eq!(free_block(&taken, project('2')).unwrap().first, RANGE_FIRST + BLOCK_SPAN);
    }

    #[test]
    fn a_full_range_is_reported_rather_than_wrapping() {
        let taken: Vec<PortBlock> =
            (RANGE_FIRST..=RANGE_LAST).step_by(BLOCK_SPAN as usize).map(block).collect();
        let error = free_block(&taken, project('2')).unwrap_err();
        assert!(error.to_string().contains("no port block is free"), "{error}");
    }

    #[test]
    fn a_port_key_reads_back_as_the_port_it_names() {
        let key = resource(54_322).unwrap();
        assert_eq!(key.as_str(), "port:54322");
        assert_eq!(port_of(&key), Some(54_322));
    }

    #[test]
    fn a_key_of_another_kind_is_not_a_port() {
        assert_eq!(port_of(&"device:usb0".parse().unwrap()), None);
        assert_eq!(port_of(&"port:notaport".parse().unwrap()), None);
        assert_eq!(port_of(&"port:99999".parse().unwrap()), None);
    }
}
