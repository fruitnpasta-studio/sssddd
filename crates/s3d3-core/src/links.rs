use crate::model::SpecLink;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLink {
    pub dst_spec_id: String,
    pub dst_req_key: Option<String>,
    pub link_type: String,
    pub span_start: usize,
    pub span_end: usize,
}

/// Extract inline symbolic pointers such as:
/// - `[[RES-001]]` -> `dst_spec_id = "RES-001"`, `dst_req_key = None`, `link_type = "spec_ref"`
/// - `[[RES-001#R2]]` -> `dst_spec_id = "RES-001"`, `dst_req_key = Some("R2")`, `link_type = "req_ref"`
/// - `[[RES-001#param:GOLD_CAP]]` -> `dst_spec_id = "RES-001"`, `dst_req_key = Some("param:GOLD_CAP")`, `link_type = "param_ref"`
///
/// Returned `span_start` and `span_end` are UTF-8 byte offsets into `text`.
pub fn parse_inline_links(text: &str) -> Vec<ParsedLink> {
    let mut links = Vec::new();
    let mut cursor = 0usize;

    while let Some(rel_start) = text[cursor..].find("[[") {
        let start = cursor + rel_start;
        let inner_start = start + 2;
        let Some(rel_end) = text[inner_start..].find("]]") else {
            break;
        };
        let inner_end = inner_start + rel_end;
        let end = inner_end + 2;
        let raw_inner = text[inner_start..inner_end].trim();

        if !raw_inner.is_empty() && !raw_inner.contains('\n') && !raw_inner.contains("[[") {
            let (spec_part, anchor_part) = match raw_inner.split_once('#') {
                Some((s, a)) => (s.trim(), Some(a.trim())),
                None => (raw_inner, None),
            };

            if is_valid_spec_id(spec_part) {
                let (dst_req_key, link_type) = match anchor_part {
                    None | Some("") => (None, "spec_ref".to_string()),
                    Some(a) if a.starts_with("param:") && a.len() > 6 => {
                        (Some(a.to_string()), "param_ref".to_string())
                    }
                    Some(a) => (Some(a.to_string()), "req_ref".to_string()),
                };

                links.push(ParsedLink {
                    dst_spec_id: spec_part.to_string(),
                    dst_req_key,
                    link_type,
                    span_start: start,
                    span_end: end,
                });
            }
        }

        cursor = end;
    }

    links
}

fn is_valid_spec_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub fn parsed_to_model(
    src_spec_id: &str,
    src_req_key: Option<&str>,
    parsed: ParsedLink,
) -> SpecLink {
    SpecLink {
        id: 0,
        src_spec_id: src_spec_id.to_string(),
        src_req_key: src_req_key.map(str::to_string),
        dst_spec_id: parsed.dst_spec_id,
        dst_req_key: parsed.dst_req_key,
        link_type: parsed.link_type,
        span_start: parsed.span_start,
        span_end: parsed.span_end,
    }
}
