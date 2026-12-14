//! Lock-free and cache-line-sharded concurrent state primitives.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use serde::Serialize;

use crate::model::{PortBlock, ProjectId};

/// Default shard count for [`ShardedTable`] (power of two for fast bitmasking).
pub const DEFAULT_SHARDS: usize = 64;

/// Cache-line-padded shard preventing false sharing between concurrent agents.
#[repr(align(64))]
#[derive(Debug)]
struct Shard<K, V> {
    map: RwLock<HashMap<K, V>>,
}

impl<K, V> Default for Shard<K, V> {
    fn default() -> Self {
        Self { map: RwLock::new(HashMap::new()) }
    }
}

/// Concurrent hash table partitioned across `N` cache-line-aligned `RwLock` shards.
#[derive(Debug)]
pub struct ShardedTable<K, V, const N: usize = DEFAULT_SHARDS> {
    shards: Box<[Shard<K, V>]>,
}

impl<K, V, const N: usize> Default for ShardedTable<K, V, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V, const N: usize> ShardedTable<K, V, N> {
    /// Construct an empty table with `N` independent shards.
    #[must_use]
    pub fn new() -> Self {
        let count = N.max(1);
        let shards: Vec<Shard<K, V>> = (0..count).map(|_| Shard::default()).collect();
        Self { shards: shards.into_boxed_slice() }
    }

    fn shard_for<Q: Hash + ?Sized>(&self, key: &Q) -> &Shard<K, V> {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        let hash = hasher.finish();
        let len = self.shards.len();
        #[allow(clippy::cast_possible_truncation, reason = "modulo by slice len always fits usize")]
        let idx = (hash as usize) % len;
        &self.shards[idx]
    }
}

impl<K: Eq + Hash, V, const N: usize> ShardedTable<K, V, N> {
    /// Insert or replace `value` under `key`, returning the previous value if any.
    pub fn insert(&self, key: K, value: V) -> Option<V> {
        let shard = self.shard_for(&key);
        let mut guard = shard.map.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(key, value)
    }

    /// Remove `key`, returning its stored value if present.
    pub fn remove<Q>(&self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let shard = self.shard_for(key);
        let mut guard = shard.map.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(key)
    }

    /// Clone the value stored under `key` under a shared read lock.
    #[must_use]
    pub fn get_cloned<Q>(&self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Hash + Eq + ?Sized,
        V: Clone,
    {
        let shard = self.shard_for(key);
        let guard = shard.map.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(key).cloned()
    }

    /// Return a clone of `key`'s entry, initializing it with `init` on a miss.
    pub fn get_or_insert_with(&self, key: K, init: impl FnOnce() -> V) -> V
    where
        V: Clone,
    {
        let shard = self.shard_for(&key);
        {
            let guard = shard.map.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = guard.get(&key) {
                return existing.clone();
            }
        }
        let mut guard = shard.map.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(key).or_insert_with(init).clone()
    }

    /// Total number of entries across all shards.
    #[must_use]
    pub fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|shard| shard.map.read().unwrap_or_else(std::sync::PoisonError::into_inner).len())
            .sum()
    }

    /// Whether all shards are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Lock-free 128-bit atomic bitmap covering one project's port block (`BLOCK_SPAN <= 128`).
#[repr(align(64))]
#[derive(Debug)]
struct BlockBitmap {
    first: u16,
    span: u16,
    words: [AtomicU64; 2],
}

impl BlockBitmap {
    fn new(block: PortBlock) -> Self {
        let span = block.last.saturating_sub(block.first).saturating_add(1).min(128);
        Self { first: block.first, span, words: [AtomicU64::new(0), AtomicU64::new(0)] }
    }

    fn claim(&self) -> Option<u16> {
        for (word_idx, word) in self.words.iter().enumerate() {
            let base_offset = u16::try_from(word_idx * 64).ok()?;
            if base_offset >= self.span {
                break;
            }
            let valid_bits = (self.span - base_offset).min(64);
            let valid_mask = if valid_bits == 64 { u64::MAX } else { (1_u64 << valid_bits) - 1 };
            let mut current = word.load(Ordering::Acquire);
            loop {
                let free = (!current) & valid_mask;
                if free == 0 {
                    break;
                }
                let bit = u16::try_from(free.trailing_zeros()).ok()?;
                let next = current | (1_u64 << bit);
                match word.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => return Some(self.first + base_offset + bit),
                    Err(observed) => current = observed,
                }
            }
        }
        None
    }

    fn mark_used(&self, port: u16) {
        if let Some((word_idx, bit)) = self.slot(port) {
            self.words[word_idx].fetch_or(1_u64 << bit, Ordering::Release);
        }
    }

    fn release(&self, port: u16) {
        if let Some((word_idx, bit)) = self.slot(port) {
            self.words[word_idx].fetch_and(!(1_u64 << bit), Ordering::Release);
        }
    }

    fn slot(&self, port: u16) -> Option<(usize, u32)> {
        let offset = port.checked_sub(self.first)?;
        if offset >= self.span {
            return None;
        }
        Some((usize::from(offset / 64), u32::from(offset % 64)))
    }
}

/// Per-project lock-free CAS port allocator sharded across projects.
#[derive(Debug, Default)]
pub struct ShardedPortPool {
    blocks: ShardedTable<ProjectId, Arc<BlockBitmap>, DEFAULT_SHARDS>,
}

impl ShardedPortPool {
    /// Create an empty port pool.
    #[must_use]
    pub fn new() -> Self {
        Self { blocks: ShardedTable::new() }
    }

    /// Hydrate `block`'s bitmap with ports already persisted in SQLite.
    pub fn sync_taken(&self, block: PortBlock, taken: &[u16]) {
        let bitmap = self.bitmap(block);
        for &port in taken {
            bitmap.mark_used(port);
        }
    }

    /// Claim the lowest free port in `block` using lock-free CAS, or `None` if full.
    #[must_use]
    pub fn claim(&self, block: PortBlock) -> Option<u16> {
        self.bitmap(block).claim()
    }

    /// Mark `port` in `block` as held.
    pub fn mark_used(&self, block: PortBlock, port: u16) {
        self.bitmap(block).mark_used(port);
    }

    /// Release `port` back to `project_id`'s lock-free bitmap.
    pub fn release(&self, project_id: ProjectId, port: u16) {
        if let Some(bitmap) = self.blocks.get_cloned(&project_id) {
            bitmap.release(port);
        }
    }

    fn bitmap(&self, block: PortBlock) -> Arc<BlockBitmap> {
        self.blocks.get_or_insert_with(block.project_id, || Arc::new(BlockBitmap::new(block)))
    }
}

/// Lock-free atomic metrics for observability under concurrent multi-agent load.
#[repr(align(64))]
#[derive(Debug, Default)]
pub struct EngineMetrics {
    store_ops_submitted: AtomicU64,
    store_ops_completed: AtomicU64,
    base_builds_started: AtomicU64,
    base_builds_coalesced: AtomicU64,
    port_claims_lockfree: AtomicU64,
    context_refreshes_coalesced: AtomicU64,
    survey_tasks_executed: AtomicU64,
    backpressure_waits: AtomicU64,
}

/// Point-in-time snapshot of [`EngineMetrics`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct MetricsSnapshot {
    /// Total store operations submitted to the store actor.
    pub store_ops_submitted: u64,
    /// Total store operations completed by the store actor.
    pub store_ops_completed: u64,
    /// Cold base builds executed as single-flight leader.
    pub base_builds_started: u64,
    /// Concurrent cold base requests coalesced onto an in-flight leader.
    pub base_builds_coalesced: u64,
    /// Lock-free CAS port claims satisfied from [`ShardedPortPool`].
    pub port_claims_lockfree: u64,
    /// Redundant context refresh requests coalesced by the context worker.
    pub context_refreshes_coalesced: u64,
    /// Parallel survey tasks executed across worker threads.
    pub survey_tasks_executed: u64,
    /// Bounded-channel sends that experienced backpressure.
    pub backpressure_waits: u64,
}

impl EngineMetrics {
    /// Record one submitted store command.
    pub fn inc_store_submitted(&self) {
        self.store_ops_submitted.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one completed store command.
    pub fn inc_store_completed(&self) {
        self.store_ops_completed.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one single-flight base build leader start.
    pub fn inc_base_started(&self) {
        self.base_builds_started.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one coalesced base build follower.
    pub fn inc_base_coalesced(&self) {
        self.base_builds_coalesced.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one lock-free port claim.
    pub fn inc_port_claim(&self) {
        self.port_claims_lockfree.fetch_add(1, Ordering::Relaxed);
    }

    /// Record `count` coalesced context refresh requests.
    pub fn add_context_coalesced(&self, count: u64) {
        self.context_refreshes_coalesced.fetch_add(count, Ordering::Relaxed);
    }

    /// Record `count` executed survey tasks.
    pub fn add_survey_tasks(&self, count: u64) {
        self.survey_tasks_executed.fetch_add(count, Ordering::Relaxed);
    }

    /// Record one bounded-channel backpressure event.
    pub fn inc_backpressure(&self) {
        self.backpressure_waits.fetch_add(1, Ordering::Relaxed);
    }

    /// Read a relaxed point-in-time snapshot of all counters.
    #[must_use]
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            store_ops_submitted: self.store_ops_submitted.load(Ordering::Relaxed),
            store_ops_completed: self.store_ops_completed.load(Ordering::Relaxed),
            base_builds_started: self.base_builds_started.load(Ordering::Relaxed),
            base_builds_coalesced: self.base_builds_coalesced.load(Ordering::Relaxed),
            port_claims_lockfree: self.port_claims_lockfree.load(Ordering::Relaxed),
            context_refreshes_coalesced: self.context_refreshes_coalesced.load(Ordering::Relaxed),
            survey_tasks_executed: self.survey_tasks_executed.load(Ordering::Relaxed),
            backpressure_waits: self.backpressure_waits.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::collections::BTreeSet;
    use std::sync::{Arc, Barrier};

    use super::{ShardedPortPool, ShardedTable};
    use crate::model::{PortBlock, ProjectId};

    #[test]
    fn sharded_table_handles_concurrent_reads_and_writes() {
        let table: Arc<ShardedTable<u64, u64, 64>> = Arc::new(ShardedTable::new());
        let barrier = Arc::new(Barrier::new(16));
        std::thread::scope(|scope| {
            for worker in 0..16_u64 {
                let (table, barrier) = (Arc::clone(&table), Arc::clone(&barrier));
                scope.spawn(move || {
                    barrier.wait();
                    for i in 0..100_u64 {
                        let key = worker * 1000 + i;
                        table.insert(key, key * 2);
                        assert_eq!(table.get_cloned(&key), Some(key * 2));
                    }
                });
            }
        });
        assert_eq!(table.len(), 1600);
    }

    #[test]
    fn port_pool_grants_unique_ports_under_16_thread_contention() {
        let project = ProjectId::parse("01J8Z6H0000000000000000001").unwrap();
        let block = PortBlock { project_id: project, first: 20_000, last: 20_099 };
        let pool = Arc::new(ShardedPortPool::new());
        let barrier = Arc::new(Barrier::new(16));

        let claimed: Vec<Vec<u16>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..16)
                .map(|_| {
                    let (pool, barrier) = (Arc::clone(&pool), Arc::clone(&barrier));
                    scope.spawn(move || {
                        barrier.wait();
                        let mut mine = Vec::new();
                        for _ in 0..6 {
                            if let Some(port) = pool.claim(block) {
                                mine.push(port);
                            }
                        }
                        mine
                    })
                })
                .collect();
            handles.into_iter().map(|handle| handle.join().unwrap()).collect()
        });

        let all: Vec<u16> = claimed.into_iter().flatten().collect();
        let distinct: BTreeSet<u16> = all.iter().copied().collect();
        assert_eq!(all.len(), 96);
        assert_eq!(distinct.len(), 96, "lock-free CAS must never double-grant a port");
        assert!(distinct.iter().all(|p| block.contains(*p)));

        for port in distinct {
            pool.release(project, port);
        }
        assert_eq!(pool.claim(block), Some(20_000));
    }
}
