use s3d3_core::db::SCHEMA_VERSION;
use s3d3_core::git::render_textconv;
use s3d3_core::mcp::handle_jsonrpc;
use s3d3_core::model::{Author, CompactOptions, OpStatus, OpType, SubmitOpRequest};
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;
use serde_json::json;
use tempfile::TempDir;

#[test]
fn track_a_ideas_graph_landing_provenance_and_confidence() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();
    assert_eq!(SCHEMA_VERSION, 5);

    // Create two target specs
    for (id, title) in [("UI-001", "HUD Panel"), ("CORE-001", "Core State")] {
        engine
            .add_spec(
                &UpsertSpecInput {
                    id: id.to_string(),
                    parent_id: None,
                    spec_kind: "spec".to_string(),
                    title: title.to_string(),
                    status: "agreed".to_string(),
                    summary: format!("Summary for {id}"),
                    body: String::new(),
                    sort_order: 0,
                    git_commit_sha: None,
                },
                "test",
            )
            .unwrap();
    }

    // 1. Submit a structured requirement op and compact -> auto landed_on with rev_id
    let op_res = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::New,
            target_spec_id: Some("UI-001".to_string()),
            target_req_key: Some("R1".to_string()),
            title: None,
            payload_json: json!({ "kind": "MUST", "text": "Show health bar" }).to_string(),
            raw_text: "Add health bar to [[CORE-001]] and [[UI-001]]".to_string(),
            author: Author::Human,
        })
        .unwrap();
    let op_id = op_res.op.op_id;
    let rep = engine
        .compact(&CompactOptions {
            spec_id: None,
            cooldown_secs: None,
            force: true,
        })
        .unwrap();
    assert_eq!(rep.ops_compacted, 1);

    let edges = engine.ideas_for_spec("UI-001").unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e.src_op_id == op_id && e.relation == "landed_on" && e.rev_id.is_some()),
        "expected landed_on edge with rev_id, got {:?}",
        edges
    );

    // 2. Submit an untargeted multi-spec idea and land it across both UI-001 and CORE-001
    let multi = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: None,
            target_req_key: None,
            title: None,
            payload_json: "{}".to_string(),
            raw_text: "Sync HUD health with [[CORE-001]] and [[UI-001]]".to_string(),
            author: Author::Human,
        })
        .unwrap();
    let multi_id = multi.op.op_id;
    let landed = engine
        .land_idea(
            multi_id,
            &["UI-001".to_string(), "CORE-001".to_string()],
            "INFERRED",
            0.85,
        )
        .unwrap();
    assert_eq!(landed.len(), 2);

    // Idea↔Idea link
    engine
        .link_idea(multi_id, "idea", &op_id.to_string(), "spawned_from", "EXTRACTED", 1.0)
        .unwrap();

    let ig = engine.idea_graph().unwrap();
    let node = ig.nodes.iter().find(|n| n.op_id == multi_id).unwrap();
    assert_eq!(node.status, OpStatus::Compacted);
    assert!(node.landed_specs.contains(&"UI-001".to_string()));
    assert!(node.landed_specs.contains(&"CORE-001".to_string()));
    assert!(node
        .linked_ideas
        .contains(&format!("spawned_from:{op_id}")));
    assert!(ig.spec_to_ideas["CORE-001"].contains(&multi_id));

    // MCP tools: s3d3_idea_graph & s3d3_link_idea
    let g_resp = handle_jsonrpc(
        &engine,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "s3d3_idea_graph", "arguments": { "spec_id": "CORE-001" } }
        }),
    )
    .unwrap();
    let g_text = g_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(g_text.contains(&format!("op#{multi_id}")));
    assert!(g_text.contains("landed_on"));

    let l_resp = handle_jsonrpc(
        &engine,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "s3d3_link_idea",
                "arguments": {
                    "op_id": multi_id,
                    "dst_kind": "spec",
                    "dst_id": "UI-001",
                    "relation": "relates_to",
                    "confidence": "AMBIGUOUS",
                    "confidence_score": 0.5
                }
            }
        }),
    )
    .unwrap();
    assert!(l_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("AMBIGUOUS"));
}

#[test]
fn track_a_schema_v2_to_v3_migration_and_readonly_compat() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_v2.db");
    {
        let conn = s3d3_core::db::open_spec_db(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS idea_edges;
             ALTER TABLE pending_ops DROP COLUMN confidence;
             ALTER TABLE pending_ops DROP COLUMN confidence_score;
             ALTER TABLE code_bindings DROP COLUMN confidence;
             ALTER TABLE code_bindings DROP COLUMN confidence_score;
             INSERT INTO specs VALUES ('OLD-1', NULL, 'spec', 'Legacy Spec', 'agreed', 'Old summary', '', 0, 'h', NULL, 1, 1);
             INSERT INTO pending_ops (op_type, target_spec_id, raw_text, created_at) VALUES ('note', 'OLD-1', 'Legacy note', 1);
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }

    // Read-only textconv must succeed on v2 DB without confidence columns or idea_edges
    let txt = render_textconv(&db_path).unwrap();
    assert!(txt.contains("OLD-1"));
    assert!(txt.contains("Legacy note"));

    // Opening normally migrates to v3 cleanly
    let migrated = s3d3_core::db::open_spec_db(&db_path).unwrap();
    let ver: i32 = migrated
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 5);
    assert!(s3d3_core::db::has_table(&migrated, "attachments").unwrap());
    assert!(s3d3_core::db::has_table(&migrated, "op_attachments").unwrap());
    assert!(s3d3_core::db::has_table(&migrated, "spec_attachments").unwrap());
    assert!(s3d3_core::db::has_table(&migrated, "idea_edges").unwrap());
    assert!(s3d3_core::db::has_column(&migrated, "pending_ops", "confidence").unwrap());
    assert!(s3d3_core::db::has_column(&migrated, "pending_ops", "title").unwrap());
    assert!(s3d3_core::db::has_column(&migrated, "code_bindings", "confidence").unwrap());
}

struct MockTitleLlm;

impl s3d3_core::llm::LlmClient for MockTitleLlm {
    fn complete_json(&self, _system: &str, user_prompt: &str) -> s3d3_core::error::Result<String> {
        let v: serde_json::Value = serde_json::from_str(user_prompt).unwrap();
        let arr = v["ideas"].as_array().unwrap();
        let titles: Vec<serde_json::Value> = arr
            .iter()
            .map(|item| {
                json!({
                    "op_id": item["op_id"],
                    "title": format!("Auto summary for #{}", item["op_id"])
                })
            })
            .collect();
        Ok(json!({ "titles": titles }).to_string())
    }
}

#[test]
fn track_a_idea_titles_reject_edges_spec_edges_and_auto_title() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();
    assert_eq!(SCHEMA_VERSION, 5);

    for (id, parent, summary) in [
        ("ROOT-1", None, "Root spec linking [[ADR-006]]"),
        ("ADR-006", Some("ROOT-1"), "Prior decision"),
    ] {
        engine
            .add_spec(
                &UpsertSpecInput {
                    id: id.to_string(),
                    parent_id: parent.map(str::to_string),
                    spec_kind: "spec".to_string(),
                    title: id.to_string(),
                    status: "standing".to_string(),
                    summary: summary.to_string(),
                    body: String::new(),
                    sort_order: 0,
                    git_commit_sha: None,
                },
                "test",
            )
            .unwrap();
    }

    // 1. Optional title + FTS search
    let titled = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: Some("ROOT-1".to_string()),
            target_req_key: None,
            title: Some("Custom Searchable Idea Title".to_string()),
            payload_json: "{}".to_string(),
            raw_text: "Details body".to_string(),
            author: Author::Human,
        })
        .unwrap();
    assert_eq!(titled.op.title, "Custom Searchable Idea Title");
    let hits = engine.search("Searchable", 5).unwrap();
    assert!(hits.iter().any(|h| h.entity_kind == "pending_op"));

    // 2. Untitled op -> reject with blocker ADR-006 creates rejected_by edge
    let untitled = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: None,
            target_req_key: None,
            title: None,
            payload_json: "{}".to_string(),
            raw_text: "Bring back hidden panel".to_string(),
            author: Author::Human,
        })
        .unwrap();
    engine
        .resolve_op(untitled.op.op_id, "reject", Some("conflicts with ADR-006"))
        .unwrap();

    let ig = engine.idea_graph().unwrap();
    assert!(
        ig.edges.iter().any(|e| e.src_op_id == untitled.op.op_id
            && e.relation == "rejected_by"
            && e.dst_kind == "spec"
            && e.dst_id == "ADR-006"),
        "expected rejected_by edge to ADR-006, got {:?}",
        ig.edges
    );
    assert!(
        ig.spec_edges
            .iter()
            .any(|se| se.src == "ROOT-1" && se.dst == "ADR-006" && se.kind == "parent"),
        "expected parent spec_edge ROOT-1 -> ADR-006, got {:?}",
        ig.spec_edges
    );

    // 3. Auto-title populates untitled ideas and skips already-titled ideas
    let rep = engine.auto_title_ideas_with_client(None, &MockTitleLlm).unwrap();
    assert_eq!(rep.updated_count, 1);
    assert_eq!(rep.skipped_count, 1);
    assert_eq!(rep.titles[0].0, untitled.op.op_id);
    let updated_ops = engine.list_ops(None, None).unwrap();
    let check_op = updated_ops
        .iter()
        .find(|o| o.op_id == untitled.op.op_id)
        .unwrap();
    assert_eq!(
        check_op.title,
        format!("Auto summary for #{}", untitled.op.op_id)
    );
}

#[test]
fn schema_v5_attachments_dedup_limits_and_propagation() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();
    assert_eq!(SCHEMA_VERSION, 5);

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "UI-ATT".to_string(),
                parent_id: None,
                spec_kind: "spec".to_string(),
                title: "Image Spec".to_string(),
                status: "draft".to_string(),
                summary: "Has image".to_string(),
                body: String::new(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();

    // Minimal valid-looking PNG header bytes
    let png_bytes = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3, 4];

    // 1. Reject disallowed MIME (SVG)
    assert!(engine
        .store_attachment("evil.svg", "image/svg+xml", b"<svg/>")
        .is_err());

    // 2. Store & deduplicate identical bytes
    let m1 = engine
        .store_attachment("shot.png", "image/png", &png_bytes)
        .unwrap();
    let m2 = engine
        .store_attachment("shot_copy.png", "image/png", &png_bytes)
        .unwrap();
    assert_eq!(m1.id, m2.id);

    // 3. Enforce size limit (2 MB default)
    let too_big = vec![0u8; 2 * 1024 * 1024 + 10];
    assert!(engine
        .store_attachment("huge.png", "image/png", &too_big)
        .is_err());

    // 4. Attach to idea -> compact propagates to spec_attachments
    let op = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::New,
            target_spec_id: Some("UI-ATT".to_string()),
            target_req_key: Some("R1".to_string()),
            title: Some("With screenshot".to_string()),
            payload_json: json!({ "kind": "MUST", "text": "Match layout" }).to_string(),
            raw_text: format!("See ![shot](s3d3://att/{})", m1.id),
            author: Author::Human,
        })
        .unwrap();
    engine
        .attach_to_op(op.op.op_id, std::slice::from_ref(&m1.id))
        .unwrap();
    assert_eq!(engine.list_op_attachments(op.op.op_id).unwrap().len(), 1);

    engine
        .compact(&CompactOptions {
            spec_id: None,
            cooldown_secs: None,
            force: true,
        })
        .unwrap();

    let spec_atts = engine.list_spec_attachments("UI-ATT").unwrap();
    assert_eq!(spec_atts.len(), 1);
    assert_eq!(spec_atts[0].id, m1.id);

    // 5. render_textconv lists metadata without dumping raw binary
    let txt = render_textconv(&engine.config.spec_db_path(dir.path())).unwrap();
    assert!(txt.contains(&format!("attachment {}: shot.png", m1.id)));
}
