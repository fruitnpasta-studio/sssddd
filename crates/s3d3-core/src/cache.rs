use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::model::{CodeAnchor, ExtractedSymbol, SearchHit};
use crate::repo::{list_params, list_requirements, list_specs, now_epoch_secs};

pub fn record_activity(
    cache_conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    source: &str,
) -> Result<()> {
    let now = now_epoch_secs();
    cache_conn.execute(
        "INSERT INTO activity_log (entity_type, entity_id, last_active_at, source)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
            last_active_at = excluded.last_active_at,
            source = excluded.source",
        params![entity_type, entity_id, now, source],
    )?;
    Ok(())
}

pub fn get_last_activity(
    cache_conn: &Connection,
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<(i64, String)>> {
    Ok(cache_conn
        .query_row(
            "SELECT last_active_at, source FROM activity_log WHERE entity_type = ?1 AND entity_id = ?2",
            params![entity_type, entity_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Rebuild the FTS5 index from both canonical Main specs and active `pending_ops`.
pub fn rebuild_fts(spec_conn: &Connection, cache_conn: &Connection) -> Result<()> {
    let tx = cache_conn.unchecked_transaction()?;
    tx.execute("DELETE FROM specs_fts", [])?;

    let mut insert = tx.prepare(
        "INSERT INTO specs_fts (entity_kind, entity_id, spec_id, title, content)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;

    for spec in list_specs(spec_conn)? {
        let content = format!("{} {}\n{}\n{}", spec.id, spec.status, spec.summary, spec.body);
        insert.execute(params!["spec", spec.id, spec.id, spec.title, content])?;

        for (req_key, req) in list_requirements(spec_conn, &spec.id)? {
            let eid = format!("{}#{req_key}", spec.id);
            let req_content = format!("{} {} {}", req.kind, req.text, req.scenarios.join(" "));
            insert.execute(params![
                "requirement",
                eid,
                spec.id,
                format!("{} {req_key}", spec.title),
                req_content
            ])?;
        }

        for (name, p) in list_params(spec_conn, &spec.id)? {
            let eid = format!("{}#param:{name}", spec.id);
            let p_content = format!(
                "{name} = {} ({}) {}",
                p.expected_value,
                p.value_type,
                p.bind_target.unwrap_or_default()
            );
            insert.execute(params!["param", eid, spec.id, name, p_content])?;
        }
    }

    // Index active pending/conflict OLTP ops so searches never miss unmerged ideas.
    let has_op_title = crate::db::has_column(spec_conn, "pending_ops", "title").unwrap_or(false);
    let op_sql = if has_op_title {
        "SELECT op_id, op_type, target_spec_id, target_req_key, payload_json, raw_text, status, title
         FROM pending_ops
         WHERE status IN ('pending', 'conflict')
         ORDER BY op_id ASC"
    } else {
        "SELECT op_id, op_type, target_spec_id, target_req_key, payload_json, raw_text, status, ''
         FROM pending_ops
         WHERE status IN ('pending', 'conflict')
         ORDER BY op_id ASC"
    };
    let mut op_stmt = spec_conn.prepare(op_sql)?;
    let ops = op_stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
        ))
    })?;
    for row in ops {
        let (op_id, op_type, target_spec_id, target_req_key, payload_json, raw_text, status, op_title) =
            row?;
        let sid = target_spec_id.unwrap_or_default();
        let title = if op_title.trim().is_empty() {
            format!("op#{op_id} ({op_type}/{status}) {sid}")
        } else {
            format!("op#{op_id} {op_title} ({op_type}/{status}) {sid}")
        };
        let content = format!(
            "{} {} {} {} {}",
            op_title,
            target_req_key.unwrap_or_default(),
            payload_json,
            raw_text,
            sid
        );
        insert.execute(params![
            "pending_op",
            format!("op:{op_id}"),
            sid,
            title,
            content
        ])?;
    }

    drop(insert);
    tx.commit()?;
    Ok(())
}

/// Sanitize user input into safe quoted FTS5 tokens so hyphens like `GAM-030`
/// are never misinterpreted as FTS5 `NOT` operators.
fn sanitize_fts_query(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .map(|tok| tok.replace('"', "\"\""))
        .filter(|tok| !tok.is_empty())
        .map(|tok| format!("\"{tok}\""))
        .collect();
    tokens.join(" ")
}

pub fn search(cache_conn: &Connection, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let fts_query = sanitize_fts_query(trimmed);
    let mut hits = Vec::new();

    if !fts_query.is_empty() {
        let res = (|| -> rusqlite::Result<Vec<SearchHit>> {
            let mut stmt = cache_conn.prepare(
                "SELECT entity_kind, entity_id, spec_id, title,
                        snippet(specs_fts, 4, '[', ']', '...', 18),
                        bm25(specs_fts)
                 FROM specs_fts
                 WHERE specs_fts MATCH ?1
                 ORDER BY bm25(specs_fts) ASC, spec_id ASC, entity_id ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![fts_query, limit as i64], |row| {
                Ok(SearchHit {
                    entity_kind: row.get(0)?,
                    entity_id: row.get(1)?,
                    spec_id: row.get(2)?,
                    title: row.get(3)?,
                    snippet: row.get(4)?,
                    score: row.get(5)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })();

        if let Ok(found) = res {
            hits = found;
        }
    }

    // Fallback substring match for partial tokens (e.g. "GOLD") when FTS returns empty.
    if hits.is_empty() {
        let pattern = format!("%{}%", trimmed.to_lowercase());
        let mut stmt = cache_conn.prepare(
            "SELECT entity_kind, entity_id, spec_id, title, substr(content, 1, 160)
             FROM specs_fts
             WHERE lower(title) LIKE ?1 OR lower(content) LIKE ?1
             ORDER BY spec_id ASC, entity_id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], |row| {
            Ok(SearchHit {
                entity_kind: row.get(0)?,
                entity_id: row.get(1)?,
                spec_id: row.get(2)?,
                title: row.get(3)?,
                snippet: row.get(4)?,
                score: 0.0,
            })
        })?;
        for r in rows {
            hits.push(r?);
        }
    }

    Ok(hits)
}

pub fn lookup_symbol(
    cache_conn: &Connection,
    file_path: &str,
    symbol_name: &str,
) -> Result<Option<ExtractedSymbol>> {
    let dot_name = symbol_name.replace("::", ".");
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, name, qualified_name, kind, literal_value,
                line_start, line_end, byte_start, byte_end
         FROM symbols
         WHERE file_path = ?1
           AND (qualified_name = ?2 OR qualified_name = ?3 OR name = ?2)
         ORDER BY
           CASE
             WHEN qualified_name = ?2 THEN 0
             WHEN qualified_name = ?3 THEN 1
             ELSE 2
           END,
           line_start ASC
         LIMIT 1",
    )?;
    Ok(stmt
        .query_row(params![file_path, symbol_name, dot_name], row_to_symbol)
        .optional()?)
}

pub fn list_symbols_by_name(
    cache_conn: &Connection,
    symbol_name: &str,
) -> Result<Vec<ExtractedSymbol>> {
    let leaf = symbol_name
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(symbol_name);
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, name, qualified_name, kind, literal_value,
                line_start, line_end, byte_start, byte_end
         FROM symbols
         WHERE qualified_name = ?1 OR name = ?2
         ORDER BY file_path ASC, line_start ASC
         LIMIT 10",
    )?;
    let rows = stmt.query_map(params![symbol_name, leaf], row_to_symbol)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_symbols_in_file(
    cache_conn: &Connection,
    file_path: &str,
) -> Result<Vec<ExtractedSymbol>> {
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, name, qualified_name, kind, literal_value,
                line_start, line_end, byte_start, byte_end
         FROM symbols
         WHERE file_path = ?1
         ORDER BY line_start ASC, qualified_name ASC",
    )?;
    let rows = stmt.query_map([file_path], row_to_symbol)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_anchors_for_spec(cache_conn: &Connection, spec_id: &str) -> Result<Vec<CodeAnchor>> {
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, spec_id, req_key, attached_symbol, line_start, line_end
         FROM code_anchors
         WHERE spec_id = ?1
         ORDER BY file_path ASC, line_start ASC",
    )?;
    let rows = stmt.query_map([spec_id], row_to_anchor)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_anchors_in_file(cache_conn: &Connection, file_path: &str) -> Result<Vec<CodeAnchor>> {
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, spec_id, req_key, attached_symbol, line_start, line_end
         FROM code_anchors
         WHERE file_path = ?1
         ORDER BY line_start ASC, spec_id ASC",
    )?;
    let rows = stmt.query_map([file_path], row_to_anchor)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_all_anchors(cache_conn: &Connection) -> Result<Vec<CodeAnchor>> {
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, spec_id, req_key, attached_symbol, line_start, line_end
         FROM code_anchors
         ORDER BY file_path ASC, line_start ASC, spec_id ASC",
    )?;
    let rows = stmt.query_map([], row_to_anchor)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn row_to_symbol(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExtractedSymbol> {
    let line_start: i64 = row.get(5)?;
    let line_end: i64 = row.get(6)?;
    let byte_start: i64 = row.get(7)?;
    let byte_end: i64 = row.get(8)?;
    Ok(ExtractedSymbol {
        file_path: row.get(0)?,
        name: row.get(1)?,
        qualified_name: row.get(2)?,
        kind: row.get(3)?,
        literal_value: row.get(4)?,
        line_start: line_start.max(0) as usize,
        line_end: line_end.max(0) as usize,
        byte_start: byte_start.max(0) as usize,
        byte_end: byte_end.max(0) as usize,
    })
}

fn row_to_anchor(row: &rusqlite::Row<'_>) -> rusqlite::Result<CodeAnchor> {
    let line_start: i64 = row.get(4)?;
    let line_end: i64 = row.get(5)?;
    Ok(CodeAnchor {
        file_path: row.get(0)?,
        spec_id: row.get(1)?,
        req_key: row.get(2)?,
        attached_symbol: row.get(3)?,
        line_start: line_start.max(0) as usize,
        line_end: line_end.max(0) as usize,
    })
}
