use std::sync::OnceLock;

use regex::Regex;

use crate::model::{CodeAnchor, ExtractedSymbol};

fn header_spec_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:##|//|#)\s*Spec:\s*([A-Za-z0-9_.-]+(?:#[A-Za-z0-9_.:-]+)?(?:\s*,\s*[A-Za-z0-9_.-]+(?:#[A-Za-z0-9_.:-]+)?)*)",
        )
        .expect("valid header spec regex")
    })
}

fn inline_anchor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:##|//|#)\s*@spec\s+([A-Za-z0-9_.-]+(?:#[A-Za-z0-9_.:-]+)?(?:\s*,\s*[A-Za-z0-9_.-]+(?:#[A-Za-z0-9_.:-]+)?)*)",
        )
        .expect("valid inline @spec regex")
    })
}

pub fn extract_anchors(
    rel_path: &str,
    source: &str,
    symbols: &[ExtractedSymbol],
) -> Vec<CodeAnchor> {
    let mut anchors = Vec::new();
    let header_re = header_spec_re();
    let inline_re = inline_anchor_re();

    for (idx, line) in source.lines().enumerate() {
        let line_no = idx + 1;

        if line_no <= 15 {
            if let Some(caps) = header_re.captures(line) {
                let raw_list = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                for target in raw_list.split(',') {
                    if let Some((spec_id, req_key)) = parse_anchor_target(target) {
                        anchors.push(CodeAnchor {
                            file_path: rel_path.to_string(),
                            spec_id,
                            req_key,
                            attached_symbol: None,
                            line_start: line_no,
                            line_end: line_no,
                        });
                    }
                }
            }
        }

        if let Some(caps) = inline_re.captures(line) {
            let raw_list = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let attached_symbol = find_next_symbol(line_no, symbols);
            for target in raw_list.split(',') {
                if let Some((spec_id, req_key)) = parse_anchor_target(target) {
                    anchors.push(CodeAnchor {
                        file_path: rel_path.to_string(),
                        spec_id,
                        req_key,
                        attached_symbol: attached_symbol.clone(),
                        line_start: line_no,
                        line_end: line_no,
                    });
                }
            }
        }
    }

    anchors
}

fn parse_anchor_target(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.split_once('#') {
        Some((spec, req)) if !spec.trim().is_empty() => {
            let rk = req.trim();
            Some((
                spec.trim().to_string(),
                if rk.is_empty() {
                    None
                } else {
                    Some(rk.to_string())
                },
            ))
        }
        Some(_) => None,
        None => Some((trimmed.to_string(), None)),
    }
}

/// Attach an inline `@spec` comment on line `L` to the closest following symbol
/// within 6 lines (allowing blank lines, doc comments, or attributes in between).
fn find_next_symbol(anchor_line: usize, symbols: &[ExtractedSymbol]) -> Option<String> {
    symbols
        .iter()
        .filter(|s| s.line_start >= anchor_line && s.line_start <= anchor_line + 6)
        .min_by_key(|s| (s.line_start, s.byte_start))
        .map(|s| s.qualified_name.clone())
}
