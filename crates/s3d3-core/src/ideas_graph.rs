use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection};

use crate::db::has_table;
use crate::error::{Result, S3d3Error};
use crate::links::parse_inline_links;
use crate::model::{IdeaEdge, IdeaGraph, IdeaGraphNode, SpecGraphEdge};
use crate::oltp::list_ops;
use crate::repo::now_epoch_secs;

/// Record a directed edge from a human/agent idea (`pending_ops.op_id`) to a spec,
/// requirement, param, or another idea.
#[allow(clippy::too_many_arguments)]
pub fn record_idea_edge(
    conn: &Connection,
    src_op_id: i64,
    dst_kind: &str,
    dst_id: &str,
    relation: &str,
    rev_id: Option<i64>,
    confidence: &str,
    confidence_score: f64,
) -> Result<IdeaEdge> {
    if !has_table(conn, "idea_edges")? {
        return Err(S3d3Error::Conflict(
            "idea_edges table missing (schema v3 required)".into(),
        ));
    }
    let clean_kind = dst_kind.trim().to_ascii_lowercase();
    let clean_rel = relation.trim().to_ascii_lowercase();
    let clean_dst = dst_id.trim();
    if clean_dst.is_empty() {
        return Err(S3d3Error::InvalidInput("dst_id cannot be empty".into()));
    }
    let conf = normalize_confidence(confidence);
    let score = confidence_score.clamp(0.0, 1.0);
    let now = now_epoch_secs();

    conn.execute(
        "INSERT INTO idea_edges
            (src_op_id, dst_kind, dst_id, relation, rev_id, confidence, confidence_score, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(src_op_id, dst_kind, dst_id, relation) DO UPDATE SET
            rev_id = COALESCE(excluded.rev_id, idea_edges.rev_id),
            confidence = excluded.confidence,
            confidence_score = excluded.confidence_score",
        params![src_op_id, clean_kind, clean_dst, clean_rel, rev_id, conf, score, now],
    )?;

    let edge = conn.query_row(
        "SELECT id, src_op_id, dst_kind, dst_id, relation, rev_id, confidence, confidence_score, created_at
         FROM idea_edges
         WHERE src_op_id = ?1 AND dst_kind = ?2 AND dst_id = ?3 AND relation = ?4",
        params![src_op_id, clean_kind, clean_dst, clean_rel],
        row_to_edge,
    )?;
    Ok(edge)
}

/// Record that an idea landed on a canonical spec (and optional requirement key) at `rev_id`.
pub fn record_idea_landing(
    conn: &Connection,
    op_id: i64,
    spec_id: &str,
    req_key: Option<&str>,
    rev_id: Option<i64>,
    confidence: &str,
    confidence_score: f64,
) -> Result<IdeaEdge> {
    let (dst_kind, dst_id) = match req_key.filter(|k| !k.trim().is_empty()) {
        Some(k) => ("requirement", format!("{spec_id}#{k}")),
        None => ("spec", spec_id.to_string()),
    };
    let edge = record_idea_edge(
        conn,
        op_id,
        dst_kind,
        &dst_id,
        "landed_on",
        rev_id,
        confidence,
        confidence_score,
    )?;
    // Also attach a spec-level edge when landing on a requirement so Mind Map highlighting catches it.
    if dst_kind == "requirement" {
        let _ = record_idea_edge(
            conn,
            op_id,
            "spec",
            spec_id,
            "landed_on",
            rev_id,
            confidence,
            confidence_score,
        );
    }
    Ok(edge)
}

/// Mark an idea as permanently landed (`status = 'compacted'`) across one or more specs.
pub fn land_idea(
    conn: &Connection,
    op_id: i64,
    spec_ids: &[String],
    confidence: &str,
    confidence_score: f64,
) -> Result<Vec<IdeaEdge>> {
    if spec_ids.is_empty() {
        return Err(S3d3Error::InvalidInput(
            "land_idea requires at least one spec ID".into(),
        ));
    }
    let now = now_epoch_secs();
    let changed = conn.execute(
        "UPDATE pending_ops
         SET status = 'compacted', conflict_reason = NULL, compacted_at = ?2
         WHERE op_id = ?1",
        params![op_id, now],
    )?;
    if changed == 0 {
        return Err(S3d3Error::NotFound(format!("pending op {op_id}")));
    }
    let mut edges = Vec::new();
    for sid in spec_ids {
        let clean = sid.trim();
        if clean.is_empty() {
            continue;
        }
        edges.push(record_idea_landing(
            conn,
            op_id,
            clean,
            None,
            None,
            confidence,
            confidence_score,
        )?);
        let _ = crate::attachments::propagate_op_attachments_to_spec(conn, op_id, clean);
    }
    Ok(edges)
}

/// Parse inline `[[SPEC-ID]]` references inside an idea's raw_text and record `relates_to` edges.
pub fn extract_explicit_idea_links(conn: &Connection, op_id: i64, raw_text: &str) -> Result<()> {
    if !has_table(conn, "idea_edges")? || raw_text.trim().is_empty() {
        return Ok(());
    }
    let mut seen = BTreeSet::new();
    for link in parse_inline_links(raw_text) {
        if seen.insert(link.dst_spec_id.clone()) {
            let _ = record_idea_edge(
                conn,
                op_id,
                "spec",
                &link.dst_spec_id,
                "relates_to",
                None,
                "EXTRACTED",
                1.0,
            );
        }
    }
    Ok(())
}

/// List idea graph edges (optionally filtered by source `op_id`). Returns empty on v1/v2 DBs.
pub fn list_idea_edges(conn: &Connection, op_id: Option<i64>) -> Result<Vec<IdeaEdge>> {
    if !has_table(conn, "idea_edges")? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    match op_id {
        Some(id) => {
            let mut stmt = conn.prepare(
                "SELECT id, src_op_id, dst_kind, dst_id, relation, rev_id, confidence, confidence_score, created_at
                 FROM idea_edges WHERE src_op_id = ?1 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([id], row_to_edge)?;
            for r in rows {
                out.push(r?);
            }
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT id, src_op_id, dst_kind, dst_id, relation, rev_id, confidence, confidence_score, created_at
                 FROM idea_edges ORDER BY src_op_id ASC, id ASC",
            )?;
            let rows = stmt.query_map([], row_to_edge)?;
            for r in rows {
                out.push(r?);
            }
        }
    }
    Ok(out)
}

/// List all idea edges pointing to a given `spec_id` (both `spec` and `spec#Rk`).
pub fn ideas_for_spec(conn: &Connection, spec_id: &str) -> Result<Vec<IdeaEdge>> {
    if !has_table(conn, "idea_edges")? {
        return Ok(Vec::new());
    }
    let req_prefix = format!("{spec_id}#%");
    let mut stmt = conn.prepare(
        "SELECT id, src_op_id, dst_kind, dst_id, relation, rev_id, confidence, confidence_score, created_at
         FROM idea_edges
         WHERE (dst_kind = 'spec' AND dst_id = ?1)
            OR (dst_kind = 'requirement' AND dst_id LIKE ?2)
         ORDER BY created_at DESC, id DESC",
    )?;
    let rows = stmt.query_map(params![spec_id, req_prefix], row_to_edge)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Build the full Ideas Graph connecting permanent idea nodes to specs and other ideas.
pub fn build_idea_graph(conn: &Connection) -> Result<IdeaGraph> {
    let ops = list_ops(conn, None, None)?;
    let edges = list_idea_edges(conn, None)?;

    let mut landed_map: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    let mut related_map: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    let mut idea_link_map: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    let mut spec_to_ideas: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();

    for e in &edges {
        match e.dst_kind.as_str() {
            "spec" => {
                if e.relation == "landed_on" {
                    landed_map
                        .entry(e.src_op_id)
                        .or_default()
                        .insert(e.dst_id.clone());
                } else {
                    related_map
                        .entry(e.src_op_id)
                        .or_default()
                        .insert(e.dst_id.clone());
                }
                spec_to_ideas
                    .entry(e.dst_id.clone())
                    .or_default()
                    .insert(e.src_op_id);
            }
            "requirement" => {
                let sid = e.dst_id.split('#').next().unwrap_or(&e.dst_id).to_string();
                if e.relation == "landed_on" {
                    landed_map.entry(e.src_op_id).or_default().insert(sid.clone());
                } else {
                    related_map.entry(e.src_op_id).or_default().insert(sid.clone());
                }
                spec_to_ideas.entry(sid).or_default().insert(e.src_op_id);
            }
            "idea" => {
                idea_link_map
                    .entry(e.src_op_id)
                    .or_default()
                    .insert(format!("{}:{}", e.relation, e.dst_id));
            }
            _ => {}
        }
    }

    let nodes = ops
        .into_iter()
        .map(|op| {
            let mut landed = landed_map.remove(&op.op_id).unwrap_or_default();
            let related = related_map.remove(&op.op_id).unwrap_or_default();
            if op.status == crate::model::OpStatus::Compacted {
                if let Some(ref tid) = op.target_spec_id {
                    if !tid.trim().is_empty() {
                        landed.insert(tid.clone());
                        spec_to_ideas.entry(tid.clone()).or_default().insert(op.op_id);
                    }
                }
            }
            IdeaGraphNode {
                op_id: op.op_id,
                status: op.status,
                op_type: op.op_type,
                author: op.author,
                target_spec_id: op.target_spec_id,
                title: op.title,
                raw_text: op.raw_text,
                confidence: op.confidence,
                confidence_score: op.confidence_score,
                landed_specs: landed.into_iter().collect(),
                related_specs: related.into_iter().collect(),
                linked_ideas: idea_link_map
                    .remove(&op.op_id)
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
            }
        })
        .collect();

    let spec_map = spec_to_ideas
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    let mut spec_edges = Vec::new();
    if has_table(conn, "specs")? {
        let mut stmt = conn.prepare(
            "SELECT parent_id, id FROM specs WHERE parent_id IS NOT NULL ORDER BY parent_id, id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (parent, child) = r?;
            spec_edges.push(SpecGraphEdge {
                src: parent,
                dst: child,
                kind: "parent".to_string(),
            });
        }
    }
    if has_table(conn, "spec_links")? {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT src_spec_id, dst_spec_id FROM spec_links ORDER BY src_spec_id, dst_spec_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (src, dst) = r?;
            spec_edges.push(SpecGraphEdge {
                src,
                dst,
                kind: "link".to_string(),
            });
        }
    }

    Ok(IdeaGraph {
        nodes,
        edges,
        spec_to_ideas: spec_map,
        spec_edges,
    })
}

fn normalize_confidence(raw: &str) -> &'static str {
    match raw.trim().to_ascii_uppercase().as_str() {
        "INFERRED" => "INFERRED",
        "AMBIGUOUS" => "AMBIGUOUS",
        _ => "EXTRACTED",
    }
}

fn row_to_edge(row: &rusqlite::Row<'_>) -> rusqlite::Result<IdeaEdge> {
    Ok(IdeaEdge {
        id: row.get(0)?,
        src_op_id: row.get(1)?,
        dst_kind: row.get(2)?,
        dst_id: row.get(3)?,
        relation: row.get(4)?,
        rev_id: row.get(5)?,
        confidence: row.get(6)?,
        confidence_score: row.get(7)?,
        created_at: row.get(8)?,
    })
}
