use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{Result, S3d3Error};
use crate::model::{OpStatus, OpType, PendingOp, SubmitOpRequest, SubmitOpResult};
use crate::repo::{get_spec, now_epoch_secs};

pub fn submit_op(spec_conn: &Connection, req: &SubmitOpRequest) -> Result<SubmitOpResult> {
    if !req.payload_json.trim().is_empty() {
        let _: serde_json::Value = serde_json::from_str(&req.payload_json)?;
    }

    match req.op_type {
        OpType::New | OpType::Update | OpType::Delete => {
            if req
                .target_spec_id
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(S3d3Error::InvalidInput(format!(
                    "op_type '{}' requires target_spec_id",
                    req.op_type
                )));
            }
        }
        OpType::Note => {
            if req.raw_text.trim().is_empty() {
                return Err(S3d3Error::InvalidInput(
                    "op_type 'note' requires non-empty raw_text".into(),
                ));
            }
        }
    }

    let mut warnings = Vec::new();
    let mut conflicts = Vec::new();

    if let Some(ref sid) = req.target_spec_id {
        let existing_ops = list_ops(spec_conn, Some(OpStatus::Pending), Some(sid))?;
        for other in &existing_ops {
            if same_target_slot(req.target_req_key.as_deref(), other.target_req_key.as_deref()) {
                if (req.op_type == OpType::Delete && other.op_type != OpType::Note)
                    || (other.op_type == OpType::Delete && req.op_type != OpType::Note)
                {
                    conflicts.push(format!(
                        "conflicts with pending op#{} ({}) on '{sid}'",
                        other.op_id, other.op_type
                    ));
                } else if req.op_type == OpType::Update && other.op_type == OpType::Update {
                    conflicts.push(format!(
                        "overlapping pending update op#{} targets same slot on '{sid}'",
                        other.op_id
                    ));
                }
            }
        }

        let exists = get_spec(spec_conn, sid)?.is_some();
        if req.op_type == OpType::New && req.target_req_key.is_none() && exists {
            warnings.push(format!(
                "spec '{sid}' already exists in Main DB; structured NEW spec will conflict during compaction"
            ));
        }
        if req.op_type == OpType::Delete && !exists {
            warnings.push(format!(
                "spec '{sid}' does not exist in Main DB (may be created by another pending op)"
            ));
        }
    }

    let payload_norm = if req.payload_json.trim().is_empty() {
        "{}".to_string()
    } else {
        req.payload_json.clone()
    };

    let title_norm = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            serde_json::from_str::<serde_json::Value>(&payload_norm)
                .ok()
                .and_then(|v| v.get("title").and_then(|t| t.as_str()).map(str::to_string))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let now = now_epoch_secs();
    if crate::db::has_column(spec_conn, "pending_ops", "title")? {
        spec_conn.execute(
            "INSERT INTO pending_ops
                (op_type, target_spec_id, target_req_key, title, payload_json, raw_text, author, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8)",
            params![
                req.op_type.to_string(),
                req.target_spec_id,
                req.target_req_key,
                title_norm,
                payload_norm,
                req.raw_text,
                req.author.to_string(),
                now,
            ],
        )?;
    } else {
        spec_conn.execute(
            "INSERT INTO pending_ops
                (op_type, target_spec_id, target_req_key, payload_json, raw_text, author, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7)",
            params![
                req.op_type.to_string(),
                req.target_spec_id,
                req.target_req_key,
                payload_norm,
                req.raw_text,
                req.author.to_string(),
                now,
            ],
        )?;
    }
    let op_id = spec_conn.last_insert_rowid();
    let _ = crate::ideas_graph::extract_explicit_idea_links(spec_conn, op_id, &req.raw_text);
    if let Some(ref sid) = req.target_spec_id {
        if !sid.trim().is_empty() {
            let _ = crate::ideas_graph::record_idea_edge(
                spec_conn,
                op_id,
                "spec",
                sid.trim(),
                "relates_to",
                None,
                "EXTRACTED",
                1.0,
            );
        }
    }
    let op = get_op(spec_conn, op_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("pending op {op_id}")))?;

    Ok(SubmitOpResult {
        op,
        warnings,
        conflicts,
        prior_decisions: Vec::new(),
    })
}

fn same_target_slot(a: Option<&str>, b: Option<&str>) -> bool {
    a.unwrap_or("") == b.unwrap_or("")
}

pub fn get_op(spec_conn: &Connection, op_id: i64) -> Result<Option<PendingOp>> {
    let has_conf = crate::db::has_column(spec_conn, "pending_ops", "confidence")?;
    let has_title = crate::db::has_column(spec_conn, "pending_ops", "title")?;
    let conf_cols = if has_conf {
        ", confidence, confidence_score"
    } else {
        ", 'EXTRACTED', 1.0"
    };
    let title_col = if has_title { ", title" } else { ", ''" };
    let sql = format!(
        "SELECT op_id, op_type, target_spec_id, target_req_key, payload_json, raw_text,
                author, status, conflict_reason, created_at, compacted_at{conf_cols}{title_col}
         FROM pending_ops
         WHERE op_id = ?1"
    );
    let mut stmt = spec_conn.prepare(&sql)?;
    Ok(stmt.query_row([op_id], row_to_op).optional()?)
}

pub fn list_ops(
    spec_conn: &Connection,
    status_filter: Option<OpStatus>,
    spec_filter: Option<&str>,
) -> Result<Vec<PendingOp>> {
    let has_conf = crate::db::has_column(spec_conn, "pending_ops", "confidence")?;
    let has_title = crate::db::has_column(spec_conn, "pending_ops", "title")?;
    let conf_cols = if has_conf {
        ", confidence, confidence_score"
    } else {
        ", 'EXTRACTED', 1.0"
    };
    let title_col = if has_title { ", title" } else { ", ''" };
    let mut sql = format!(
        "SELECT op_id, op_type, target_spec_id, target_req_key, payload_json, raw_text,
                author, status, conflict_reason, created_at, compacted_at{conf_cols}{title_col}
         FROM pending_ops
         WHERE 1 = 1"
    );
    let mut binds: Vec<String> = Vec::new();
    if let Some(st) = status_filter {
        sql.push_str(" AND status = ?");
        binds.push(st.to_string());
    }
    if let Some(sid) = spec_filter {
        sql.push_str(" AND target_spec_id = ?");
        binds.push(sid.to_string());
    }
    sql.push_str(" ORDER BY op_id ASC");

    let mut stmt = spec_conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), row_to_op)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn update_op_status(
    spec_conn: &Connection,
    op_id: i64,
    status: OpStatus,
    conflict_reason: Option<&str>,
    compacted_at: Option<i64>,
) -> Result<()> {
    let changed = spec_conn.execute(
        "UPDATE pending_ops
         SET status = ?2, conflict_reason = ?3, compacted_at = ?4
         WHERE op_id = ?1",
        params![op_id, status.to_string(), conflict_reason, compacted_at],
    )?;
    if changed == 0 {
        return Err(S3d3Error::NotFound(format!("pending op {op_id}")));
    }
    Ok(())
}

/// Resolve a pending/conflict OLTP op (`reject`, `retry`, or `delete`).
pub fn resolve_op(
    spec_conn: &Connection,
    op_id: i64,
    action: &str,
    note: Option<&str>,
) -> Result<Option<PendingOp>> {
    match action.trim().to_ascii_lowercase().as_str() {
        "reject" => {
            update_op_status(spec_conn, op_id, OpStatus::Rejected, note, None)?;
            if let Some(reason) = note.map(str::trim).filter(|s| !s.is_empty()) {
                let (dst_kind, dst_id) = extract_reject_blocker(spec_conn, reason);
                let _ = crate::ideas_graph::record_idea_edge(
                    spec_conn,
                    op_id,
                    dst_kind,
                    &dst_id,
                    "rejected_by",
                    None,
                    "EXTRACTED",
                    1.0,
                );
            }
            get_op(spec_conn, op_id)
        }
        "retry" => {
            update_op_status(spec_conn, op_id, OpStatus::Pending, None, None)?;
            get_op(spec_conn, op_id)
        }
        "delete" => {
            let changed = spec_conn.execute("DELETE FROM pending_ops WHERE op_id = ?1", [op_id])?;
            if changed == 0 {
                return Err(S3d3Error::NotFound(format!("pending op {op_id}")));
            }
            Ok(None)
        }
        other => Err(S3d3Error::InvalidInput(format!(
            "invalid resolve action '{other}' (expected: reject, retry, delete)"
        ))),
    }
}

fn extract_reject_blocker(spec_conn: &Connection, reason: &str) -> (&'static str, String) {
    // Prefer an explicit op reference like `op#12` or `#12`
    if let Ok(re) = regex::Regex::new(r"(?i)\bop#(\d+)\b") {
        if let Some(cap) = re.captures(reason) {
            return ("idea", cap[1].to_string());
        }
    }
    // Prefer an explicit spec ID that exists in `specs`
    if let Ok(re) = regex::Regex::new(r"\b([A-Z][A-Z0-9]*-[A-Z0-9-]+|P\d+)\b") {
        for m in re.find_iter(reason) {
            let cand = m.as_str();
            let exists: i64 = spec_conn
                .query_row("SELECT COUNT(*) FROM specs WHERE id = ?1", [cand], |r| {
                    r.get(0)
                })
                .unwrap_or(0);
            if exists > 0 {
                return ("spec", cand.to_string());
            }
        }
    }
    ("reason", reason.to_string())
}

fn row_to_op(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingOp> {
    let op_type_s: String = row.get(1)?;
    let author_s: String = row.get(6)?;
    let status_s: String = row.get(7)?;
    Ok(PendingOp {
        op_id: row.get(0)?,
        op_type: op_type_s.parse().unwrap_or(OpType::Note),
        target_spec_id: row.get(2)?,
        target_req_key: row.get(3)?,
        title: row.get(13)?,
        payload_json: row.get(4)?,
        raw_text: row.get(5)?,
        author: author_s.parse().unwrap_or(crate::model::Author::Human),
        status: status_s.parse().unwrap_or(OpStatus::Pending),
        conflict_reason: row.get(8)?,
        confidence: row.get(11)?,
        confidence_score: row.get(12)?,
        created_at: row.get(9)?,
        compacted_at: row.get(10)?,
    })
}
