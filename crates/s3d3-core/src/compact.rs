use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection};
use serde_json::Value;

use crate::cache::{get_last_activity, rebuild_fts};
use crate::error::Result;
use crate::model::{
    CompactOptions, CompactReport, OpStatus, OpType, PendingOp, QuietStatus,
};
use crate::oltp::{list_ops, update_op_status};
use crate::repo::{
    blake3_hex, ensure_no_parent_cycle, get_spec_snapshot, list_code_bindings, now_epoch_secs,
    record_revision, sync_spec_links,
};

/// Check whether a spec and its bound code files have been idle for at least `cooldown_secs`.
pub fn check_quiet_zone(
    root: &Path,
    spec_conn: &Connection,
    cache_conn: &Connection,
    spec_id: &str,
    cooldown_secs: u64,
    now_epoch: i64,
) -> Result<QuietStatus> {
    let mut latest_ts: Option<i64> = None;
    let mut latest_source = String::new();

    if let Some((ts, src)) = get_last_activity(cache_conn, "spec", spec_id)? {
        latest_ts = Some(ts);
        latest_source = format!("activity:{src}");
    }

    if let Ok(bindings) = list_code_bindings(spec_conn, spec_id) {
        for b in bindings {
            let full = root.join(&b.target_path);
            if let Ok(meta) = fs::metadata(&full) {
                if let Ok(modified) = meta.modified() {
                    if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
                        let mtime = dur.as_secs() as i64;
                        if latest_ts.map(|t| mtime > t).unwrap_or(true) {
                            latest_ts = Some(mtime);
                            latest_source = format!("file:{}", b.target_path);
                        }
                    }
                }
            }
        }
    }

    let Some(last) = latest_ts else {
        return Ok(QuietStatus {
            spec_id: spec_id.to_string(),
            is_quiet: true,
            seconds_since_activity: None,
            reason: "no recorded activity".to_string(),
        });
    };

    let elapsed = (now_epoch - last).max(0) as u64;
    let is_quiet = elapsed >= cooldown_secs;
    let reason = if is_quiet {
        format!("quiet for {elapsed}s (cooldown {cooldown_secs}s; last: {latest_source})")
    } else {
        format!("active {elapsed}s ago (cooldown {cooldown_secs}s; last: {latest_source})")
    };

    Ok(QuietStatus {
        spec_id: spec_id.to_string(),
        is_quiet,
        seconds_since_activity: Some(elapsed),
        reason,
    })
}

/// Deterministically compact structured `pending_ops` into the Main canonical spec tables.
///
/// - Skips specs that are not quiet unless `opts.force == true`.
/// - Leaves `NOTE` (free-form prose) ops `pending` for human structuring or optional LLM mode.
/// - Marks conflicting ops `status = 'conflict'` with an explanation instead of overwriting.
/// - Records full `revisions` snapshots and a `consolidation_runs` entry.
pub fn compact_deterministic(
    root: &Path,
    spec_conn: &Connection,
    cache_conn: &Connection,
    default_cooldown_secs: u64,
    opts: &CompactOptions,
) -> Result<CompactReport> {
    let started_at = now_epoch_secs();
    let cooldown = opts.cooldown_secs.unwrap_or(default_cooldown_secs);

    let all_pending = list_ops(spec_conn, Some(OpStatus::Pending), opts.spec_id.as_deref())?;
    let mut by_spec: BTreeMap<String, Vec<PendingOp>> = BTreeMap::new();
    let mut ops_deferred_notes = 0usize;

    for op in all_pending {
        if op.op_type == OpType::Note {
            ops_deferred_notes += 1;
            continue;
        }
        let Some(ref sid) = op.target_spec_id else {
            update_op_status(
                spec_conn,
                op.op_id,
                OpStatus::Conflict,
                Some("structured op missing target_spec_id"),
                None,
            )?;
            continue;
        };
        by_spec.entry(sid.clone()).or_default().push(op);
    }

    let mut ops_compacted = 0usize;
    let mut conflicts_found = 0usize;
    let mut skipped_specs = Vec::new();
    let mut compacted_specs = Vec::new();
    let mut conflict_messages = Vec::new();

    for (spec_id, ops) in by_spec {
        if !opts.force {
            let quiet =
                check_quiet_zone(root, spec_conn, cache_conn, &spec_id, cooldown, started_at)?;
            if !quiet.is_quiet {
                skipped_specs.push(quiet);
                continue;
            }
        }

        // Detect batch-level conflicts before mutating Main DB.
        let batch_conflicts = detect_batch_conflicts(&spec_id, &ops);
        if !batch_conflicts.is_empty() {
            for (op_id, reason) in batch_conflicts {
                update_op_status(spec_conn, op_id, OpStatus::Conflict, Some(&reason), None)?;
                conflicts_found += 1;
                conflict_messages.push(format!("spec {spec_id} op#{op_id}: {reason}"));
            }
            continue;
        }

        let before = get_spec_snapshot(spec_conn, &spec_id)?;
        let tx = spec_conn.unchecked_transaction()?;
        let mut applied_ids = Vec::new();
        let mut failed_conflict: Option<(i64, String)> = None;

        for op in &ops {
            match apply_structured_op(&tx, &spec_id, op) {
                Ok(()) => applied_ids.push(op.op_id),
                Err(err) => {
                    failed_conflict = Some((op.op_id, err.to_string()));
                    break;
                }
            }
        }

        if let Some((op_id, reason)) = failed_conflict {
            tx.rollback()?;
            update_op_status(spec_conn, op_id, OpStatus::Conflict, Some(&reason), None)?;
            conflicts_found += 1;
            conflict_messages.push(format!("spec {spec_id} op#{op_id}: {reason}"));
            continue;
        }

        let _ = sync_spec_links(&tx, &spec_id);
        let after = get_spec_snapshot(&tx, &spec_id)?;
        let now = now_epoch_secs();
        for op_id in &applied_ids {
            tx.execute(
                "UPDATE pending_ops SET status = 'compacted', conflict_reason = NULL, compacted_at = ?2 WHERE op_id = ?1",
                params![op_id, now],
            )?;
        }
        let rev_id = record_revision(
            &tx,
            &spec_id,
            &applied_ids,
            "compactor_det",
            before.as_ref(),
            after.as_ref(),
            None,
        )?;
        for op in &ops {
            if applied_ids.contains(&op.op_id) {
                let _ = crate::ideas_graph::record_idea_landing(
                    &tx,
                    op.op_id,
                    &spec_id,
                    op.target_req_key.as_deref(),
                    Some(rev_id),
                    "EXTRACTED",
                    1.0,
                );
                let _ = crate::attachments::propagate_op_attachments_to_spec(&tx, op.op_id, &spec_id);
            }
        }
        tx.commit()?;

        ops_compacted += applied_ids.len();
        compacted_specs.push(spec_id);
    }

    let finished_at = now_epoch_secs();
    spec_conn.execute(
        "INSERT INTO consolidation_runs (mode, ops_processed, conflicts_found, started_at, finished_at)
         VALUES ('deterministic', ?1, ?2, ?3, ?4)",
        params![
            ops_compacted as i64,
            conflicts_found as i64,
            started_at,
            finished_at
        ],
    )?;
    let run_id = spec_conn.last_insert_rowid();

    rebuild_fts(spec_conn, cache_conn)?;

    Ok(CompactReport {
        run_id,
        mode: "deterministic".to_string(),
        ops_compacted,
        conflicts_found,
        ops_deferred_notes,
        skipped_specs,
        compacted_specs,
        conflict_messages,
    })
}

fn detect_batch_conflicts(spec_id: &str, ops: &[PendingOp]) -> Vec<(i64, String)> {
    let mut conflicts = Vec::new();
    let mut slot_ops: BTreeMap<String, Vec<&PendingOp>> = BTreeMap::new();
    let mut has_spec_delete = false;
    let mut has_other_mut = false;

    for op in ops {
        let slot = op.target_req_key.clone().unwrap_or_default();
        if slot.is_empty() && op.op_type == OpType::Delete {
            has_spec_delete = true;
        } else {
            has_other_mut = true;
        }
        slot_ops.entry(slot).or_default().push(op);
    }

    if has_spec_delete && has_other_mut {
        for op in ops {
            conflicts.push((
                op.op_id,
                format!("spec '{spec_id}' has both DELETE and other mutations in the same batch"),
            ));
        }
        return conflicts;
    }

    let mut flagged: BTreeSet<i64> = BTreeSet::new();
    for (slot, group) in slot_ops {
        let updates = group.iter().filter(|o| o.op_type == OpType::Update).count();
        let deletes = group.iter().filter(|o| o.op_type == OpType::Delete).count();
        if updates > 1 || (updates >= 1 && deletes >= 1) {
            let slot_desc = if slot.is_empty() {
                spec_id.to_string()
            } else {
                format!("{spec_id}#{slot}")
            };
            for op in group {
                if flagged.insert(op.op_id) {
                    conflicts.push((
                        op.op_id,
                        format!("multiple conflicting ops target '{slot_desc}' in the same batch"),
                    ));
                }
            }
        }
    }

    conflicts
}

fn apply_structured_op(tx: &Connection, spec_id: &str, op: &PendingOp) -> Result<()> {
    let payload: Value = if op.payload_json.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_str(&op.payload_json)?
    };
    let req_key = op.target_req_key.as_deref();
    let now = now_epoch_secs();

    // Requirement-scoped operations: e.g. target_req_key = Some("R1")
    if let Some(key) = req_key.filter(|k| !k.is_empty() && !k.starts_with("param:") && !k.starts_with("ac:") && !k.starts_with("binding:")) {
        return match op.op_type {
            OpType::New | OpType::Update => {
                let text = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        if op.raw_text.trim().is_empty() {
                            None
                        } else {
                            Some(op.raw_text.as_str())
                        }
                    })
                    .ok_or_else(|| {
                        crate::error::S3d3Error::Conflict(format!(
                            "requirement op for '{spec_id}#{key}' missing 'text'"
                        ))
                    })?;
                let kind = payload
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("MUST");
                let scenarios: Vec<String> = payload
                    .get("scenarios")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let scenarios_json = serde_json::to_string(&scenarios)?;
                let hash = blake3_hex(&format!("{key}\n{kind}\n{text}\n{scenarios_json}"));

                let exists: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM specs WHERE id = ?1",
                    [spec_id],
                    |r| r.get(0),
                )?;
                if exists == 0 {
                    return Err(crate::error::S3d3Error::Conflict(format!(
                        "parent spec '{spec_id}' does not exist"
                    )));
                }

                tx.execute(
                    "INSERT INTO requirements (spec_id, req_key, kind, text, scenarios_json, content_hash)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(spec_id, req_key) DO UPDATE SET
                        kind = excluded.kind,
                        text = excluded.text,
                        scenarios_json = excluded.scenarios_json,
                        content_hash = excluded.content_hash",
                    params![spec_id, key, kind, text, scenarios_json, hash],
                )?;
                tx.execute(
                    "UPDATE specs SET updated_at = ?2 WHERE id = ?1",
                    params![spec_id, now],
                )?;
                Ok(())
            }
            OpType::Delete => {
                tx.execute(
                    "DELETE FROM requirements WHERE spec_id = ?1 AND req_key = ?2",
                    params![spec_id, key],
                )?;
                tx.execute(
                    "UPDATE specs SET updated_at = ?2 WHERE id = ?1",
                    params![spec_id, now],
                )?;
                Ok(())
            }
            OpType::Note => Ok(()),
        };
    }

    // Param-scoped operations: target_req_key = Some("param:NAME")
    if let Some(key) = req_key.and_then(|k| k.strip_prefix("param:")) {
        return match op.op_type {
            OpType::New | OpType::Update => {
                let value = payload
                    .get("value")
                    .or_else(|| payload.get("expected_value"))
                    .and_then(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .or_else(|| Some(v.to_string()))
                    })
                    .ok_or_else(|| {
                        crate::error::S3d3Error::Conflict(format!(
                            "param op for '{spec_id}#param:{key}' missing 'value'"
                        ))
                    })?;
                let value_type = payload
                    .get("value_type")
                    .and_then(Value::as_str)
                    .unwrap_or("string");
                let bind_target = payload.get("bind_target").and_then(Value::as_str);
                tx.execute(
                    "INSERT INTO params (spec_id, name, expected_value, value_type, bind_target)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(spec_id, name) DO UPDATE SET
                        expected_value = excluded.expected_value,
                        value_type = excluded.value_type,
                        bind_target = excluded.bind_target",
                    params![spec_id, key, value, value_type, bind_target],
                )?;
                Ok(())
            }
            OpType::Delete => {
                tx.execute(
                    "DELETE FROM params WHERE spec_id = ?1 AND name = ?2",
                    params![spec_id, key],
                )?;
                Ok(())
            }
            OpType::Note => Ok(()),
        };
    }

    // Spec-level operations
    match op.op_type {
        OpType::New => {
            let exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM specs WHERE id = ?1",
                [spec_id],
                |r| r.get(0),
            )?;
            if exists > 0 {
                return Err(crate::error::S3d3Error::Conflict(format!(
                    "spec '{spec_id}' already exists"
                )));
            }
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    crate::error::S3d3Error::Conflict(format!(
                        "NEW spec '{spec_id}' missing 'title' in payload"
                    ))
                })?;
            let parent_id = payload.get("parent_id").and_then(Value::as_str);
            ensure_no_parent_cycle(tx, spec_id, parent_id)?;
            let spec_kind = payload
                .get("spec_kind")
                .and_then(Value::as_str)
                .unwrap_or("spec");
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("draft");
            let summary = payload
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("");
            let body = payload
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or(op.raw_text.as_str());
            let sort_order = payload
                .get("sort_order")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let hash = crate::repo::compute_spec_hash(
                spec_id, parent_id, title, status, summary, body, sort_order,
            );
            tx.execute(
                "INSERT INTO specs
                    (id, parent_id, spec_kind, title, status, summary, body, sort_order, content_hash, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                params![
                    spec_id, parent_id, spec_kind, title, status, summary, body, sort_order, hash, now
                ],
            )?;
            Ok(())
        }
        OpType::Update => {
            let existing = get_spec_snapshot(tx, spec_id)?.ok_or_else(|| {
                crate::error::S3d3Error::Conflict(format!(
                    "cannot UPDATE missing spec '{spec_id}'"
                ))
            })?;
            let s = existing.spec;
            let parent_id = match payload.get("parent_id") {
                Some(Value::Null) => None,
                Some(v) => v.as_str().map(str::to_string),
                None => s.parent_id,
            };
            ensure_no_parent_cycle(tx, spec_id, parent_id.as_deref())?;
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&s.title);
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(&s.status);
            let summary = payload
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or(&s.summary);
            let body = payload
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or(&s.body);
            let sort_order = payload
                .get("sort_order")
                .and_then(Value::as_i64)
                .unwrap_or(s.sort_order);
            let hash = crate::repo::compute_spec_hash(
                spec_id,
                parent_id.as_deref(),
                title,
                status,
                summary,
                body,
                sort_order,
            );
            tx.execute(
                "UPDATE specs
                 SET parent_id = ?2, title = ?3, status = ?4, summary = ?5,
                     body = ?6, sort_order = ?7, content_hash = ?8, updated_at = ?9
                 WHERE id = ?1",
                params![
                    spec_id, parent_id, title, status, summary, body, sort_order, hash, now
                ],
            )?;
            Ok(())
        }
        OpType::Delete => {
            tx.execute("DELETE FROM specs WHERE id = ?1", [spec_id])?;
            Ok(())
        }
        OpType::Note => Ok(()),
    }
}
