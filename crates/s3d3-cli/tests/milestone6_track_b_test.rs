use std::fs;

use s3d3_core::mcp::handle_jsonrpc;
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;
use serde_json::json;
use tempfile::TempDir;

fn setup_multi_lang_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("py")).unwrap();
    fs::create_dir_all(root.join("web")).unwrap();
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir_all(root.join(".git/hooks")).unwrap();

    // Rust files forming a module + hub + import cycle
    fs::write(
        root.join("src/lib.rs"),
        r#"
use crate::core::engine_run;
use crate::unspec::helper_compute;
pub fn boot() {
    println!("booting");
    engine_run();
    helper_compute();
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/core.rs"),
        r#"
use crate::util::format_id;
pub fn engine_run() -> String {
    let s = format_id("x");
    s.clone().to_string()
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/util.rs"),
        r#"
pub fn format_id(x: &str) -> String {
    x.to_uppercase()
}
"#,
    )
    .unwrap();

    // Unspec'd new file simulating brownfield code ahead of spec
    fs::write(
        root.join("src/unspec.rs"),
        r#"
use crate::util::format_id;
pub fn helper_compute() -> String {
    format_id("unspec")
}
"#,
    )
    .unwrap();

    // Python files
    fs::write(
        root.join("py/base.py"),
        r#"
class BaseActor:
    def act(self):
        print("base")
"#,
    )
    .unwrap();
    fs::write(
        root.join("py/hero.py"),
        r#"
from py.base import BaseActor
class Hero(BaseActor):
    def run(self):
        self.act()
"#,
    )
    .unwrap();

    // TypeScript files
    fs::write(
        root.join("web/api.ts"),
        r#"
export function fetchData() {
    console.log("fetching");
    return 42;
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("web/app.ts"),
        r#"
import { fetchData } from "./api";
export function startApp() {
    return fetchData();
}
"#,
    )
    .unwrap();

    // GDScript files
    fs::write(
        root.join("game/player.gd"),
        r#"
extends Node2D
const HUD = preload("res://game/hud.gd")
func _ready():
    print("ready")
    HUD.refresh_ui()
"#,
    )
    .unwrap();
    fs::write(
        root.join("game/hud.gd"),
        r#"
extends Control
func refresh_ui():
    pass
"#,
    )
    .unwrap();

    dir
}

#[test]
fn track_b_ast_edges_builtin_filter_and_shrink_guard() {
    let dir = setup_multi_lang_repo();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();

    let sync_rep = engine.sync(true).unwrap();
    assert!(sync_rep.total_edges > 0, "expected extracted edges");

    // Verify builtins like println/clone/console/print are filtered out of code_edges
    let bad_calls: i64 = engine
        .cache_db
        .query_row(
            "SELECT COUNT(*) FROM code_edges
             WHERE relation = 'calls' AND dst_symbol IN ('println', 'clone', 'to_string', 'print', 'log')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bad_calls, 0, "builtins must be filtered from calls edges");

    // Verify cross-language isolation: no Rust file resolves to a Python/TS/GD file
    let cross_lang: i64 = engine
        .cache_db
        .query_row(
            "SELECT COUNT(*) FROM code_edges
             WHERE dst_file != ''
               AND src_file LIKE '%.rs'
               AND dst_file NOT LIKE '%.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cross_lang, 0, "rust edges must not resolve across languages");

    // Verify shrink-guard preserves cached symbols on transient syntax error
    let before_syms: i64 = engine
        .cache_db
        .query_row(
            "SELECT COUNT(*) FROM symbols WHERE file_path = 'src/util.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(before_syms > 0);
    fs::write(dir.path().join("src/util.rs"), "pub fn broken( {{{{{{").unwrap();
    engine.sync(false).unwrap();
    let after_syms: i64 = engine
        .cache_db
        .query_row(
            "SELECT COUNT(*) FROM symbols WHERE file_path = 'src/util.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        after_syms, before_syms,
        "shrink-guard must retain prior symbols on syntax error"
    );
}

#[test]
fn track_b_graph_analytics_cycles_and_shortest_path() {
    let dir = setup_multi_lang_repo();
    // Add an import cycle between src/a.rs and src/b.rs
    fs::write(
        dir.path().join("src/a.rs"),
        "use crate::b::fb;\npub fn fa() { fb(); }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/b.rs"),
        "use crate::a::fa;\npub fn fb() { fa(); }\n",
    )
    .unwrap();

    let engine = S3d3Engine::init(dir.path(), false).unwrap();
    let graph = engine.graph().unwrap();

    assert!(graph.total_files >= 10);
    assert!(graph.total_resolved_edges > 0);
    assert!(!graph.communities.is_empty());
    for c in &graph.communities {
        assert!(
            c.cohesion_score >= 0.0 && c.cohesion_score <= 1.0,
            "cohesion_score must be in [0, 1], got {}",
            c.cohesion_score
        );
    }
    assert!(!graph.god_nodes.is_empty());
    assert!(
        graph
            .import_cycles
            .iter()
            .any(|cy| cy.files.contains(&"src/a.rs".to_string())
                && cy.files.contains(&"src/b.rs".to_string())),
        "expected import cycle between src/a.rs and src/b.rs, got {:?}",
        graph.import_cycles
    );

    let path = engine.shortest_path("src/lib.rs", "src/util.rs").unwrap();
    assert!(path.found, "expected path from src/lib.rs to src/util.rs");
    assert!(path.directed, "expected directed path");
    assert_eq!(path.hops.len(), 2);
}

#[test]
fn track_b_coverage_bootstrap_hook_and_mcp_tools() {
    let dir = setup_multi_lang_repo();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();

    // Bind core files to CORE spec, leaving src/unspec.rs unspec'd
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "CORE-001".to_string(),
                parent_id: None,
                spec_kind: "spec".to_string(),
                title: "Core Engine".to_string(),
                status: "implemented".to_string(),
                summary: "Core runtime module with a detailed summary for token budget testing."
                    .to_string(),
                body: "Extended architecture body line.\n".repeat(40),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();
    engine
        .bind_code("CORE-001", "", "src/lib.rs", "boot", "implements", "test")
        .unwrap();
    engine
        .bind_code("CORE-001", "", "src/core.rs", "engine_run", "implements", "test")
        .unwrap();
    engine
        .bind_code("CORE-001", "", "src/util.rs", "format_id", "implements", "test")
        .unwrap();

    let cov = engine.coverage().unwrap();
    assert!(cov.unspecd_files.iter().any(|u| u.file_path == "src/unspec.rs"));
    assert!(
        cov.spec_crossing_edges
            .iter()
            .any(|e| e.unspecd_file == "src/unspec.rs"),
        "expected spec-crossing edge touching src/unspec.rs"
    );

    // Bootstrap --diff --apply should queue INFERRED proposals
    let boot = engine.bootstrap(true, true).unwrap();
    assert!(boot.applied);
    assert!(
        boot.proposals
            .iter()
            .any(|p| p.files.contains(&"src/unspec.rs".to_string())
                && p.confidence == "INFERRED"
                && p.coupled_specs.contains(&"CORE-001".to_string()))
    );
    assert_eq!(boot.queued_op_ids.len(), boot.proposals.len());

    // Git post-commit hook install (idempotent)
    let hook1 = engine.install_git_hook().unwrap();
    let hook2 = engine.install_git_hook().unwrap();
    assert_eq!(hook1, hook2);
    let hook_txt = fs::read_to_string(&hook1).unwrap();
    assert_eq!(hook_txt.matches("# s3d3-hook-start").count(), 1);
    assert!(hook_txt.contains("s3d3 sync"));

    // MCP: s3d3_coverage, s3d3_graph, s3d3_bootstrap, and token_budget on s3d3_context
    let cov_resp = handle_jsonrpc(
        &engine,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "s3d3_coverage", "arguments": {} }
        }),
    )
    .unwrap();
    let cov_text = cov_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(cov_text.contains("src/unspec.rs"));

    let path_resp = handle_jsonrpc(
        &engine,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "s3d3_graph", "arguments": { "from": "src/lib.rs", "to": "src/util.rs" } }
        }),
    )
    .unwrap();
    let path_text = path_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(path_text.contains("path (directed"));

    let ctx_resp = handle_jsonrpc(
        &engine,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "s3d3_context", "arguments": { "id": "CORE-001", "token_budget": 40 } }
        }),
    )
    .unwrap();
    let ctx_text = ctx_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ctx_text.contains("[truncated to token_budget=40]"));
}
