//! Integration tests for the Actor and lock-free sharded concurrency engine (`nodal_core::engine`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail by panicking")]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use nodal_core::engine::{BaseKey, Engine, EngineConfig};
use nodal_core::model::{
    Actor, ActorKind, ActorName, Base, BaseId, BranchName, CommitId, Digest, Epistemic, Event,
    EventId, EventKind, Platform, PortBlock, Project, ProjectId, ProjectName, Slug, Timestamp,
    Unit, UnitId, UnitStatus, WorkspaceFp,
};
use nodal_core::store::{events, projects, units};
use tempfile::TempDir;

fn sample_project(root: PathBuf) -> Project {
    Project {
        id: ProjectId::from_ulid(ulid::Ulid::new()),
        root,
        name: ProjectName::parse("stress-app").unwrap(),
        recipe_hash: Digest::parse("a1b2c3d4").unwrap(),
        created_at: Timestamp::now(),
        remote_url: None,
    }
}

fn sample_unit(project_id: ProjectId, idx: usize) -> Unit {
    let now = Timestamp::now();
    Unit {
        id: UnitId::from_ulid(ulid::Ulid::new()),
        project_id,
        slug: Slug::parse(format!("agent-{idx}")).unwrap(),
        objective: None,
        objective_epistemic: None,
        branch: BranchName::parse(format!("nodal/agent-{idx}")).unwrap(),
        parent_branch: None,
        base_commit: None,
        status: UnitStatus::Open,
        created_at: now,
        updated_at: now,
    }
}

fn sample_base(key: &BaseKey, path: PathBuf) -> Base {
    let now = Timestamp::now();
    Base {
        id: BaseId::from_ulid(ulid::Ulid::new()),
        project_id: key.project_id,
        ws_fingerprint: key.fingerprint.clone(),
        platform: key.platform.clone(),
        commit: CommitId::parse("1111111111111111111111111111111111111111").unwrap(),
        path,
        built_at: now,
        last_used: now,
        provenance: None,
    }
}

#[test]
fn store_actor_handles_16_concurrent_writers_with_bounded_backpressure_and_drain() {
    let dir = TempDir::new().unwrap();
    let config = EngineConfig { store_mailbox: 4, ..EngineConfig::default() };
    let engine = Engine::with_config(dir.path().join("registry.db"), config).unwrap();
    let project = sample_project(dir.path().join("repo"));
    let project_id = project.id;
    engine.store().with_tx(move |tx| projects::insert(tx, &project)).unwrap();

    let barrier = Arc::new(Barrier::new(16));
    let store = engine.store().clone();
    std::thread::scope(|scope| {
        for worker in 0..16 {
            let (store, barrier) = (store.clone(), Arc::clone(&barrier));
            scope.spawn(move || {
                let unit = sample_unit(project_id, worker);
                let unit_id = unit.id;
                barrier.wait();
                store.with_tx(move |tx| units::insert(tx, &unit)).unwrap();
                for seq in 0..8 {
                    let event = Event {
                        id: EventId::from_ulid(ulid::Ulid::new()),
                        unit: unit_id,
                        environment: None,
                        ts: Timestamp::now(),
                        actor: Actor {
                            kind: ActorKind::Agent,
                            name: ActorName::parse(format!("agent-{worker}")).unwrap(),
                        },
                        kind: EventKind::Handoff,
                        epistemic: Epistemic::Stated,
                        body: format!("worker {worker} step {seq}"),
                        refs: std::collections::BTreeMap::new(),
                        raw_ref: None,
                    };
                    store.with_tx(move |tx| events::append(tx, &event)).unwrap();
                }
            });
        }
    });

    let all_units = engine.store().query(move |conn| units::list(conn, project_id)).unwrap();
    let all_events =
        engine.store().query(move |conn| events::list_for_project_desc(conn, project_id)).unwrap();
    assert_eq!(all_units.len(), 16, "all 16 concurrent agents committed");
    assert_eq!(all_events.len(), 16 * 8, "all 128 concurrent event appends persisted");

    engine.shutdown();
    let snap = engine.snapshot();
    assert_eq!(snap.store_ops_completed, snap.store_ops_submitted);
    assert!(snap.store_ops_completed >= 16 + 128 + 3);
}

#[test]
fn base_coordinator_coalesces_16_concurrent_cold_builds_into_one() {
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("registry.db")).unwrap();
    let key = BaseKey {
        project_id: ProjectId::from_ulid(ulid::Ulid::new()),
        fingerprint: WorkspaceFp(Digest::parse("deadbeef01").unwrap()),
        platform: Platform::parse("x86_64-unknown-linux-gnu").unwrap(),
    };
    let builds = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(16));
    let bases = engine.bases().clone();
    let base_path = dir.path().join("base-tree");

    let results: Vec<Base> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let (bases, key, builds, barrier, base_path) = (
                    bases.clone(),
                    key.clone(),
                    Arc::clone(&builds),
                    Arc::clone(&barrier),
                    base_path.clone(),
                );
                scope.spawn(move || {
                    barrier.wait();
                    bases
                        .single_flight(key.clone(), || {
                            builds.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(30));
                            Ok(sample_base(&key, base_path))
                        })
                        .unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    assert_eq!(builds.load(Ordering::SeqCst), 1, "exactly one build must run across 16 agents");
    let distinct_ids: BTreeSet<_> = results.iter().map(|base| base.id).collect();
    assert_eq!(distinct_ids.len(), 1, "all 16 agents must receive the same promoted base");
    let snap = engine.snapshot();
    assert_eq!(snap.base_builds_started, 1);
    assert_eq!(snap.base_builds_coalesced, 15);
    engine.shutdown();
}

#[test]
fn sharded_port_pool_serves_16_agents_lock_free_without_duplicates() {
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("registry.db")).unwrap();
    let project_id = ProjectId::from_ulid(ulid::Ulid::new());
    let block = PortBlock { project_id, first: 21_000, last: 21_099 };
    engine.ports().sync_taken(block, &[21_000, 21_005]);

    let barrier = Arc::new(Barrier::new(16));
    let ports = Arc::clone(engine.ports());
    let claimed: Vec<Vec<u16>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let (ports, barrier) = (Arc::clone(&ports), Arc::clone(&barrier));
                scope.spawn(move || {
                    barrier.wait();
                    (0..5).filter_map(|_| ports.claim(block)).collect()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let flat: Vec<u16> = claimed.into_iter().flatten().collect();
    let unique: BTreeSet<u16> = flat.iter().copied().collect();
    assert_eq!(flat.len(), 80);
    assert_eq!(unique.len(), 80);
    assert!(!unique.contains(&21_000) && !unique.contains(&21_005));
    engine.shutdown();
}

#[test]
fn survey_pool_and_context_worker_drain_cleanly_in_order() {
    let dir = TempDir::new().unwrap();
    let config = EngineConfig { survey_workers: 4, survey_queue: 8, ..EngineConfig::default() };
    let engine = Engine::with_config(dir.path().join("registry.db"), config).unwrap();

    let inputs: Vec<usize> = (0..64).collect();
    let outputs = engine.survey().map_ordered(inputs, |n| n * n).unwrap();
    let expected: Vec<usize> = (0..64).map(|n| n * n).collect();
    assert_eq!(outputs, expected);

    let project = sample_project(dir.path().join("repo"));
    let project_clone = project.clone();
    engine.store().with_tx(move |tx| projects::insert(tx, &project_clone)).unwrap();
    for _ in 0..8 {
        engine.context().schedule(project.clone()).unwrap();
    }
    engine.context().flush().unwrap();
    engine.shutdown();

    let snap = engine.snapshot();
    assert_eq!(snap.survey_tasks_executed, 64);
}
