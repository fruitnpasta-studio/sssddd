use std::fs;
use std::path::Path;
use std::process::Command;

use s3d3_core::error::S3d3Error;
use s3d3_core::git::render_textconv;
use s3d3_core::links::parse_inline_links;
use s3d3_core::model::{Author, CompactOptions, OpStatus, OpType, SubmitOpRequest};
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;
use tempfile::TempDir;

#[test]
fn dual_db_journal_modes_and_clean_sidecars() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    {
        let engine = S3d3Engine::init(root, false).unwrap();
        let spec_mode: String = engine
            .spec_db
            .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
            .unwrap();
        let cache_mode: String = engine
            .cache_db
            .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(spec_mode.to_ascii_lowercase(), "delete");
        assert_eq!(cache_mode.to_ascii_lowercase(), "wal");
    }

    assert!(root.join("s3d3.db").exists());
    assert!(!root.join("s3d3.db-wal").exists());
    assert!(!root.join("s3d3.db-shm").exists());
    assert!(root.join(".s3d3/cache.db").exists());
    assert!(root.join(".s3d3/.gitignore").exists());
}

#[test]
fn tree_hierarchy_and_cycle_prevention() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "GAME".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Game Overview".into(),
                status: "standing".into(),
                summary: "Top level".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "RES-001".into(),
                parent_id: Some("GAME".into()),
                spec_kind: "spec".into(),
                title: "Resources".into(),
                status: "draft".into(),
                summary: "".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "RES-002".into(),
                parent_id: Some("RES-001".into()),
                spec_kind: "spec".into(),
                title: "Gold Cap".into(),
                status: "draft".into(),
                summary: "".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();

    let tree = engine.tree().unwrap();
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].id, "GAME");
    assert_eq!(tree[0].children[0].id, "RES-001");
    assert_eq!(tree[0].children[0].children[0].id, "RES-002");

    let err = engine
        .add_spec(
            &UpsertSpecInput {
                id: "GAME".into(),
                parent_id: Some("RES-002".into()),
                spec_kind: "spec".into(),
                title: "Game Overview".into(),
                status: "standing".into(),
                summary: "".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap_err();
    assert!(matches!(err, S3d3Error::CycleDetected(_)));
}

#[test]
fn inline_links_check_and_ownership_collision() {
    let text = "See [[RES-001]], [[RES-001#R2]] and [[RES-001#param:GOLD_CAP]].";
    let parsed = parse_inline_links(text);
    assert_eq!(parsed.len(), 3);
    assert_eq!(&text[parsed[0].span_start..parsed[0].span_end], "[[RES-001]]");
    assert_eq!(parsed[1].dst_req_key.as_deref(), Some("R2"));
    assert_eq!(parsed[2].link_type, "param_ref");
    assert_eq!(parsed[2].dst_req_key.as_deref(), Some("param:GOLD_CAP"));

    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();
    fs::write(dir.path().join("res.py"), "GOLD_CAP = 999\n").unwrap();

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "RES-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Resources".into(),
                status: "agreed".into(),
                summary: "Valid ref".into(),
                body: "Missing [[NOPE-999]]".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();
    engine
        .add_spec(
            &UpsertSpecInput {
                id: "SHOP-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Shop".into(),
                status: "agreed".into(),
                summary: "Uses [[RES-001#R99]]".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "test",
        )
        .unwrap();
    engine
        .bind_code("RES-001", "", "res.py", "GOLD_CAP", "implements", "test")
        .unwrap();
    engine
        .bind_code("SHOP-001", "", "res.py", "GOLD_CAP", "implements", "test")
        .unwrap();

    let report = engine.check().unwrap();
    assert!(!report.ok);
    let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"broken_spec_link"));
    assert!(codes.contains(&"broken_req_link"));
    assert!(codes.contains(&"ownership_collision"));
}

#[test]
fn oltp_merged_view_quiet_zone_compaction_conflicts_and_rollback() {
    let dir = TempDir::new().unwrap();
    let engine = S3d3Engine::init(dir.path(), false).unwrap();

    engine
        .add_spec(
            &UpsertSpecInput {
                id: "CHAR-001".into(),
                parent_id: None,
                spec_kind: "spec".into(),
                title: "Character".into(),
                status: "draft".into(),
                summary: "Hero stats".into(),
                body: "".into(),
                sort_order: 0,
                git_commit_sha: None,
            },
            "human",
        )
        .unwrap();
    let initial_rev = engine.revisions("CHAR-001").unwrap()[0].rev_id;

    // Submit a structured requirement op + free-form note op
    engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::New,
            target_spec_id: Some("CHAR-001".into()),
            target_req_key: Some("R1".into()),
            title: None,
            payload_json: r#"{"kind":"MUST","text":"Hero starts with 100 HP"}"#.into(),
            raw_text: "Hero starts with 100 HP".into(),
            author: Author::Agent,
        })
        .unwrap();
    engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Note,
            target_spec_id: Some("CHAR-001".into()),
            target_req_key: None,
            title: None,
            payload_json: "{}".into(),
            raw_text: "Maybe add stamina bar later".into(),
            author: Author::Human,
        })
        .unwrap();

    // Merged read view surfaces pending ops before compaction
    let merged = engine.show_spec("CHAR-001").unwrap();
    assert_eq!(merged.pending_ops.len(), 2);
    assert!(merged.requirements.is_empty());

    // Search finds unmerged pending_op text too
    let hits = engine.search("stamina", 10).unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].entity_kind, "pending_op");

    // Quiet-zone skips recently touched spec when force = false
    let skipped = engine
        .compact(&CompactOptions {
            spec_id: Some("CHAR-001".into()),
            cooldown_secs: Some(300),
            force: false,
        })
        .unwrap();
    assert_eq!(skipped.ops_compacted, 0);
    assert_eq!(skipped.skipped_specs.len(), 1);
    assert_eq!(skipped.ops_deferred_notes, 1);

    // Forced compaction applies R1 and leaves NOTE pending
    let done = engine
        .compact(&CompactOptions {
            spec_id: Some("CHAR-001".into()),
            cooldown_secs: Some(300),
            force: true,
        })
        .unwrap();
    assert_eq!(done.ops_compacted, 1);
    assert_eq!(done.ops_deferred_notes, 1);

    let after = engine.show_spec("CHAR-001").unwrap();
    assert!(after.requirements.contains_key("R1"));
    assert_eq!(after.pending_ops.len(), 1);
    assert_eq!(after.pending_ops[0].op_type, OpType::Note);

    // Hyphenated ID search works without FTS5 syntax error
    let id_hits = engine.search("CHAR-001", 10).unwrap();
    assert!(!id_hits.is_empty());

    // Rollback restores initial snapshot (no R1)
    engine.rollback("CHAR-001", initial_rev).unwrap();
    let rolled = engine.show_spec("CHAR-001").unwrap();
    assert!(rolled.requirements.is_empty());

    // Conflicting updates on same slot get flagged as conflict
    engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Update,
            target_spec_id: Some("CHAR-001".into()),
            target_req_key: Some("R1".into()),
            title: None,
            payload_json: r#"{"text":"HP = 120"}"#.into(),
            raw_text: "HP = 120".into(),
            author: Author::Human,
        })
        .unwrap();
    let res2 = engine
        .submit_op(&SubmitOpRequest {
            op_type: OpType::Update,
            target_spec_id: Some("CHAR-001".into()),
            target_req_key: Some("R1".into()),
            title: None,
            payload_json: r#"{"text":"HP = 80"}"#.into(),
            raw_text: "HP = 80".into(),
            author: Author::Agent,
        })
        .unwrap();
    assert!(!res2.conflicts.is_empty());

    let c_report = engine
        .compact(&CompactOptions {
            spec_id: Some("CHAR-001".into()),
            cooldown_secs: Some(0),
            force: true,
        })
        .unwrap();
    assert_eq!(c_report.conflicts_found, 2);
    let conflicted = engine.list_ops(Some(OpStatus::Conflict), Some("CHAR-001")).unwrap();
    assert_eq!(conflicted.len(), 2);
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn git_textconv_and_git_diff_end_to_end() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    git(root, &["init"]);
    git(root, &["config", "user.name", "Test User"]);
    git(root, &["config", "user.email", "test@example.com"]);

    fs::write(root.join("resource.py"), "GOLD_CAP = 100\n").unwrap();

    {
        let engine = S3d3Engine::init(root, true).unwrap();
        engine
            .add_spec(
                &UpsertSpecInput {
                    id: "RES-001".into(),
                    parent_id: None,
                    spec_kind: "spec".into(),
                    title: "Resource System".into(),
                    status: "agreed".into(),
                    summary: "Gold economy".into(),
                    body: "".into(),
                    sort_order: 0,
                    git_commit_sha: None,
                },
                "human",
            )
            .unwrap();
        engine
            .add_requirement("RES-001", "R1", "MUST", "Cap gold at 100", &[], "human")
            .unwrap();
        engine
            .set_param(
                "RES-001",
                "GOLD_CAP",
                "100",
                "int",
                Some("resource.py::GOLD_CAP"),
                "human",
            )
            .unwrap();
        engine
            .bind_code("RES-001", "R1", "resource.py", "GOLD_CAP", "implements", "human")
            .unwrap();
    }

    let text1 = render_textconv(&root.join("s3d3.db")).unwrap();
    let text2 = render_textconv(&root.join("s3d3.db")).unwrap();
    assert_eq!(text1, text2);
    assert!(text1.contains("[spec RES-001] Resource System"));

    git(root, &["add", "."]);
    git(root, &["commit", "-m", "v1"]);

    // Update spec + bound code file for v2
    fs::write(root.join("resource.py"), "GOLD_CAP = 500\n").unwrap();
    {
        let engine = S3d3Engine::open(root).unwrap();
        engine
            .add_requirement("RES-001", "R1", "MUST", "Cap gold at 500", &[], "human")
            .unwrap();
        engine
            .set_param(
                "RES-001",
                "GOLD_CAP",
                "500",
                "int",
                Some("resource.py::GOLD_CAP"),
                "human",
            )
            .unwrap();
    }

    git(root, &["add", "."]);
    git(root, &["commit", "-m", "v2"]);

    let engine = S3d3Engine::open(root).unwrap();
    let diff = engine.git_diff("HEAD~1", Some("HEAD")).unwrap();
    assert_eq!(diff.spec_diffs.len(), 1);
    let sd = &diff.spec_diffs[0];
    assert_eq!(sd.spec_id, "RES-001");
    assert_eq!(sd.change_kind, "modified");
    assert_eq!(sd.requirement_diffs.len(), 1);
    assert_eq!(sd.param_diffs.len(), 1);
    assert_eq!(sd.param_diffs[0].before, "100");
    assert_eq!(sd.param_diffs[0].after, "500");
    assert_eq!(sd.changed_bound_files, vec!["resource.py".to_string()]);
}
