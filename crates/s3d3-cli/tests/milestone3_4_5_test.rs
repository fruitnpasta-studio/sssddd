use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use s3d3_core::config::Config;
use s3d3_core::model::{Author, CompactOptions, OpStatus, OpType, SubmitOpRequest};
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;
use serde_json::{json, Value};
use tempfile::TempDir;
use tiny_http::{Header, Response, Server, StatusCode};

const BIN: &str = env!("CARGO_BIN_EXE_s3d3");

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

#[test]
fn mcp_stdio_round_trip_full_read_write_advise() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join("resource.py"), "GOLD_CAP = 100\n").unwrap();
    S3d3Engine::init(root, false).unwrap();

    let mut child = Command::new(BIN)
        .args(["mcp", "--root"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn s3d3 mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let mut send = |msg: Value| -> Option<Value> {
        let line = serde_json::to_string(&msg).unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        if msg.get("id").is_none() {
            return None;
        }
        let mut resp_line = String::new();
        stdout.read_line(&mut resp_line).unwrap();
        Some(serde_json::from_str(resp_line.trim()).expect("valid JSON-RPC response"))
    };

    // 1. initialize + notification
    let init = send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2024-11-05" }
    }))
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "s3d3");
    let instr = init["result"]["instructions"].as_str().unwrap_or("");
    assert!(instr.contains("s3d3_submit_op"), "instructions missing s3d3_submit_op");
    assert!(instr.contains("PRIOR_DECISIONS"), "instructions missing PRIOR_DECISIONS");
    assert!(init["result"]["capabilities"]["prompts"].is_object());
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    // 1b. prompts/list & prompts/get
    let plist = send(json!({ "jsonrpc": "2.0", "id": 10, "method": "prompts/list" })).unwrap();
    assert_eq!(plist["result"]["prompts"].as_array().unwrap().len(), 3);
    let pget = send(json!({
        "jsonrpc": "2.0", "id": 11, "method": "prompts/get",
        "params": { "name": "sdd-capture-idea", "arguments": { "idea": "Add dark mode" } }
    }))
    .unwrap();
    assert!(pget["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("Add dark mode"));

    // 2. tools/list
    let tools = send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
    let tool_list = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tool_list.len(), 16);

    // 2b. submit an untargeted idea and verify s3d3_list_ops finds it
    let untarg = send(json!({
        "jsonrpc": "2.0", "id": 20, "method": "tools/call",
        "params": {
            "name": "s3d3_submit_op",
            "arguments": {
                "op_type": "note",
                "raw_text": "Loose untargeted idea",
                "author": "human"
            }
        }
    }))
    .unwrap();
    assert_eq!(untarg["result"]["isError"], false);

    let listed = send(json!({
        "jsonrpc": "2.0", "id": 21, "method": "tools/call",
        "params": {
            "name": "s3d3_list_ops",
            "arguments": { "status": "pending", "untargeted_only": true }
        }
    }))
    .unwrap();
    assert_eq!(listed["result"]["isError"], false);
    assert!(listed["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Loose untargeted idea"));

    // 3. submit NEW spec op + compact
    let sub = send(json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {
            "name": "s3d3_submit_op",
            "arguments": {
                "op_type": "new",
                "target_spec_id": "RES-001",
                "payload": { "title": "Resources", "status": "agreed", "summary": "Gold cap" },
                "author": "agent"
            }
        }
    }))
    .unwrap();
    assert_eq!(sub["result"]["isError"], false);

    let cmp = send(json!({
        "jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": { "name": "s3d3_compact", "arguments": { "force": true } }
    }))
    .unwrap();
    assert_eq!(cmp["result"]["isError"], false);

    // 4. bind + context + impact + verify
    let bind = send(json!({
        "jsonrpc": "2.0", "id": 5, "method": "tools/call",
        "params": {
            "name": "s3d3_bind",
            "arguments": {
                "spec_id": "RES-001",
                "target_path": "resource.py",
                "target_symbol": "GOLD_CAP",
                "binding_kind": "implements"
            }
        }
    }))
    .unwrap();
    assert_eq!(bind["result"]["isError"], false);

    let ctx = send(json!({
        "jsonrpc": "2.0", "id": 6, "method": "tools/call",
        "params": { "name": "s3d3_context", "arguments": { "id": "RES-001" } }
    }))
    .unwrap();
    assert_eq!(ctx["result"]["isError"], false);
    let ctx_text = ctx["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ctx_text.contains("GOLD_CAP"));
    assert!(ctx_text.len() < 600, "compact context too large: {}", ctx_text.len());

    let imp = send(json!({
        "jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": { "name": "s3d3_impact", "arguments": { "target": "resource.py" } }
    }))
    .unwrap();
    assert_eq!(imp["result"]["isError"], false);

    let ver = send(json!({
        "jsonrpc": "2.0", "id": 8, "method": "tools/call",
        "params": { "name": "s3d3_verify", "arguments": {} }
    }))
    .unwrap();
    assert_eq!(ver["result"]["isError"], false);
    let ver_text = ver["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ver_text.starts_with("OK |"), "unexpected verify text: {ver_text}");
    assert!(ver_text.len() < 200, "compact verify too large: {}", ver_text.len());

    // 5. Batch submit_op with inline compact: true (1 round-trip!)
    let batch = send(json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": {
            "name": "s3d3_submit_op",
            "arguments": {
                "ops": [
                    {
                        "op_type": "new",
                        "target_spec_id": "RES-001",
                        "target_req_key": "R1",
                        "payload": { "kind": "MUST", "text": "Cap gold at 100" }
                    },
                    {
                        "op_type": "new",
                        "target_spec_id": "RES-001",
                        "target_req_key": "R2",
                        "payload": { "kind": "SHOULD", "text": "Log gold changes" }
                    }
                ],
                "compact": true,
                "force": true
            }
        }
    }))
    .unwrap();
    assert_eq!(batch["result"]["isError"], false);
    let batch_text = batch["result"]["content"][0]["text"].as_str().unwrap();
    assert!(batch_text.contains("queued 2 op(s)"));
    assert!(batch_text.contains("2 ok"));

    let ctx2 = send(json!({
        "jsonrpc": "2.0", "id": 10, "method": "tools/call",
        "params": { "name": "s3d3_context", "arguments": { "id": "RES-001" } }
    }))
    .unwrap();
    let ctx2_text = ctx2["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ctx2_text.contains("R1 [MUST]: Cap gold at 100"));
    assert!(ctx2_text.contains("R2 [SHOULD]: Log gold changes"));

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
}

fn spawn_mock_llm_server(reply_content: String) -> String {
    let server = Server::http("127.0.0.1:0").unwrap();
    let addr = server.server_addr().to_ip().unwrap();
    thread::spawn(move || {
        if let Some(req) = server.incoming_requests().next() {
            let body = serde_json::to_vec(&json!({
                "choices": [{ "message": { "content": reply_content } }]
            }))
            .unwrap();
            let resp = Response::from_data(body)
                .with_status_code(StatusCode(200))
                .with_header(
                    Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
            let _ = req.respond(resp);
        }
    });
    format!("http://{addr}/v1/chat/completions")
}

#[test]
fn llm_semantic_compaction_merge_and_conflict() {
    // 1. Merge case
    let dir1 = TempDir::new().unwrap();
    let root1 = dir1.path();
    let merge_reply = r#"```json
{
  "action": "merge",
  "title": "Character",
  "status": "agreed",
  "summary": "Hero stats consolidated",
  "body": null,
  "upsert_requirements": [{"req_key": "R1", "kind": "MUST", "text": "Hero starts with 100 stamina"}],
  "delete_requirements": [],
  "upsert_params": [{"name": "MAX_STAMINA", "expected_value": "100", "value_type": "int", "bind_target": null}],
  "conflict_reason": null
}
```"#;
    let endpoint1 = spawn_mock_llm_server(merge_reply.to_string());
    {
        let engine = S3d3Engine::init(root1, false).unwrap();
        let mut cfg = Config::load(root1).unwrap();
        cfg.compactor.llm_enabled = true;
        cfg.compactor.llm_endpoint = Some(endpoint1);
        cfg.compactor.llm_model = Some("mock-model".into());
        cfg.save(root1).unwrap();
        engine
            .add_spec(
                &UpsertSpecInput {
                    id: "CHAR-001".into(),
                    parent_id: None,
                    spec_kind: "spec".into(),
                    title: "Character".into(),
                    status: "draft".into(),
                    summary: "Initial".into(),
                    body: "".into(),
                    sort_order: 0,
                    git_commit_sha: None,
                },
                "human",
            )
            .unwrap();
        engine
            .submit_op(&SubmitOpRequest {
                op_type: OpType::Note,
                target_spec_id: Some("CHAR-001".into()),
                target_req_key: None,
            title: None,
                payload_json: "{}".into(),
                raw_text: "Add 100 starting stamina".into(),
                author: Author::Human,
            })
            .unwrap();
    }

    let engine = S3d3Engine::open(root1).unwrap();
    let pre_rev = engine.revisions("CHAR-001").unwrap()[0].rev_id;
    let rep = engine
        .compact_llm(&CompactOptions {
            spec_id: Some("CHAR-001".into()),
            cooldown_secs: Some(0),
            force: true,
        })
        .unwrap();
    assert_eq!(rep.mode, "llm");
    assert_eq!(rep.ops_compacted, 1);
    assert_eq!(rep.conflicts_found, 0);

    let view = engine.show_spec("CHAR-001").unwrap();
    assert!(view.requirements.contains_key("R1"));
    assert!(view.params.contains_key("MAX_STAMINA"));
    assert_eq!(engine.revisions("CHAR-001").unwrap()[0].actor, "compactor_llm");

    // Rollback cleanly reverts LLM consolidation
    engine.rollback("CHAR-001", pre_rev).unwrap();
    let rolled = engine.show_spec("CHAR-001").unwrap();
    assert!(rolled.requirements.is_empty());

    // 2. Conflict case
    let dir2 = TempDir::new().unwrap();
    let root2 = dir2.path();
    let conflict_reply = r#"{
        "action": "conflict",
        "conflict_reason": "Note contradicts canonical max HP"
    }"#;
    let endpoint2 = spawn_mock_llm_server(conflict_reply.to_string());
    {
        let engine = S3d3Engine::init(root2, false).unwrap();
        let mut cfg = Config::load(root2).unwrap();
        cfg.compactor.llm_enabled = true;
        cfg.compactor.llm_endpoint = Some(endpoint2);
        cfg.save(root2).unwrap();
        engine
            .submit_op(&SubmitOpRequest {
                op_type: OpType::Note,
                target_spec_id: Some("CHAR-001".into()),
                target_req_key: None,
            title: None,
                payload_json: "{}".into(),
                raw_text: "Set HP to both 50 and 200".into(),
                author: Author::Human,
            })
            .unwrap();
    }
    let engine2 = S3d3Engine::open(root2).unwrap();
    let rep2 = engine2
        .compact_llm(&CompactOptions {
            spec_id: None,
            cooldown_secs: Some(0),
            force: true,
        })
        .unwrap();
    assert_eq!(rep2.conflicts_found, 1);
    let conflicted = engine2.list_ops(Some(OpStatus::Conflict), None).unwrap();
    assert_eq!(conflicted.len(), 1);

    // 3. Untargeted idea auto-routing case (spawns new child spec under CHAR-001)
    let dir3 = TempDir::new().unwrap();
    let root3 = dir3.path();
    let route_reply = r#"{
        "action": "merge",
        "target_spec_id": "NEW-UI",
        "parent_id": "CHAR-001",
        "title": "Character UI",
        "status": "draft",
        "summary": "HUD elements for hero",
        "upsert_requirements": [{"req_key": "R1", "kind": "MUST", "text": "Show stamina bar"}]
    }"#;
    let endpoint3 = spawn_mock_llm_server(route_reply.to_string());
    {
        let engine = S3d3Engine::init(root3, false).unwrap();
        let mut cfg = Config::load(root3).unwrap();
        cfg.compactor.llm_enabled = true;
        cfg.compactor.llm_endpoint = Some(endpoint3);
        cfg.save(root3).unwrap();
        engine
            .add_spec(
                &UpsertSpecInput {
                    id: "CHAR-001".into(),
                    parent_id: None,
                    spec_kind: "spec".into(),
                    title: "Character".into(),
                    status: "agreed".into(),
                    summary: "Hero".into(),
                    body: "".into(),
                    sort_order: 0,
                    git_commit_sha: None,
                },
                "human",
            )
            .unwrap();
        engine
            .submit_op(&SubmitOpRequest {
                op_type: OpType::Note,
                target_spec_id: None,
                target_req_key: None,
            title: None,
                payload_json: "{}".into(),
                raw_text: "Add a stamina bar HUD for the character".into(),
                author: Author::Human,
            })
            .unwrap();
    }
    let engine3 = S3d3Engine::open(root3).unwrap();
    let rep3 = engine3
        .compact_llm(&CompactOptions {
            spec_id: None,
            cooldown_secs: Some(0),
            force: true,
        })
        .unwrap();
    assert_eq!(rep3.ops_compacted, 1);
    assert_eq!(rep3.conflicts_found, 0);
    let routed = engine3.show_spec("NEW-UI").unwrap();
    assert_eq!(
        routed.spec.as_ref().and_then(|s| s.parent_id.as_deref()),
        Some("CHAR-001")
    );
    assert!(routed.requirements.contains_key("R1"));
    let all_ops3 = engine3.list_ops(Some(OpStatus::Compacted), Some("NEW-UI")).unwrap();
    assert_eq!(all_ops3.len(), 1);
}

#[test]
fn http_server_webui_api_file_guard_and_streamable_mcp() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join("resource.py"), "GOLD_CAP = 100\n").unwrap();
    S3d3Engine::init(root, false).unwrap();

    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let base = format!("http://{addr}");

    let _guard = ChildGuard(
        Command::new(BIN)
            .args(["serve", "--root"])
            .arg(root)
            .args(["--addr", &addr])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn s3d3 serve"),
    );

    // Wait until /api/health responds
    let mut ready = false;
    for _ in 0..40 {
        if ureq::get(&format!("{base}/api/health")).call().is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "s3d3 serve did not become ready on {base}");

    // 1. WebUI HTML
    let html = ureq::get(&format!("{base}/"))
        .call()
        .unwrap()
        .into_string()
        .unwrap();
    assert!(html.contains("Split View"));
    assert!(html.contains("Ideas List"));
    assert!(html.contains("⌘I"));
    assert!(html.contains("Git Diff"));
    assert!(html.contains("mindmap-svg"));
    assert!(html.contains("div-left"));
    assert!(html.contains("div-mid"));
    assert!(html.contains("div-right"));
    assert!(html.contains("div-grip"));
    assert!(html.contains("Atkinson Hyperlegible Mono"));
    assert!(html.contains("btn-options"));
    assert!(html.contains("☰"));
    assert!(html.contains("data-theme"));
    assert!(html.contains("no-left"));
    assert!(html.contains("syncLayout"));
    assert!(!html.contains("nav-gov"));
    assert!(html.contains("openAddPrincipleModal"));
    assert!(html.contains("openAddAdrModal"));
    assert!(!html.contains("+ New Spec"));

    // 2. Create spec via API + verify tree
    let created: Value = ureq::post(&format!("{base}/api/specs"))
        .send_json(json!({
            "id": "RES-001",
            "title": "Resources",
            "status": "agreed",
            "summary": "Gold economy"
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(created["id"], "RES-001");

    let tree: Value = ureq::get(&format!("{base}/api/tree"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(tree[0]["id"], "RES-001");

    // 3. File viewer works for repo files and blocks traversal
    let file_resp: Value = ureq::get(&format!("{base}/api/file?path=resource.py&line=1"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(file_resp["total_lines"], 1);
    let traversal = ureq::get(&format!("{base}/api/file?path=../../etc/passwd")).call();
    match traversal {
        Err(ureq::Error::Status(code, _)) => assert!(code == 400 || code == 403 || code == 404),
        Ok(_) => panic!("path traversal must be blocked"),
        Err(e) => panic!("unexpected error: {e}"),
    }

    // 4. Streamable HTTP /mcp endpoint
    let mcp_resp: Value = ureq::post(&format!("{base}/mcp"))
        .send_json(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list"
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(mcp_resp["result"]["tools"].as_array().unwrap().len(), 16);

    // 5. Offline prior-decision overlaps endpoint + governance endpoint
    let overlaps: Value = ureq::get(&format!("{base}/api/overlaps?q=gold+economy"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert!(overlaps.is_array());

    let gov: Value = ureq::get(&format!("{base}/api/governance"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert!(gov["principles"].is_array());
    assert!(gov["adrs"].is_array());
}

#[test]
fn principles_adrs_auto_inject_and_overlap_guard() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "RES-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Resources".into(),
                status: "agreed".into(),
                summary: "Economy".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "P1".into(),
                parent_id: None,
                spec_kind: "principle".into(),
                title: "Rust Single Static Binary".into(),
                status: "standing".into(),
                summary: "Always run on Rust as a single static binary with zero runtime deps.".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "ADR-001".into(),
                parent_id: None,
                spec_kind: "adr".into(),
                title: "Dual SQLite Storage".into(),
                status: "standing".into(),
                summary: "Track s3d3.db in Git and keep AST cache in gitignored .s3d3/cache.db.".into(),
                body: "Context: ...".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();

    // Unified tree includes specs, principles, and ADRs with spec_kind preserved
    let tree = engine.tree().unwrap();
    assert_eq!(tree.len(), 3);
    let ids: Vec<&str> = tree.iter().map(|n| n.id.as_str()).collect();
    assert!(ids.contains(&"RES-001"));
    assert!(ids.contains(&"P1"));
    assert!(ids.contains(&"ADR-001"));
    assert_eq!(
        tree.iter().find(|n| n.id == "P1").unwrap().spec_kind,
        "principle"
    );
    assert_eq!(
        tree.iter().find(|n| n.id == "ADR-001").unwrap().spec_kind,
        "adr"
    );

    // Context pack auto-injects principles
    let pack = engine.context_pack("RES-001", 0, false).unwrap();
    assert_eq!(pack.principles.len(), 1);
    assert_eq!(pack.principles[0].id, "P1");

    // Submitting an idea contradicting P1 surfaces [PRINCIPLE] overlap
    let sub = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: None,
            target_req_key: None,
            title: None,
            payload_json: "{}".into(),
            raw_text: "switch from Rust binary to Python script".into(),
            author: Author::Human,
        })
        .unwrap();
    assert!(sub
        .prior_decisions
        .iter()
        .any(|p| p.spec_id == "P1" && p.kind == "principle"));
}

#[test]
fn offline_prior_decision_overlap_detects_active_and_removed_reqs() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "UI-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "WebUI Layout".into(),
                status: "implemented".into(),
                summary: "Main interface".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    engine
        .add_requirement(
            "UI-001",
            "R1",
            "MUST",
            "Hide the left panel in Ideas List and Split View",
            &[],
            "human",
        )
        .unwrap();

    // Unaware conflict query ("where is the left panel?") catches active req with date + rev#
    let sub1 = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: None,
            target_req_key: None,
            title: None,
            payload_json: "{}".into(),
            raw_text: "where is the left panel?".into(),
            author: Author::Human,
        })
        .unwrap();
    assert!(!sub1.prior_decisions.is_empty());
    let pd = &sub1.prior_decisions[0];
    assert_eq!(pd.spec_id, "UI-001");
    assert_eq!(pd.req_key.as_deref(), Some("R1"));
    assert_eq!(pd.kind, "active_req");
    assert!(pd.rev_id.is_some());
    assert_eq!(pd.decided_date.len(), 10); // YYYY-MM-DD
    assert!(pd.matched_terms.contains(&"left".to_string()));
    assert!(pd.matched_terms.contains(&"panel".to_string()));

    // Remove the requirement, then query again -> catches removed_req from revisions!
    s3d3_core::repo::delete_requirement(&engine.spec_db, "UI-001", "R1", "human").unwrap();
    let sub2 = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: None,
            target_req_key: None,
            title: None,
            payload_json: "{}".into(),
            raw_text: "can I bring back the left panel".into(),
            author: Author::Human,
        })
        .unwrap();
    assert!(sub2
        .prior_decisions
        .iter()
        .any(|p| p.kind == "removed_req" && p.spec_id == "UI-001" && p.req_key.as_deref() == Some("R1")));
}

#[test]
fn multi_provider_llm_wire_formats_and_secret_store() {
    use s3d3_core::llm::{
        mask_api_key, parse_provider_response, LlmProvider, ProviderLlmClient, UpdateLlmConfigInput,
    };

    // 1. Wire format request + response parsing for all 5 providers
    let cases = [
        (
            LlmProvider::OpenAi,
            None,
            "https://api.openai.com/v1/chat/completions",
            ("Authorization", "Bearer sk-test-1234"),
            json!({ "choices": [{ "message": { "content": "```json\n{\"ok\":true}\n```" } }] }),
        ),
        (
            LlmProvider::Gemini,
            None,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent",
            ("x-goog-api-key", "sk-test-1234"),
            json!({ "candidates": [{ "content": { "parts": [{ "text": "{\"ok\":true}" }] } }] }),
        ),
        (
            LlmProvider::Claude,
            None,
            "https://api.anthropic.com/v1/messages",
            ("x-api-key", "sk-test-1234"),
            json!({ "content": [{ "type": "text", "text": "{\"ok\":true}" }] }),
        ),
        (
            LlmProvider::Bedrock,
            None,
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/anthropic.claude-3-5-haiku-20241022-v1%3A0/converse",
            ("Authorization", "Bearer sk-test-1234"),
            json!({ "output": { "message": { "content": [{ "text": "{\"ok\":true}" }] } } }),
        ),
        (
            LlmProvider::Azure,
            Some("https://myres.openai.azure.com".to_string()),
            "https://myres.openai.azure.com/openai/deployments/gpt-4o-mini/chat/completions?api-version=2024-10-21",
            ("api-key", "sk-test-1234"),
            json!({ "choices": [{ "message": { "content": "{\"ok\":true}" } }] }),
        ),
    ];

    for (prov, ep, expected_url, expected_hdr, mock_resp) in cases {
        let client = ProviderLlmClient {
            provider: prov,
            model: prov.default_model().to_string(),
            endpoint: ep,
            region: prov.default_region().to_string(),
            api_version: prov.default_api_version().to_string(),
            api_key: Some("sk-test-1234".to_string()),
        };
        let (url, headers, _body) = client.build_request("sys", "usr").unwrap();
        assert_eq!(url, expected_url, "url mismatch for {prov}");
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == expected_hdr.0 && v == expected_hdr.1),
            "missing header {:?} for {prov}, got {:?}",
            expected_hdr,
            headers
        );
        let parsed = parse_provider_response(prov, &mock_resp).unwrap();
        assert_eq!(parsed, "{\"ok\":true}");
    }

    // 2. Secret store round-trip, masking, preservation on empty key, and clear
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();
    let raw_secret = "sk-super-secret-value-9a2f";
    assert_eq!(mask_api_key(raw_secret), "sk-s...9a2f");

    let saved = engine
        .update_llm_config(&UpdateLlmConfigInput {
            active_provider: "claude".into(),
            api_key: Some(raw_secret.into()),
            clear_key: false,
            model: Some("claude-sonnet-4-20250514".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(saved.active_provider, "claude");
    let serialized = serde_json::to_string(&saved).unwrap();
    assert!(!serialized.contains(raw_secret), "raw API key must never be returned");
    let claude = saved.providers.iter().find(|p| p.provider == "claude").unwrap();
    assert!(claude.has_key);
    assert_eq!(claude.key_source, "secrets_file");
    assert_eq!(claude.key_masked.as_deref(), Some("sk-s...9a2f"));

    // Updating model with blank key keeps saved key intact
    let updated = engine
        .update_llm_config(&UpdateLlmConfigInput {
            active_provider: "claude".into(),
            api_key: Some("".into()),
            clear_key: false,
            model: Some("claude-3-5-haiku-latest".into()),
            ..Default::default()
        })
        .unwrap();
    let claude2 = updated.providers.iter().find(|p| p.provider == "claude").unwrap();
    assert!(claude2.has_key);
    assert_eq!(claude2.model, "claude-3-5-haiku-latest");

    // Clear key removes saved secret
    let cleared = engine
        .update_llm_config(&UpdateLlmConfigInput {
            active_provider: "claude".into(),
            api_key: None,
            clear_key: true,
            ..Default::default()
        })
        .unwrap();
    let claude3 = cleared.providers.iter().find(|p| p.provider == "claude").unwrap();
    assert_ne!(claude3.key_source, "secrets_file");

    // HTTP endpoint test via spawned s3d3 serve (never echoes raw key)
    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let base = format!("http://{addr}");
    let _guard = ChildGuard(
        Command::new(BIN)
            .args(["serve", "--root"])
            .arg(dir.path())
            .args(["--addr", &addr])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn s3d3 serve"),
    );
    let mut ready = false;
    for _ in 0..40 {
        if ureq::get(&format!("{base}/api/health")).call().is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "s3d3 serve did not become ready on {base}");

    let post_resp: Value = ureq::post(&format!("{base}/api/llm/config"))
        .send_json(json!({
            "active_provider": "gemini",
            "api_key": "AIzaSy-secret-token-7777",
            "model": "gemini-2.5-flash"
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(post_resp["active_provider"], "gemini");
    assert!(!post_resp.to_string().contains("AIzaSy-secret-token-7777"));

    let get_resp: Value = ureq::get(&format!("{base}/api/llm/config"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(get_resp["active_provider"], "gemini");
    assert!(!get_resp.to_string().contains("AIzaSy-secret-token-7777"));
}

#[test]
fn multi_repo_routing_folder_browser_and_loopback_security() {
    let home_dir = TempDir::new().unwrap();
    let repo_a = TempDir::new().unwrap();
    let repo_b = TempDir::new().unwrap();
    let repo_c = TempDir::new().unwrap();

    let ea = S3d3Engine::init(repo_a.path(), false).unwrap();
    ea.add_spec(
        &UpsertSpecInput {
            id: "A-001".into(),
            parent_id: None,
            spec_kind: "spec".into(),
            title: "Repo A Spec".into(),
            status: "draft".into(),
            summary: String::new(),
            body: String::new(),
            sort_order: 0,
            git_commit_sha: None,
        },
        "test",
    )
    .unwrap();
    let eb = S3d3Engine::init(repo_b.path(), false).unwrap();
    eb.add_spec(
        &UpsertSpecInput {
            id: "B-001".into(),
            parent_id: None,
            spec_kind: "spec".into(),
            title: "Repo B Spec".into(),
            status: "draft".into(),
            summary: String::new(),
            body: String::new(),
            sort_order: 0,
            git_commit_sha: None,
        },
        "test",
    )
    .unwrap();

    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let base = format!("http://{addr}");
    let _guard = ChildGuard(
        Command::new(BIN)
            .env("S3D3_HOME", home_dir.path())
            .args(["serve", "--root"])
            .arg(repo_a.path())
            .args(["--addr", &addr])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn s3d3 serve"),
    );

    let mut ready = false;
    for _ in 0..40 {
        if ureq::get(&format!("{base}/api/health")).call().is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready);

    // 1. Same daemon serves distinct spec trees for repo_a and repo_b
    let tree_a: Value = ureq::get(&format!("{base}/api/tree"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(tree_a[0]["id"], "A-001");

    let tree_b: Value = ureq::get(&format!(
        "{base}/api/tree?repo={}",
        repo_b.path().to_string_lossy()
    ))
    .call()
    .unwrap()
    .into_json()
    .unwrap();
    assert_eq!(tree_b[0]["id"], "B-001");

    // 2. Folder browser & init new repo_c
    let fs_list: Value = ureq::get(&format!(
        "{base}/api/fs/list?dir={}",
        repo_a.path().to_string_lossy()
    ))
    .call()
    .unwrap()
    .into_json()
    .unwrap();
    assert!(fs_list["entries"].is_array());

    let init_c: Value = ureq::post(&format!("{base}/api/workspaces/init"))
        .send_json(json!({ "path": repo_c.path().to_string_lossy() }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(init_c["initialized"], true);

    let ws: Value = ureq::get(&format!("{base}/api/workspaces"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert!(ws["workspaces"].as_array().unwrap().len() >= 1);

    // 3. Security: reject non-loopback Host and Origin with 403
    let bad_host = ureq::get(&format!("{base}/api/health"))
        .set("Host", "evil.example.com")
        .call();
    assert!(matches!(bad_host, Err(ureq::Error::Status(403, _))));

    let bad_origin = ureq::get(&format!("{base}/api/health"))
        .set("Origin", "https://evil.example.com")
        .call();
    assert!(matches!(bad_origin, Err(ureq::Error::Status(403, _))));
}

#[test]
fn http_attachments_upload_serve_size_limit_and_settings() {
    let dir = TempDir::new().unwrap();
    let _engine = S3d3Engine::init(dir.path(), false).unwrap();

    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let base = format!("http://{addr}");
    let _guard = ChildGuard(
        Command::new(BIN)
            .args(["serve", "--root"])
            .arg(dir.path())
            .args(["--addr", &addr])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn s3d3 serve"),
    );

    let mut ready = false;
    for _ in 0..40 {
        if ureq::get(&format!("{base}/api/health")).call().is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready);

    // 1. Default max_image_size_mb is 2
    let st: Value = ureq::get(&format!("{base}/api/settings"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(st["max_image_size_mb"], 2);

    // 2. Upload PNG and fetch back exact bytes with nosniff
    let png = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 9, 8, 7];
    let up: Value = ureq::post(&format!("{base}/api/attachments?filename=test.png"))
        .set("Content-Type", "image/png")
        .send_bytes(&png)
        .unwrap()
        .into_json()
        .unwrap();
    let att_id = up["id"].as_str().unwrap();
    assert!(att_id.starts_with("att_"));

    let get = ureq::get(&format!("{base}/api/attachments/{att_id}"))
        .call()
        .unwrap();
    assert_eq!(get.header("Content-Type"), Some("image/png"));
    assert_eq!(get.header("X-Content-Type-Options"), Some("nosniff"));
    let mut got_bytes = Vec::new();
    std::io::Read::read_to_end(&mut get.into_reader(), &mut got_bytes).unwrap();
    assert_eq!(got_bytes, png);

    // 3. Oversized upload (> 2 MB) returns 413
    let huge = vec![1u8; 2 * 1024 * 1024 + 64];
    let too_big = ureq::post(&format!("{base}/api/attachments?filename=huge.png"))
        .set("Content-Type", "image/png")
        .send_bytes(&huge);
    assert!(matches!(too_big, Err(ureq::Error::Status(413, _))));

    // 4. Update max_image_size_mb to 3 MB -> previously rejected upload succeeds!
    let updated: Value = ureq::post(&format!("{base}/api/settings"))
        .send_json(json!({ "max_image_size_mb": 3 }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(updated["max_image_size_mb"], 3);

    let ok_now: Value = ureq::post(&format!("{base}/api/attachments?filename=huge.png"))
        .set("Content-Type", "image/png")
        .send_bytes(&huge)
        .unwrap()
        .into_json()
        .unwrap();
    assert!(ok_now["id"].as_str().unwrap().starts_with("att_"));
}
