use crate::error::{Result, S3d3Error};
use crate::extract::normalize_literal;
use crate::model::ExtractedSymbol;

pub fn extract_json(rel_path: &str, source: &str) -> Result<Vec<ExtractedSymbol>> {
    let val: serde_json::Value = serde_json::from_str(source)?;
    let mut out = Vec::new();
    walk_json(rel_path, source, "", &val, &mut out);
    Ok(out)
}

fn walk_json(
    rel_path: &str,
    source: &str,
    prefix: &str,
    val: &serde_json::Value,
    out: &mut Vec<ExtractedSymbol>,
) {
    match val {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                match v {
                    serde_json::Value::Object(_) => walk_json(rel_path, source, &path, v, out),
                    serde_json::Value::Null => {
                        let line = find_key_line(source, k);
                        out.push(ExtractedSymbol {
                            file_path: rel_path.to_string(),
                            name: k.clone(),
                            qualified_name: path,
                            kind: "data".into(),
                            literal_value: Some("null".into()),
                            line_start: line,
                            line_end: line,
                            byte_start: 0,
                            byte_end: 0,
                        });
                    }
                    serde_json::Value::Bool(b) => {
                        let line = find_key_line(source, k);
                        out.push(ExtractedSymbol {
                            file_path: rel_path.to_string(),
                            name: k.clone(),
                            qualified_name: path,
                            kind: "data".into(),
                            literal_value: Some(b.to_string()),
                            line_start: line,
                            line_end: line,
                            byte_start: 0,
                            byte_end: 0,
                        });
                    }
                    serde_json::Value::Number(n) => {
                        let line = find_key_line(source, k);
                        out.push(ExtractedSymbol {
                            file_path: rel_path.to_string(),
                            name: k.clone(),
                            qualified_name: path,
                            kind: "data".into(),
                            literal_value: Some(n.to_string()),
                            line_start: line,
                            line_end: line,
                            byte_start: 0,
                            byte_end: 0,
                        });
                    }
                    serde_json::Value::String(s) => {
                        let line = find_key_line(source, k);
                        out.push(ExtractedSymbol {
                            file_path: rel_path.to_string(),
                            name: k.clone(),
                            qualified_name: path,
                            kind: "data".into(),
                            literal_value: Some(s.clone()),
                            line_start: line,
                            line_end: line,
                            byte_start: 0,
                            byte_end: 0,
                        });
                    }
                    serde_json::Value::Array(_) => {
                        let line = find_key_line(source, k);
                        out.push(ExtractedSymbol {
                            file_path: rel_path.to_string(),
                            name: k.clone(),
                            qualified_name: path,
                            kind: "data".into(),
                            literal_value: Some(v.to_string()),
                            line_start: line,
                            line_end: line,
                            byte_start: 0,
                            byte_end: 0,
                        });
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn extract_toml(rel_path: &str, source: &str) -> Result<Vec<ExtractedSymbol>> {
    let val: toml::Value = toml::from_str(source)
        .map_err(|e| S3d3Error::InvalidInput(format!("TOML parse error in {rel_path}: {e}")))?;
    let mut out = Vec::new();
    walk_toml(rel_path, source, "", &val, &mut out);
    Ok(out)
}

fn walk_toml(
    rel_path: &str,
    source: &str,
    prefix: &str,
    val: &toml::Value,
    out: &mut Vec<ExtractedSymbol>,
) {
    if let toml::Value::Table(tbl) = val {
        for (k, v) in tbl {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            match v {
                toml::Value::Table(_) => walk_toml(rel_path, source, &path, v, out),
                toml::Value::String(s) => {
                    let line = find_toml_key_line(source, prefix, k);
                    out.push(ExtractedSymbol {
                        file_path: rel_path.to_string(),
                        name: k.clone(),
                        qualified_name: path,
                        kind: "data".into(),
                        literal_value: Some(s.clone()),
                        line_start: line,
                        line_end: line,
                        byte_start: 0,
                        byte_end: 0,
                    });
                }
                _ => {
                    let line = find_toml_key_line(source, prefix, k);
                    out.push(ExtractedSymbol {
                        file_path: rel_path.to_string(),
                        name: k.clone(),
                        qualified_name: path,
                        kind: "data".into(),
                        literal_value: Some(v.to_string()),
                        line_start: line,
                        line_end: line,
                        byte_start: 0,
                        byte_end: 0,
                    });
                }
            }
        }
    }
}

/// Extract fields from Godot `.tres` resource files (`[resource]` and `[sub_resource ... id="..."]`).
pub fn extract_tres(rel_path: &str, source: &str) -> Result<Vec<ExtractedSymbol>> {
    let mut out = Vec::new();
    let mut section_prefix: Option<String> = None;

    for (idx, raw_line) in source.lines().enumerate() {
        let line = raw_line.trim();
        let line_no = idx + 1;
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let inner = line[1..line.len() - 1].trim();
            if inner == "resource" {
                section_prefix = Some(String::new());
            } else if inner.starts_with("sub_resource") {
                let id = extract_attr(inner, "id").unwrap_or_else(|| "sub_resource".into());
                section_prefix = Some(format!("{id}."));
            } else {
                section_prefix = None;
            }
            continue;
        }

        let Some(ref prefix) = section_prefix else {
            continue;
        };
        if let Some((key_raw, val_raw)) = line.split_once('=') {
            let key = key_raw.trim();
            if key.is_empty() {
                continue;
            }
            let val = val_raw.trim();
            let qname = format!("{prefix}{key}");
            out.push(ExtractedSymbol {
                file_path: rel_path.to_string(),
                name: key.to_string(),
                qualified_name: qname,
                kind: "data".into(),
                literal_value: Some(normalize_literal(val)),
                line_start: line_no,
                line_end: line_no,
                byte_start: 0,
                byte_end: 0,
            });
        }
    }

    Ok(out)
}

fn extract_attr(header: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = header.find(&needle)? + needle.len();
    let end = header[start..].find('"')? + start;
    Some(header[start..end].to_string())
}

fn find_key_line(source: &str, key: &str) -> usize {
    let needle = format!("\"{key}\"");
    for (idx, line) in source.lines().enumerate() {
        if line.contains(&needle) {
            return idx + 1;
        }
    }
    1
}

fn find_toml_key_line(source: &str, section: &str, key: &str) -> usize {
    let mut current_section = String::new();
    for (idx, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            current_section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        if current_section == section {
            if let Some((lhs, _)) = line.split_once('=') {
                if lhs.trim() == key {
                    return idx + 1;
                }
            }
        }
    }
    1
}
