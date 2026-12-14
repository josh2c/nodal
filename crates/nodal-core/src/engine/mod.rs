//! Pure-`std` Actor and lock-free sharded concurrency engine for multi-agent orchestration.

pub mod base_actor;
pub mod context_worker;
pub mod sharded;
pub mod store_actor;
pub mod survey_pool;

use std::path::PathBuf;
use std::sync::Arc;

pub use self::base_actor::{BaseHandle, BaseKey};
pub use self::context_worker::ContextHandle;
pub use self::sharded::{
    DEFAULT_SHARDS, EngineMetrics, MetricsSnapshot, ShardedPortPool, ShardedTable,
};
pub use self::store_actor::StoreHandle;
pub use self::survey_pool::{MAX_SURVEY_WORKERS, SurveyPool, default_workers, parallel_map};
use crate::Result;

/// Configuration for the bounded channels and worker counts of [`Engine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineConfig {
    /// Bounded mailbox capacity for the SQLite store actor.
    pub store_mailbox: usize,
    /// Bounded mailbox capacity for the single-flight base coordinator.
    pub base_mailbox: usize,
    /// Bounded mailbox capacity for the coalescing context worker.
    pub context_mailbox: usize,
    /// Worker thread count for parallel Git/filesystem surveys.
    pub survey_workers: usize,
    /// Bounded queue capacity for the persistent survey pool.
    pub survey_queue: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        let survey_workers = default_workers();
        Self {
            store_mailbox: store_actor::DEFAULT_MAILBOX,
            base_mailbox: base_actor::DEFAULT_MAILBOX,
            context_mailbox: context_worker::DEFAULT_MAILBOX,
            survey_workers,
            survey_queue: survey_workers * 8,
        }
    }
}

/// Top-level multi-agent concurrency engine owning all actors, pools, and sharded state.
#[derive(Debug)]
pub struct Engine {
    store: StoreHandle,
    bases: BaseHandle,
    context: ContextHandle,
    survey: SurveyPool,
    ports: Arc<ShardedPortPool>,
    metrics: Arc<EngineMetrics>,
}

impl Engine {
    /// Open an [`Engine`] backed by the SQLite registry at `store_path` with default sizing.
    ///
    /// # Errors
    /// Propagates registry open/migration or thread-spawn errors.
    pub fn open(store_path: impl Into<PathBuf>) -> Result<Self> {
        Self::with_config(store_path, EngineConfig::default())
    }

    /// Open an [`Engine`] with explicit channel bounds and worker sizing.
    ///
    /// # Errors
    /// Propagates registry open/migration or thread-spawn errors.
    pub fn with_config(store_path: impl Into<PathBuf>, config: EngineConfig) -> Result<Self> {
        let metrics = Arc::new(EngineMetrics::default());
        let store = StoreHandle::spawn(store_path, config.store_mailbox, Arc::clone(&metrics))?;
        let bases = BaseHandle::spawn(config.base_mailbox, Arc::clone(&metrics))?;
        let context =
            ContextHandle::spawn(store.clone(), config.context_mailbox, Arc::clone(&metrics))?;
        let survey =
            SurveyPool::spawn(config.survey_workers, config.survey_queue, Arc::clone(&metrics))?;
        Ok(Self { store, bases, context, survey, ports: Arc::new(ShardedPortPool::new()), metrics })
    }

    /// Handle to the bounded-channel SQLite store actor.
    #[must_use]
    pub fn store(&self) -> &StoreHandle {
        &self.store
    }

    /// Handle to the single-flight base build coordinator actor.
    #[must_use]
    pub fn bases(&self) -> &BaseHandle {
        &self.bases
    }

    /// Handle to the coalescing background context-compilation worker.
    #[must_use]
    pub fn context(&self) -> &ContextHandle {
        &self.context
    }

    /// Handle to the persistent bounded-channel survey worker pool.
    #[must_use]
    pub fn survey(&self) -> &SurveyPool {
        &self.survey
    }

    /// Lock-free sharded per-project port bitmap pool.
    #[must_use]
    pub fn ports(&self) -> &Arc<ShardedPortPool> {
        &self.ports
    }

    /// Lock-free atomic metrics handle.
    #[must_use]
    pub fn metrics(&self) -> &Arc<EngineMetrics> {
        &self.metrics
    }

    /// Point-in-time metrics snapshot.
    #[must_use]
    pub fn snapshot(&self) -> MetricsSnapshot {
        self.metrics.snapshot()
    }

    /// Gracefully drain and join all actors and worker pools in dependency order.
    pub fn shutdown(&self) {
        self.context.shutdown();
        self.bases.shutdown();
        self.survey.shutdown();
        self.store.shutdown();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}
