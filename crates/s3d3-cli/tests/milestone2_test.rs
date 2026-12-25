use std::fs;

use s3d3_core::extract::extract_file;
use s3d3_core::model::ParamDriftStatus;
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;
use tempfile::TempDir;

#[test]
fn ast_extractors_rust_python_ts_gdscript() {
    // Rust
    let rs = r#"
// Spec: TEC-001
const MAX_RETRY: i32 = 3;

pub struct Engine {
    pub count: usize,
}

impl Engine {
    // @spec TEC-001#R1
    pub fn tick(&mut self) -> bool {
        true
    }
}
"#;
    let rs_out = extract_file("src/engine.rs", rs).unwrap();
    let max_retry = rs_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "MAX_RETRY")
        .expect("MAX_RETRY symbol");
    assert_eq!(max_retry.kind, "const");
    assert_eq!(max_retry.literal_value.as_deref(), Some("3"));
    assert_eq!(max_retry.line_start, 3);
    let tick = rs_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "Engine.tick")
        .expect("Engine.tick method");
    assert_eq!(tick.kind, "func");
    let inline = rs_out
        .anchors
        .iter()
        .find(|a| a.req_key.as_deref() == Some("R1"))
        .expect("@spec TEC-001#R1");
    assert_eq!(inline.attached_symbol.as_deref(), Some("Engine.tick"));

    // Python
    let py = r#"
# Spec: RES-001
GOLD_CAP = 999
enabled = True

class ResourceManager:
    # @spec RES-001#R2
    def add_gold(self, amount):
        pass
"#;
    let py_out = extract_file("scripts/resource.py", py).unwrap();
    let gold = py_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "GOLD_CAP")
        .expect("GOLD_CAP");
    assert_eq!(gold.kind, "const");
    assert_eq!(gold.literal_value.as_deref(), Some("999"));
    assert_eq!(gold.line_start, 3);
    let enabled = py_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "enabled")
        .expect("enabled");
    assert_eq!(enabled.literal_value.as_deref(), Some("true"));
    let method_anchor = py_out
        .anchors
        .iter()
        .find(|a| a.req_key.as_deref() == Some("R2"))
        .expect("R2 anchor");
    assert_eq!(
        method_anchor.attached_symbol.as_deref(),
        Some("ResourceManager.add_gold")
    );

    // TypeScript
    let ts = r#"
export const API_TIMEOUT = 5000;
export class Client {
    retries: number = 2;
    fetchData() {}
}
"#;
    let ts_out = extract_file("src/client.ts", ts).unwrap();
    let timeout = ts_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "API_TIMEOUT")
        .expect("API_TIMEOUT");
    assert_eq!(timeout.kind, "const");
    assert_eq!(timeout.literal_value.as_deref(), Some("5000"));
    assert!(ts_out
        .symbols
        .iter()
        .any(|s| s.qualified_name == "Client.fetchData"));

    // GDScript
    let gd = r#"
extends Node
## Spec: GAM-030
const REQUIRED_ITEMS := 6
@export var LANE_WIDTH_MULT: float = 1.25

func _ready() -> void:
    pass

class Helper:
    func compute() -> int:
        return 1
"#;
    let gd_out = extract_file("scripts/level_friday.gd", gd).unwrap();
    let req_items = gd_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "REQUIRED_ITEMS")
        .expect("REQUIRED_ITEMS");
    assert_eq!(req_items.kind, "const");
    assert_eq!(req_items.literal_value.as_deref(), Some("6"));
    let lane = gd_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "LANE_WIDTH_MULT")
        .expect("LANE_WIDTH_MULT");
    assert_eq!(lane.literal_value.as_deref(), Some("1.25"));
    assert!(gd_out
        .symbols
        .iter()
        .any(|s| s.qualified_name == "Helper.compute"));
}

#[test]
fn data_extractors_json_toml_tres() {
    let json = r#"{
  "economy": {
    "gold_cap": 100
  }
}"#;
    let j_out = extract_file("data/balance.json", json).unwrap();
    let j_sym = j_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "economy.gold_cap")
        .expect("economy.gold_cap");
    assert_eq!(j_sym.literal_value.as_deref(), Some("100"));
    assert_eq!(j_sym.line_start, 3);

    let toml_src = r#"[balance]
max_hp = 250
hero_name = "Alice"
"#;
    let t_out = extract_file("data/balance.toml", toml_src).unwrap();
    let hp = t_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "balance.max_hp")
        .expect("balance.max_hp");
    assert_eq!(hp.literal_value.as_deref(), Some("250"));
    assert_eq!(hp.line_start, 2);

    let tres = r#"[gd_resource type="Resource" format=3]

[sub_resource type="Curve" id="Curve_abc"]
max_value = 42.0

[resource]
spawn_rate = 1.5
title = "Black Friday"
"#;
    let r_out = extract_file("data/level.tres", tres).unwrap();
    let sub = r_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "Curve_abc.max_value")
        .expect("Curve_abc.max_value");
    assert_eq!(sub.literal_value.as_deref(), Some("42.0"));
    assert_eq!(sub.line_start, 4);
    let sr = r_out
        .symbols
        .iter()
        .find(|s| s.qualified_name == "spawn_rate")
        .expect("spawn_rate");
    assert_eq!(sr.literal_value.as_deref(), Some("1.5"));
    assert_eq!(sr.line_start, 7);
}

#[test]
fn live_drift_rename_suggestion_anchor_shift_and_orphan_anchor() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("scripts")).unwrap();
    fs::create_dir_all(root.join("data")).unwrap();

    fs::write(
        root.join("scripts/level_friday.gd"),
        "extends Node\nconst LANE_WIDTH_MULT = 1.25\n# @spec GAM-030#R1\nfunc run():\n    pass\n",
    )
    .unwrap();
    fs::write(
        root.join("data/balance.json"),
        "{\n  \"economy\": {\n    \"gold_cap\": 100\n  }\n}\n",
    )
    .unwrap();

    let engine = S3d3Engine::init(root, false).unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "GAM-030".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Black Friday".into(),
                status: "implemented".into(),
                summary: "".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    engine
        .add_requirement("GAM-030", "R1", "MUST", "Run level cleanly", &[], "human")
        .unwrap();
    engine
        .set_param(
            "GAM-030",
            "LANE_WIDTH_MULT",
            "1.25",
            "float",
            Some("scripts/level_friday.gd::LANE_WIDTH_MULT"),
            "human",
        )
        .unwrap();
    engine
        .set_param(
            "GAM-030",
            "GOLD_CAP",
            "100",
            "int",
            Some("data/balance.json::economy.gold_cap"),
            "human",
        )
        .unwrap();

    // Clean initially
    let s1 = engine.sync(false).unwrap();
    assert_eq!(s1.indexed_files, 2);
    let s2 = engine.sync(false).unwrap();
    assert_eq!(s2.indexed_files, 0);
    assert_eq!(s2.unchanged_files, 2);

    let d0 = engine.drift(None).unwrap();
    assert!(d0.ok);
    assert!(engine.check().unwrap().ok);

    // Inserting blank lines shifts line numbers, but @spec anchor stays attached to `run`
    fs::write(
        root.join("scripts/level_friday.gd"),
        "\n\nextends Node\nconst LANE_WIDTH_MULT = 1.5\n\n# @spec GAM-030#R1\nfunc run():\n    pass\n",
    )
    .unwrap();
    let s3 = engine.sync(false).unwrap();
    assert_eq!(s3.indexed_files, 1);
    assert_eq!(s3.unchanged_files, 1);

    let view = engine.show_spec("GAM-030").unwrap();
    assert_eq!(view.code_anchors.len(), 1);
    assert_eq!(view.code_anchors[0].attached_symbol.as_deref(), Some("run"));
    assert_eq!(view.code_anchors[0].line_start, 6);

    // Param mismatch is caught with exact line number
    let d1 = engine.drift(Some("GAM-030")).unwrap();
    assert!(!d1.ok);
    let lane = d1
        .param_checks
        .iter()
        .find(|p| p.param_name == "LANE_WIDTH_MULT")
        .unwrap();
    assert_eq!(lane.status, ParamDriftStatus::Mismatch);
    assert_eq!(lane.actual_value.as_deref(), Some("1.5"));
    assert_eq!(lane.actual_line, Some(4));
    assert!(!engine.check().unwrap().ok);

    // Move symbol to another file -> MissingSymbol with relocation hint
    fs::write(
        root.join("scripts/level_friday.gd"),
        "extends Node\n# @spec NOPE-999\nfunc run():\n    pass\n",
    )
    .unwrap();
    fs::write(
        root.join("scripts/tuning.gd"),
        "const LANE_WIDTH_MULT = 1.25\n",
    )
    .unwrap();
    let d2 = engine.drift(None).unwrap();
    assert!(!d2.ok);
    let moved = d2
        .param_checks
        .iter()
        .find(|p| p.param_name == "LANE_WIDTH_MULT")
        .unwrap();
    assert_eq!(moved.status, ParamDriftStatus::MissingSymbol);
    assert!(moved
        .suggestion
        .as_deref()
        .unwrap_or("")
        .contains("scripts/tuning.gd:1"));
    assert_eq!(d2.orphan_anchors.len(), 1);
    assert_eq!(d2.orphan_anchors[0].spec_id, "NOPE-999");
}

#[test]
fn reverse_impact_follows_links_children_and_tests() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join("resource.py"), "GOLD_CAP = 100\n").unwrap();

    let engine = S3d3Engine::init(root, false).unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "RES-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Resources".into(),
                status: "implemented".into(),
                summary: "".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    engine
        .add_requirement("RES-001", "R1", "MUST", "Cap gold", &[], "human")
        .unwrap();
    engine
        .bind_code(
            "RES-001",
            "R1",
            "resource.py",
            "GOLD_CAP",
            "implements",
            "human",
        )
        .unwrap();
    engine
        .bind_code(
            "RES-001",
            "R1",
            "tests/test_res.py",
            "test_cap",
            "test",
            "human",
        )
        .unwrap();

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "SHOP-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Shop".into(),
                status: "draft".into(),
                summary: "Depends on [[RES-001#R1]]".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    engine
        .bind_code("SHOP-001", "", "tests/test_shop.py", "", "test", "human")
        .unwrap();

    let by_file = engine.impact("resource.py").unwrap();
    assert_eq!(by_file.target_kind, "file");
    assert_eq!(by_file.direct_specs, vec!["RES-001".to_string()]);
    assert_eq!(by_file.downstream_specs, vec!["SHOP-001".to_string()]);
    assert!(by_file
        .bound_tests
        .contains(&"tests/test_res.py::test_cap".to_string()));
    assert!(by_file
        .bound_tests
        .contains(&"tests/test_shop.py".to_string()));

    let by_sym = engine.impact("resource.py::GOLD_CAP").unwrap();
    assert_eq!(by_sym.target_kind, "symbol");
    assert_eq!(by_sym.direct_specs, vec!["RES-001".to_string()]);
    assert_eq!(by_sym.downstream_specs, vec!["SHOP-001".to_string()]);
}
