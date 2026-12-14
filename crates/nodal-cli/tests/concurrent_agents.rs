//! Multi-agent end-to-end stress tests (12-16 concurrent OS processes driving `nodal`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail by panicking")]

mod state;

use std::collections::BTreeSet;
use std::io::Write as _;
use std::process::Stdio;
use std::sync::{Arc, Barrier};

use nodal_safety::text::stdout;
use nodal_safety::{InState as _, Workspace};
use serde_json::Value;

fn parse_created(raw: &str) -> (String, u16, String) {
    let doc: Value = serde_json::from_str(raw).unwrap_or_else(|e| panic!("bad json: {e}\n{raw}"));
    let slug = doc["unit"]["slug"].as_str().unwrap().to_owned();
    let branch = doc["unit"]["branch"].as_str().unwrap().to_owned();
    let port = doc["unit"]["environment"]["ports"]["app"].as_u64().unwrap();
    (slug, u16::try_from(port).unwrap(), branch)
}

#[test]
fn sixteen_concurrent_agents_cold_create_with_single_base_and_distinct_ports() {
    let workspace = Workspace::new(state::BINARY);
    let count = 16_usize;
    let barrier = Arc::new(Barrier::new(count));

    let outputs: Vec<std::process::Output> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..count)
            .map(|idx| {
                let (ws, barrier) = (&workspace, Arc::clone(&barrier));
                scope.spawn(move || {
                    let objective = format!("cold agent task {idx}");
                    let name = format!("cold-agent-{idx}");
                    barrier.wait();
                    ws.nodal(&["new", &objective, "--name", &name, "--json"])
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut slugs = BTreeSet::new();
    let mut ports = BTreeSet::new();
    let mut branches = BTreeSet::new();
    for (idx, out) in outputs.iter().enumerate() {
        assert!(
            out.status.success(),
            "agent {idx} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (slug, port, branch) = parse_created(&stdout(out));
        slugs.insert(slug);
        ports.insert(port);
        branches.insert(branch);
    }

    assert_eq!(slugs.len(), count);
    assert_eq!(ports.len(), count, "all 16 agents must hold distinct ports");
    assert_eq!(branches.len(), count);
    assert_eq!(workspace.bases().len(), 1, "16 cold parallel creates must build exactly 1 base");
    assert_eq!(workspace.homes().len(), count);

    let listed: Value = serde_json::from_str(&stdout(&workspace.nodal(&["ls", "--json"]))).unwrap();
    assert_eq!(listed["units"].as_array().unwrap().len(), count);
}

#[test]
fn twelve_concurrent_agents_colliding_on_identical_objective_all_succeed() {
    let workspace = Workspace::new(state::BINARY);
    let count = 12_usize;
    let barrier = Arc::new(Barrier::new(count));

    let outputs: Vec<std::process::Output> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..count)
            .map(|_| {
                let (ws, barrier) = (&workspace, Arc::clone(&barrier));
                scope.spawn(move || {
                    barrier.wait();
                    ws.nodal(&["new", "fix worker import", "--json"])
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut slugs = BTreeSet::new();
    let mut ports = BTreeSet::new();
    let mut branches = BTreeSet::new();
    for (idx, out) in outputs.iter().enumerate() {
        assert!(
            out.status.success(),
            "colliding agent {idx} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (slug, port, branch) = parse_created(&stdout(out));
        slugs.insert(slug);
        ports.insert(port);
        branches.insert(branch);
    }

    assert_eq!(slugs.len(), count, "all 12 agents must get unique derived slugs: {slugs:?}");
    assert_eq!(branches.len(), count, "all 12 agents must get unique derived branches");
    assert_eq!(ports.len(), count, "all 12 agents must get unique granted ports");
    assert_eq!(workspace.bases().len(), 1);
    assert_eq!(workspace.homes().len(), count);
}

fn run_parallel(workspace: &Workspace, names: &[String], f: impl Fn(&Workspace, &str) + Sync) {
    let barrier = Arc::new(Barrier::new(names.len()));
    std::thread::scope(|scope| {
        let handles: Vec<_> = names
            .iter()
            .map(|name| {
                let (barrier, f) = (Arc::clone(&barrier), &f);
                scope.spawn(move || {
                    barrier.wait();
                    f(workspace, name);
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    });
}

#[test]
fn twelve_concurrent_agents_full_lifecycle_ops_and_parallel_reclaim() {
    let workspace = Workspace::new(state::BINARY);
    let names: Vec<String> = (0..12).map(|i| format!("worker-{i}")).collect();

    run_parallel(&workspace, &names, |ws, name| {
        let out = ws.nodal(&["new", "parallel lifecycle", "--name", name]);
        assert!(out.status.success(), "create {name}: {}", String::from_utf8_lossy(&out.stderr));
    });

    run_parallel(&workspace, &names, |ws, name| {
        for args in [
            &["handoff", "--unit", name, "progress checkpoint"][..],
            &["ls", "--json"][..],
            &["show", name, "--json"][..],
            &["reclaim", name, "--check", "--json"][..],
        ] {
            let out = ws.nodal(args);
            assert!(
                out.status.success(),
                "{args:?} (status {}):\nstdout: {}\nstderr: {}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    });

    run_parallel(&workspace, &names, |ws, name| {
        let out = ws.nodal(&["reclaim", name, "--yes"]);
        assert!(out.status.success(), "reclaim {name}: {}", String::from_utf8_lossy(&out.stderr));
    });

    let gc = workspace.nodal(&["gc"]);
    assert!(gc.status.success(), "gc: {}", String::from_utf8_lossy(&gc.stderr));
    let listed: Value = serde_json::from_str(&stdout(&workspace.nodal(&["ls", "--json"]))).unwrap();
    let active = listed["units"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["status"].as_str() != Some("archived"))
        .count();
    assert_eq!(active, 0, "all 12 agents cleanly reclaimed");
}

#[test]
fn mcp_persistent_engine_serves_full_multi_unit_agent_session() {
    let workspace = Workspace::new(state::BINARY);
    let mut cmd = workspace.command(&["mcp"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();

    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"new","arguments":{"objective":"first mcp task","name":"mcp-one"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"new","arguments":{"objective":"second mcp task","name":"mcp-two"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"handoff","arguments":{"unit":"mcp-one","text":"ready for review"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"ls","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"show","arguments":{"unit":"mcp-one"}}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"check","arguments":{"unit":"mcp-two"}}}"#,
    ];
    for req in requests {
        writeln!(stdin, "{req}").unwrap();
    }
    drop(stdin);

    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "mcp stderr: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let responses: Vec<Value> =
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(responses.len(), requests.len());
    for (idx, resp) in responses.iter().enumerate() {
        assert!(resp.get("error").is_none(), "req {} errored: {resp}", idx + 1);
        if idx >= 1 {
            assert_eq!(
                resp["result"]["isError"],
                Value::Bool(false),
                "tool {} refused: {resp}",
                idx + 1
            );
        }
    }
    let ls_text = responses[4]["result"]["content"][0]["text"].as_str().unwrap();
    let ls_json: Value = serde_json::from_str(ls_text).unwrap();
    assert_eq!(ls_json["units"].as_array().unwrap().len(), 2);
}
