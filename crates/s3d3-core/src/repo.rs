use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{Result, S3d3Error};
use crate::links::parse_inline_links;
use crate::model::{
    AcceptanceCriterion, CodeBinding, Param, Requirement, Revision, Spec, SpecLink, SpecSnapshot,
};

pub fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn blake3_hex(input: &str) -> String {
    blake3::hash(input.as_bytes()).to_hex().to_string()
}

pub fn compute_spec_hash(
    id: &str,
    parent_id: Option<&str>,
    title: &str,
    status: &str,
    summary: &str,
    body: &str,
    sort_order: i64,
) -> String {
    let payload = format!(
        "{id}\n{}\n{title}\n{status}\n{summary}\n{body}\n{sort_order}",
        parent_id.unwrap_or("")
    );
    blake3_hex(&payload)
}

pub fn default_spec_kind() -> String {
    "spec".to_string()
}

pub fn validate_spec_kind(kind: &str) -> Result<String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "" | "spec" => Ok("spec".to_string()),
        "principle" => Ok("principle".to_string()),
        "adr" => Ok("adr".to_string()),
        other => Err(S3d3Error::InvalidInput(format!(
            "invalid spec_kind '{other}' (expected: spec, principle, adr)"
        ))),
    }
}

#[derive(Debug, Clone)]
pub struct UpsertSpecInput {
    pub id: String,
    pub parent_id: Option<String>,
    pub spec_kind: String,
    pub title: String,
    pub status: String,
    pub summary: String,
    pub body: String,
    pub sort_order: i64,
    pub git_commit_sha: Option<String>,
}

fn has_spec_kind_column(conn: &Connection) -> bool {
    let Ok(mut stmt) = conn.prepare("PRAGMA table_info(specs);") else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    for r in rows.flatten() {
        if r == "spec_kind" {
            return true;
        }
    }
    false
}

pub fn list_specs(conn: &Connection) -> Result<Vec<Spec>> {
    let has_kind = has_spec_kind_column(conn);
    let sql = if has_kind {
        "SELECT id, parent_id, title, status, summary, body, sort_order,
                content_hash, git_commit_sha, created_at, updated_at, spec_kind
         FROM specs
         ORDER BY sort_order ASC, id ASC"
    } else {
        "SELECT id, parent_id, title, status, summary, body, sort_order,
                content_hash, git_commit_sha, created_at, updated_at, 'spec'
         FROM specs
         ORDER BY sort_order ASC, id ASC"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], row_to_spec)?;
    let mut specs = Vec::new();
    for r in rows {
        specs.push(r?);
    }
    Ok(specs)
}

pub fn list_specs_by_kind(conn: &Connection, kind: &str) -> Result<Vec<Spec>> {
    let norm = validate_spec_kind(kind)?;
    Ok(list_specs(conn)?
        .into_iter()
        .filter(|s| s.spec_kind == norm)
        .collect())
}

pub fn get_spec(conn: &Connection, id: &str) -> Result<Option<Spec>> {
    let has_kind = has_spec_kind_column(conn);
    let sql = if has_kind {
        "SELECT id, parent_id, title, status, summary, body, sort_order,
                content_hash, git_commit_sha, created_at, updated_at, spec_kind
         FROM specs
         WHERE id = ?1"
    } else {
        "SELECT id, parent_id, title, status, summary, body, sort_order,
                content_hash, git_commit_sha, created_at, updated_at, 'spec'
         FROM specs
         WHERE id = ?1"
    };
    let mut stmt = conn.prepare(sql)?;
    Ok(stmt.query_row([id], row_to_spec).optional()?)
}

fn row_to_spec(row: &rusqlite::Row<'_>) -> rusqlite::Result<Spec> {
    Ok(Spec {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        spec_kind: row.get(11)?,
        title: row.get(2)?,
        status: row.get(3)?,
        summary: row.get(4)?,
        body: row.get(5)?,
        sort_order: row.get(6)?,
        content_hash: row.get(7)?,
        git_commit_sha: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

pub fn list_requirements(
    conn: &Connection,
    spec_id: &str,
) -> Result<BTreeMap<String, Requirement>> {
    let mut stmt = conn.prepare(
        "SELECT id, spec_id, req_key, kind, text, scenarios_json, content_hash
         FROM requirements
         WHERE spec_id = ?1
         ORDER BY req_key ASC",
    )?;
    let rows = stmt.query_map([spec_id], |row| {
        let scenarios_raw: String = row.get(5)?;
        let scenarios: Vec<String> = serde_json::from_str(&scenarios_raw).unwrap_or_default();
        Ok(Requirement {
            id: row.get(0)?,
            spec_id: row.get(1)?,
            req_key: row.get(2)?,
            kind: row.get(3)?,
            text: row.get(4)?,
            scenarios,
            content_hash: row.get(6)?,
        })
    })?;
    let mut map = BTreeMap::new();
    for r in rows {
        let req = r?;
        map.insert(req.req_key.clone(), req);
    }
    Ok(map)
}

pub fn list_acs(
    conn: &Connection,
    spec_id: &str,
) -> Result<BTreeMap<String, AcceptanceCriterion>> {
    let mut stmt = conn.prepare(
        "SELECT id, spec_id, ac_key, checked, req_refs_json, test_binding, text
         FROM acceptance_criteria
         WHERE spec_id = ?1
         ORDER BY ac_key ASC",
    )?;
    let rows = stmt.query_map([spec_id], |row| {
        let checked_int: i64 = row.get(3)?;
        let refs_raw: String = row.get(4)?;
        let req_refs: Vec<String> = serde_json::from_str(&refs_raw).unwrap_or_default();
        Ok(AcceptanceCriterion {
            id: row.get(0)?,
            spec_id: row.get(1)?,
            ac_key: row.get(2)?,
            checked: checked_int != 0,
            req_refs,
            test_binding: row.get(5)?,
            text: row.get(6)?,
        })
    })?;
    let mut map = BTreeMap::new();
    for r in rows {
        let ac = r?;
        map.insert(ac.ac_key.clone(), ac);
    }
    Ok(map)
}

pub fn list_params(conn: &Connection, spec_id: &str) -> Result<BTreeMap<String, Param>> {
    let mut stmt = conn.prepare(
        "SELECT id, spec_id, name, expected_value, value_type, bind_target
         FROM params
         WHERE spec_id = ?1
         ORDER BY name ASC",
    )?;
    let rows = stmt.query_map([spec_id], |row| {
        Ok(Param {
            id: row.get(0)?,
            spec_id: row.get(1)?,
            name: row.get(2)?,
            expected_value: row.get(3)?,
            value_type: row.get(4)?,
            bind_target: row.get(5)?,
        })
    })?;
    let mut map = BTreeMap::new();
    for r in rows {
        let p = r?;
        map.insert(p.name.clone(), p);
    }
    Ok(map)
}

pub fn list_code_bindings(conn: &Connection, spec_id: &str) -> Result<Vec<CodeBinding>> {
    let has_conf = crate::db::has_column(conn, "code_bindings", "confidence")?;
    let sql = if has_conf {
        "SELECT id, spec_id, req_key, target_path, target_symbol, binding_kind, confidence, confidence_score
         FROM code_bindings
         WHERE spec_id = ?1
         ORDER BY target_path ASC, target_symbol ASC, binding_kind ASC, req_key ASC"
    } else {
        "SELECT id, spec_id, req_key, target_path, target_symbol, binding_kind
         FROM code_bindings
         WHERE spec_id = ?1
         ORDER BY target_path ASC, target_symbol ASC, binding_kind ASC, req_key ASC"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([spec_id], |row| {
        let (confidence, confidence_score) = if has_conf {
            (row.get(6)?, row.get(7)?)
        } else {
            ("EXTRACTED".to_string(), 1.0)
        };
        Ok(CodeBinding {
            id: row.get(0)?,
            spec_id: row.get(1)?,
            req_key: row.get(2)?,
            target_path: row.get(3)?,
            target_symbol: row.get(4)?,
            binding_kind: row.get(5)?,
            confidence,
            confidence_score,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_outgoing_links(conn: &Connection, spec_id: &str) -> Result<Vec<SpecLink>> {
    let mut stmt = conn.prepare(
        "SELECT id, src_spec_id, src_req_key, dst_spec_id, dst_req_key, link_type, span_start, span_end
         FROM spec_links
         WHERE src_spec_id = ?1
         ORDER BY span_start ASC, dst_spec_id ASC",
    )?;
    let rows = stmt.query_map([spec_id], row_to_link)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_incoming_links(conn: &Connection, spec_id: &str) -> Result<Vec<SpecLink>> {
    let mut stmt = conn.prepare(
        "SELECT id, src_spec_id, src_req_key, dst_spec_id, dst_req_key, link_type, span_start, span_end
         FROM spec_links
         WHERE dst_spec_id = ?1
         ORDER BY src_spec_id ASC, span_start ASC",
    )?;
    let rows = stmt.query_map([spec_id], row_to_link)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn row_to_link(row: &rusqlite::Row<'_>) -> rusqlite::Result<SpecLink> {
    let span_start: i64 = row.get(6)?;
    let span_end: i64 = row.get(7)?;
    Ok(SpecLink {
        id: row.get(0)?,
        src_spec_id: row.get(1)?,
        src_req_key: row.get(2)?,
        dst_spec_id: row.get(3)?,
        dst_req_key: row.get(4)?,
        link_type: row.get(5)?,
        span_start: span_start.max(0) as usize,
        span_end: span_end.max(0) as usize,
    })
}

pub fn get_spec_snapshot(conn: &Connection, spec_id: &str) -> Result<Option<SpecSnapshot>> {
    let Some(spec) = get_spec(conn, spec_id)? else {
        return Ok(None);
    };
    Ok(Some(SpecSnapshot {
        spec,
        requirements: list_requirements(conn, spec_id)?,
        acceptance_criteria: list_acs(conn, spec_id)?,
        params: list_params(conn, spec_id)?,
        code_bindings: list_code_bindings(conn, spec_id)?,
    }))
}

pub fn ensure_no_parent_cycle(
    conn: &Connection,
    spec_id: &str,
    new_parent_id: Option<&str>,
) -> Result<()> {
    let Some(mut cursor) = new_parent_id.map(str::to_string) else {
        return Ok(());
    };
    if cursor == spec_id {
        return Err(S3d3Error::CycleDetected(format!(
            "spec '{spec_id}' cannot be its own parent"
        )));
    }
    let mut visited = BTreeSet::new();
    visited.insert(spec_id.to_string());

    loop {
        if !visited.insert(cursor.clone()) {
            return Err(S3d3Error::CycleDetected(format!(
                "setting parent of '{spec_id}' to '{cursor}' creates a hierarchy cycle"
            )));
        }
        let next: Option<Option<String>> = conn
            .query_row(
                "SELECT parent_id FROM specs WHERE id = ?1",
                [&cursor],
                |row| row.get(0),
            )
            .optional()?;
        match next {
            Some(Some(parent)) => cursor = parent,
            Some(None) => return Ok(()),
            None => return Ok(()),
        }
    }
}

/// Re-parse and replace all inline `[[ID#R2]]` links owned by `spec_id`.
pub fn sync_spec_links(conn: &Connection, spec_id: &str) -> Result<()> {
    conn.execute("DELETE FROM spec_links WHERE src_spec_id = ?1", [spec_id])?;

    let Some(spec) = get_spec(conn, spec_id)? else {
        return Ok(());
    };

    let mut insert = conn.prepare(
        "INSERT INTO spec_links
            (src_spec_id, src_req_key, dst_spec_id, dst_req_key, link_type, span_start, span_end)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;

    for link in parse_inline_links(&spec.summary) {
        insert.execute(params![
            spec_id,
            Option::<String>::None,
            link.dst_spec_id,
            link.dst_req_key,
            link.link_type,
            link.span_start as i64,
            link.span_end as i64,
        ])?;
    }
    for link in parse_inline_links(&spec.body) {
        insert.execute(params![
            spec_id,
            Option::<String>::None,
            link.dst_spec_id,
            link.dst_req_key,
            link.link_type,
            link.span_start as i64,
            link.span_end as i64,
        ])?;
    }
    for (req_key, req) in list_requirements(conn, spec_id)? {
        for link in parse_inline_links(&req.text) {
            insert.execute(params![
                spec_id,
                Some(&req_key),
                link.dst_spec_id,
                link.dst_req_key,
                link.link_type,
                link.span_start as i64,
                link.span_end as i64,
            ])?;
        }
    }
    Ok(())
}

pub fn record_revision(
    conn: &Connection,
    spec_id: &str,
    op_ids: &[i64],
    actor: &str,
    before: Option<&SpecSnapshot>,
    after: Option<&SpecSnapshot>,
    git_commit_sha: Option<&str>,
) -> Result<i64> {
    let before_json = before.map(serde_json::to_string).transpose()?;
    let after_json = after.map(serde_json::to_string).transpose()?;
    let op_ids_json = serde_json::to_string(op_ids)?;
    let now = now_epoch_secs();

    conn.execute(
        "INSERT INTO revisions (spec_id, op_ids_json, actor, before_json, after_json, git_commit_sha, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            spec_id,
            op_ids_json,
            actor,
            before_json,
            after_json,
            git_commit_sha,
            now
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn upsert_spec(conn: &Connection, input: &UpsertSpecInput, actor: &str) -> Result<Spec> {
    if input.id.trim().is_empty() {
        return Err(S3d3Error::InvalidInput("spec id cannot be empty".into()));
    }
    if input.title.trim().is_empty() {
        return Err(S3d3Error::InvalidInput("spec title cannot be empty".into()));
    }
    ensure_no_parent_cycle(conn, &input.id, input.parent_id.as_deref())?;
    let spec_kind = validate_spec_kind(&input.spec_kind)?;

    let before = get_spec_snapshot(conn, &input.id)?;
    let now = now_epoch_secs();
    let created_at = before.as_ref().map(|s| s.spec.created_at).unwrap_or(now);
    let content_hash = compute_spec_hash(
        &input.id,
        input.parent_id.as_deref(),
        &input.title,
        &input.status,
        &input.summary,
        &input.body,
        input.sort_order,
    );

    conn.execute(
        "INSERT INTO specs
            (id, parent_id, spec_kind, title, status, summary, body, sort_order, content_hash, git_commit_sha, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            parent_id = excluded.parent_id,
            spec_kind = excluded.spec_kind,
            title = excluded.title,
            status = excluded.status,
            summary = excluded.summary,
            body = excluded.body,
            sort_order = excluded.sort_order,
            content_hash = excluded.content_hash,
            git_commit_sha = excluded.git_commit_sha,
            updated_at = excluded.updated_at",
        params![
            input.id,
            input.parent_id,
            spec_kind,
            input.title,
            input.status,
            input.summary,
            input.body,
            input.sort_order,
            content_hash,
            input.git_commit_sha,
            created_at,
            now
        ],
    )?;

    sync_spec_links(conn, &input.id)?;
    let after = get_spec_snapshot(conn, &input.id)?;
    record_revision(
        conn,
        &input.id,
        &[],
        actor,
        before.as_ref(),
        after.as_ref(),
        input.git_commit_sha.as_deref(),
    )?;

    Ok(after.unwrap().spec)
}

pub fn delete_spec(conn: &Connection, spec_id: &str, actor: &str) -> Result<bool> {
    let before = get_spec_snapshot(conn, spec_id)?;
    let Some(before_snap) = before else {
        return Ok(false);
    };
    conn.execute("DELETE FROM specs WHERE id = ?1", [spec_id])?;
    record_revision(conn, spec_id, &[], actor, Some(&before_snap), None, None)?;
    Ok(true)
}

pub fn upsert_requirement(
    conn: &Connection,
    spec_id: &str,
    req_key: &str,
    kind: &str,
    text: &str,
    scenarios: &[String],
    actor: &str,
) -> Result<Requirement> {
    let before = get_spec_snapshot(conn, spec_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("spec '{spec_id}'")))?;
    let scenarios_json = serde_json::to_string(scenarios)?;
    let content_hash = blake3_hex(&format!("{req_key}\n{kind}\n{text}\n{scenarios_json}"));
    let now = now_epoch_secs();

    conn.execute(
        "INSERT INTO requirements (spec_id, req_key, kind, text, scenarios_json, content_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(spec_id, req_key) DO UPDATE SET
            kind = excluded.kind,
            text = excluded.text,
            scenarios_json = excluded.scenarios_json,
            content_hash = excluded.content_hash",
        params![spec_id, req_key, kind, text, scenarios_json, content_hash],
    )?;
    conn.execute(
        "UPDATE specs SET updated_at = ?2 WHERE id = ?1",
        params![spec_id, now],
    )?;
    sync_spec_links(conn, spec_id)?;
    let after = get_spec_snapshot(conn, spec_id)?;
    record_revision(conn, spec_id, &[], actor, Some(&before), after.as_ref(), None)?;
    let req = after
        .and_then(|s| s.requirements.get(req_key).cloned())
        .ok_or_else(|| S3d3Error::NotFound(format!("requirement '{spec_id}#{req_key}'")))?;
    Ok(req)
}

pub fn delete_requirement(
    conn: &Connection,
    spec_id: &str,
    req_key: &str,
    actor: &str,
) -> Result<bool> {
    let before = get_spec_snapshot(conn, spec_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("spec '{spec_id}'")))?;
    let changed = conn.execute(
        "DELETE FROM requirements WHERE spec_id = ?1 AND req_key = ?2",
        params![spec_id, req_key],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    conn.execute(
        "UPDATE specs SET updated_at = ?2 WHERE id = ?1",
        params![spec_id, now_epoch_secs()],
    )?;
    sync_spec_links(conn, spec_id)?;
    let after = get_spec_snapshot(conn, spec_id)?;
    record_revision(conn, spec_id, &[], actor, Some(&before), after.as_ref(), None)?;
    Ok(true)
}

pub fn upsert_ac(
    conn: &Connection,
    spec_id: &str,
    ac_key: &str,
    checked: bool,
    req_refs: &[String],
    test_binding: Option<&str>,
    text: &str,
    actor: &str,
) -> Result<AcceptanceCriterion> {
    let before = get_spec_snapshot(conn, spec_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("spec '{spec_id}'")))?;
    let req_refs_json = serde_json::to_string(req_refs)?;
    conn.execute(
        "INSERT INTO acceptance_criteria (spec_id, ac_key, checked, req_refs_json, test_binding, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(spec_id, ac_key) DO UPDATE SET
            checked = excluded.checked,
            req_refs_json = excluded.req_refs_json,
            test_binding = excluded.test_binding,
            text = excluded.text",
        params![
            spec_id,
            ac_key,
            if checked { 1i64 } else { 0i64 },
            req_refs_json,
            test_binding,
            text
        ],
    )?;
    let after = get_spec_snapshot(conn, spec_id)?;
    record_revision(conn, spec_id, &[], actor, Some(&before), after.as_ref(), None)?;
    let ac = after
        .and_then(|s| s.acceptance_criteria.get(ac_key).cloned())
        .ok_or_else(|| S3d3Error::NotFound(format!("acceptance criterion '{spec_id}#{ac_key}'")))?;
    Ok(ac)
}

pub fn upsert_param(
    conn: &Connection,
    spec_id: &str,
    name: &str,
    expected_value: &str,
    value_type: &str,
    bind_target: Option<&str>,
    actor: &str,
) -> Result<Param> {
    let before = get_spec_snapshot(conn, spec_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("spec '{spec_id}'")))?;
    conn.execute(
        "INSERT INTO params (spec_id, name, expected_value, value_type, bind_target)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(spec_id, name) DO UPDATE SET
            expected_value = excluded.expected_value,
            value_type = excluded.value_type,
            bind_target = excluded.bind_target",
        params![spec_id, name, expected_value, value_type, bind_target],
    )?;
    conn.execute(
        "UPDATE specs SET updated_at = ?2 WHERE id = ?1",
        params![spec_id, now_epoch_secs()],
    )?;
    let after = get_spec_snapshot(conn, spec_id)?;
    record_revision(conn, spec_id, &[], actor, Some(&before), after.as_ref(), None)?;
    let param = after
        .and_then(|s| s.params.get(name).cloned())
        .ok_or_else(|| S3d3Error::NotFound(format!("param '{spec_id}#{name}'")))?;
    Ok(param)
}

pub fn upsert_code_binding(
    conn: &Connection,
    spec_id: &str,
    req_key: &str,
    target_path: &str,
    target_symbol: &str,
    binding_kind: &str,
    actor: &str,
) -> Result<CodeBinding> {
    let before = get_spec_snapshot(conn, spec_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("spec '{spec_id}'")))?;
    conn.execute(
        "INSERT OR IGNORE INTO code_bindings (spec_id, req_key, target_path, target_symbol, binding_kind)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![spec_id, req_key, target_path, target_symbol, binding_kind],
    )?;
    let after = get_spec_snapshot(conn, spec_id)?;
    record_revision(conn, spec_id, &[], actor, Some(&before), after.as_ref(), None)?;
    let binding = after
        .and_then(|s| {
            s.code_bindings.into_iter().find(|b| {
                b.req_key == req_key
                    && b.target_path == target_path
                    && b.target_symbol == target_symbol
                    && b.binding_kind == binding_kind
            })
        })
        .ok_or_else(|| S3d3Error::NotFound("code binding".into()))?;
    Ok(binding)
}

pub fn delete_code_binding(
    conn: &Connection,
    spec_id: &str,
    req_key: &str,
    target_path: &str,
    target_symbol: &str,
    binding_kind: &str,
    actor: &str,
) -> Result<bool> {
    let before = get_spec_snapshot(conn, spec_id)?
        .ok_or_else(|| S3d3Error::NotFound(format!("spec '{spec_id}'")))?;
    let changed = conn.execute(
        "DELETE FROM code_bindings
         WHERE spec_id = ?1 AND req_key = ?2 AND target_path = ?3
           AND target_symbol = ?4 AND binding_kind = ?5",
        params![spec_id, req_key, target_path, target_symbol, binding_kind],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    let after = get_spec_snapshot(conn, spec_id)?;
    record_revision(conn, spec_id, &[], actor, Some(&before), after.as_ref(), None)?;
    Ok(true)
}

pub fn list_revisions(conn: &Connection, spec_id: &str) -> Result<Vec<Revision>> {
    let mut stmt = conn.prepare(
        "SELECT rev_id, spec_id, op_ids_json, actor, before_json, after_json, git_commit_sha, created_at
         FROM revisions
         WHERE spec_id = ?1
         ORDER BY rev_id DESC",
    )?;
    let rows = stmt.query_map([spec_id], |row| {
        let op_ids_raw: String = row.get(2)?;
        let op_ids: Vec<i64> = serde_json::from_str(&op_ids_raw).unwrap_or_default();
        Ok(Revision {
            rev_id: row.get(0)?,
            spec_id: row.get(1)?,
            op_ids,
            actor: row.get(3)?,
            before_json: row.get(4)?,
            after_json: row.get(5)?,
            git_commit_sha: row.get(6)?,
            created_at: row.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Restore a spec snapshot from `rev_id`'s `after_json` (or delete if `after_json` was null).
pub fn rollback_spec(conn: &Connection, spec_id: &str, rev_id: i64) -> Result<Option<SpecSnapshot>> {
    let after_json: Option<String> = conn
        .query_row(
            "SELECT after_json FROM revisions WHERE spec_id = ?1 AND rev_id = ?2",
            params![spec_id, rev_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            S3d3Error::NotFound(format!("revision {rev_id} for spec '{spec_id}'"))
        })?;

    let current = get_spec_snapshot(conn, spec_id)?;

    let tx = conn.unchecked_transaction()?;
    match after_json {
        None => {
            tx.execute("DELETE FROM specs WHERE id = ?1", [spec_id])?;
            record_revision(
                &tx,
                spec_id,
                &[],
                &format!("rollback:{rev_id}"),
                current.as_ref(),
                None,
                None,
            )?;
            tx.commit()?;
            Ok(None)
        }
        Some(json) => {
            let snap: SpecSnapshot = serde_json::from_str(&json)?;
            ensure_no_parent_cycle(&tx, &snap.spec.id, snap.spec.parent_id.as_deref())?;

            tx.execute("DELETE FROM specs WHERE id = ?1", [spec_id])?;
            tx.execute(
                "INSERT INTO specs
                    (id, parent_id, spec_kind, title, status, summary, body, sort_order, content_hash, git_commit_sha, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    snap.spec.id,
                    snap.spec.parent_id,
                    snap.spec.spec_kind,
                    snap.spec.title,
                    snap.spec.status,
                    snap.spec.summary,
                    snap.spec.body,
                    snap.spec.sort_order,
                    snap.spec.content_hash,
                    snap.spec.git_commit_sha,
                    snap.spec.created_at,
                    now_epoch_secs(),
                ],
            )?;
            for req in snap.requirements.values() {
                let scenarios_json = serde_json::to_string(&req.scenarios)?;
                tx.execute(
                    "INSERT INTO requirements (spec_id, req_key, kind, text, scenarios_json, content_hash)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        spec_id,
                        req.req_key,
                        req.kind,
                        req.text,
                        scenarios_json,
                        req.content_hash
                    ],
                )?;
            }
            for ac in snap.acceptance_criteria.values() {
                let refs_json = serde_json::to_string(&ac.req_refs)?;
                tx.execute(
                    "INSERT INTO acceptance_criteria (spec_id, ac_key, checked, req_refs_json, test_binding, text)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        spec_id,
                        ac.ac_key,
                        if ac.checked { 1i64 } else { 0i64 },
                        refs_json,
                        ac.test_binding,
                        ac.text
                    ],
                )?;
            }
            for p in snap.params.values() {
                tx.execute(
                    "INSERT INTO params (spec_id, name, expected_value, value_type, bind_target)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![spec_id, p.name, p.expected_value, p.value_type, p.bind_target],
                )?;
            }
            for b in &snap.code_bindings {
                tx.execute(
                    "INSERT INTO code_bindings (spec_id, req_key, target_path, target_symbol, binding_kind)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        spec_id,
                        b.req_key,
                        b.target_path,
                        b.target_symbol,
                        b.binding_kind
                    ],
                )?;
            }
            sync_spec_links(&tx, spec_id)?;
            let restored = get_spec_snapshot(&tx, spec_id)?;
            record_revision(
                &tx,
                spec_id,
                &[],
                &format!("rollback:{rev_id}"),
                current.as_ref(),
                restored.as_ref(),
                None,
            )?;
            tx.commit()?;
            Ok(restored)
        }
    }
}
