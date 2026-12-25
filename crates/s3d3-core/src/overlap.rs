use std::collections::BTreeSet;

use rusqlite::Connection;

use crate::error::Result;
use crate::model::{PriorDecision, SpecSnapshot};
use crate::repo::{list_requirements, list_specs};

const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "can", "was", "where", "what", "when",
    "how", "why", "who", "this", "that", "with", "from", "have", "has", "want", "back", "bring",
    "please", "show", "make", "into", "its", "our", "your", "they", "them", "will", "would",
    "should", "could", "about", "just", "like", "also", "some", "more", "other", "than", "then",
    "only", "very", "still", "here", "there", "does", "did", "been", "being", "get", "got", "add",
    "use", "using", "let", "out", "off", "put", "set", "see", "new", "need", "needs", "sure",
    "know", "ask", "asked",
];

/// Convert Unix epoch seconds to UTC `YYYY-MM-DD` (Howard Hinnant's civil-from-days).
pub fn format_epoch_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y_adj = if m <= 2 { y + 1 } else { y };
    format!("{y_adj:04}-{m:02}-{d:02}")
}

/// Extract deterministic, deduplicated keywords (lowercase ASCII alphanumeric, len >= 3, minus stop words).
pub fn extract_keywords(text: &str) -> Vec<String> {
    let mut set = BTreeSet::new();
    for raw in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if raw.len() < 3 {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if !STOP_WORDS.contains(&lower.as_str()) {
            set.insert(lower);
        }
    }
    set.into_iter().collect()
}

fn matched_keywords(keywords: &[String], haystack: &str) -> Vec<String> {
    let lower = haystack.to_ascii_lowercase();
    let tokens: BTreeSet<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 3)
        .collect();
    keywords
        .iter()
        .filter(|kw| tokens.contains(kw.as_str()) || lower.contains(kw.as_str()))
        .cloned()
        .collect()
}

/// Deterministically find dated canonical requirements, spec summaries, and
/// removed requirements from `revisions` that overlap with `query_text`.
///
/// Works 100% offline with zero LLM API calls.
pub fn find_prior_decisions(
    spec_conn: &Connection,
    query_text: &str,
    limit: usize,
) -> Result<Vec<PriorDecision>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let keywords = extract_keywords(query_text);
    if keywords.is_empty() {
        return Ok(Vec::new());
    }
    let min_hits = if keywords.len() >= 2 { 2 } else { 1 };

    let mut results: Vec<PriorDecision> = Vec::new();
    let mut seen: BTreeSet<(String, Option<String>, String)> = BTreeSet::new();
    let mut active_req_keys: BTreeSet<(String, String)> = BTreeSet::new();

    // Load revisions newest-first once for dating active requirements & finding removed ones
    let mut rev_stmt = spec_conn.prepare(
        "SELECT rev_id, spec_id, before_json, after_json, created_at
         FROM revisions
         ORDER BY rev_id DESC",
    )?;
    let rev_rows = rev_stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut revisions = Vec::new();
    for r in rev_rows {
        revisions.push(r?);
    }

    // Helper: find latest revision that introduced/changed (spec_id, req_key)
    let find_req_rev = |spec_id: &str, req_key: &str, fallback_ts: i64| -> (Option<i64>, i64) {
        for (rev_id, sid, before_j, after_j, ts) in &revisions {
            if sid != spec_id {
                continue;
            }
            let after_text = after_j
                .as_deref()
                .and_then(|j| serde_json::from_str::<SpecSnapshot>(j).ok())
                .and_then(|s| s.requirements.get(req_key).map(|r| r.text.clone()));
            let before_text = before_j
                .as_deref()
                .and_then(|j| serde_json::from_str::<SpecSnapshot>(j).ok())
                .and_then(|s| s.requirements.get(req_key).map(|r| r.text.clone()));
            if after_text.is_some() && after_text != before_text {
                return (Some(*rev_id), *ts);
            }
        }
        for (rev_id, sid, _, _, ts) in &revisions {
            if sid == spec_id {
                return (Some(*rev_id), *ts);
            }
        }
        (None, fallback_ts)
    };

    // 1. Scan active canonical requirements & specs (including Principles & ADRs)
    for spec in list_specs(spec_conn)? {
        let req_kind_tag = match spec.spec_kind.as_str() {
            "principle" => "principle",
            "adr" => "adr",
            _ => "active_req",
        };
        let spec_kind_tag = match spec.spec_kind.as_str() {
            "principle" => "principle",
            "adr" => "adr",
            _ => "active_spec",
        };

        let reqs = list_requirements(spec_conn, &spec.id)?;
        for (req_key, req) in reqs {
            active_req_keys.insert((spec.id.clone(), req_key.clone()));
            let matched = matched_keywords(&keywords, &req.text);
            if matched.len() >= min_hits {
                let (rev_id, decided_at) = find_req_rev(&spec.id, &req_key, spec.updated_at);
                let key = (spec.id.clone(), Some(req_key.clone()), req_kind_tag.to_string());
                if seen.insert(key) {
                    results.push(PriorDecision {
                        spec_id: spec.id.clone(),
                        req_key: Some(req_key),
                        rev_id,
                        decided_at,
                        decided_date: format_epoch_date(decided_at),
                        kind: req_kind_tag.to_string(),
                        text: req.text,
                        matched_terms: matched,
                    });
                }
            }
        }

        let spec_text = format!("{} {} {}", spec.title, spec.summary, spec.body);
        let matched = matched_keywords(&keywords, &spec_text);
        if matched.len() >= min_hits {
            let (rev_id, decided_at) = revisions
                .iter()
                .find(|(_, sid, _, _, _)| sid == &spec.id)
                .map(|(rid, _, _, _, ts)| (Some(*rid), *ts))
                .unwrap_or((None, spec.updated_at));
            let key = (spec.id.clone(), None, spec_kind_tag.to_string());
            if seen.insert(key) {
                let display = if !spec.summary.is_empty() {
                    spec.summary.clone()
                } else {
                    spec.title.clone()
                };
                results.push(PriorDecision {
                    spec_id: spec.id.clone(),
                    req_key: None,
                    rev_id,
                    decided_at,
                    decided_date: format_epoch_date(decided_at),
                    kind: spec_kind_tag.to_string(),
                    text: display,
                    matched_terms: matched,
                });
            }
        }
    }

    // 2. Scan revisions for removed requirements (no longer active)
    for (rev_id, spec_id, before_j, after_j, ts) in &revisions {
        let Some(before_snap) = before_j
            .as_deref()
            .and_then(|j| serde_json::from_str::<SpecSnapshot>(j).ok())
        else {
            continue;
        };
        let after_snap = after_j
            .as_deref()
            .and_then(|j| serde_json::from_str::<SpecSnapshot>(j).ok());
        for (req_key, req) in before_snap.requirements {
            let still_in_after = after_snap
                .as_ref()
                .map(|a| a.requirements.contains_key(&req_key))
                .unwrap_or(false);
            if still_in_after || active_req_keys.contains(&(spec_id.clone(), req_key.clone())) {
                continue;
            }
            let matched = matched_keywords(&keywords, &req.text);
            if matched.len() >= min_hits {
                let key = (spec_id.clone(), Some(req_key.clone()), "removed_req".to_string());
                if seen.insert(key) {
                    results.push(PriorDecision {
                        spec_id: spec_id.clone(),
                        req_key: Some(req_key),
                        rev_id: Some(*rev_id),
                        decided_at: *ts,
                        decided_date: format_epoch_date(*ts),
                        kind: "removed_req".to_string(),
                        text: req.text,
                        matched_terms: matched,
                    });
                }
            }
        }
    }

    // Sort deterministically: most matched terms -> newest decision -> spec_id -> req_key
    results.sort_by(|a, b| {
        b.matched_terms
            .len()
            .cmp(&a.matched_terms.len())
            .then_with(|| b.decided_at.cmp(&a.decided_at))
            .then_with(|| a.spec_id.cmp(&b.spec_id))
            .then_with(|| a.req_key.cmp(&b.req_key))
    });
    results.truncate(limit);
    Ok(results)
}
