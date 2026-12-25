use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::Connection;

use crate::cache::{list_all_anchors, list_symbols_by_name, lookup_symbol};
use crate::error::Result;
use crate::extract::{normalize_literal, normalize_rel_path};
use crate::model::{
    AnchorDriftItem, BindingDriftItem, DriftReport, ParamDriftItem, ParamDriftStatus,
    ResolvedBinding,
};
use crate::repo::{list_code_bindings, list_params, list_requirements, list_specs};

pub fn evaluate_drift(
    root: &Path,
    spec_conn: &Connection,
    cache_conn: &Connection,
    spec_filter: Option<&str>,
) -> Result<DriftReport> {
    let specs = list_specs(spec_conn)?;
    let mut spec_reqs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for s in &specs {
        let reqs = list_requirements(spec_conn, &s.id)?;
        spec_reqs.insert(s.id.clone(), reqs.keys().cloned().collect());
    }

    let mut param_checks = Vec::new();
    let mut broken_bindings = Vec::new();
    let mut resolved_bindings = Vec::new();
    let mut orphan_anchors = Vec::new();

    for spec in &specs {
        if let Some(filter) = spec_filter {
            if spec.id != filter {
                continue;
            }
        }

        // 1. Live parameter checks
        for p in list_params(spec_conn, &spec.id)?.into_values() {
            let Some(ref raw_bind) = p.bind_target.clone().filter(|s| !s.trim().is_empty()) else {
                param_checks.push(ParamDriftItem {
                    spec_id: spec.id.clone(),
                    param_name: p.name,
                    value_type: p.value_type,
                    expected_value: p.expected_value,
                    bind_target: None,
                    actual_value: None,
                    actual_line: None,
                    status: ParamDriftStatus::Unbound,
                    suggestion: None,
                });
                continue;
            };

            let Some((raw_file, raw_sym)) = raw_bind.split_once("::") else {
                param_checks.push(ParamDriftItem {
                    spec_id: spec.id.clone(),
                    param_name: p.name,
                    value_type: p.value_type,
                    expected_value: p.expected_value,
                    bind_target: Some(raw_bind.clone()),
                    actual_value: None,
                    actual_line: None,
                    status: ParamDriftStatus::MissingSymbol,
                    suggestion: Some("use format 'path/to/file::SYMBOL'".into()),
                });
                continue;
            };

            let file_path = normalize_rel_path(raw_file.trim());
            let sym_name = raw_sym.trim();

            if !root.join(&file_path).exists() {
                let suggestion = suggest_symbol_location(cache_conn, &file_path, sym_name)?;
                param_checks.push(ParamDriftItem {
                    spec_id: spec.id.clone(),
                    param_name: p.name,
                    value_type: p.value_type,
                    expected_value: p.expected_value,
                    bind_target: Some(raw_bind.clone()),
                    actual_value: None,
                    actual_line: None,
                    status: ParamDriftStatus::MissingFile,
                    suggestion,
                });
                continue;
            }

            match lookup_symbol(cache_conn, &file_path, sym_name)? {
                None => {
                    let suggestion = suggest_symbol_location(cache_conn, &file_path, sym_name)?;
                    param_checks.push(ParamDriftItem {
                        spec_id: spec.id.clone(),
                        param_name: p.name,
                        value_type: p.value_type,
                        expected_value: p.expected_value,
                        bind_target: Some(raw_bind.clone()),
                        actual_value: None,
                        actual_line: None,
                        status: ParamDriftStatus::MissingSymbol,
                        suggestion,
                    });
                }
                Some(sym) => match sym.literal_value {
                    None => {
                        param_checks.push(ParamDriftItem {
                            spec_id: spec.id.clone(),
                            param_name: p.name,
                            value_type: p.value_type,
                            expected_value: p.expected_value,
                            bind_target: Some(raw_bind.clone()),
                            actual_value: None,
                            actual_line: Some(sym.line_start),
                            status: ParamDriftStatus::NonLiteral,
                            suggestion: Some("bound symbol is not a scalar literal".into()),
                        });
                    }
                    Some(actual) => {
                        let matched = values_match(&p.value_type, &p.expected_value, &actual);
                        param_checks.push(ParamDriftItem {
                            spec_id: spec.id.clone(),
                            param_name: p.name,
                            value_type: p.value_type,
                            expected_value: p.expected_value,
                            bind_target: Some(raw_bind.clone()),
                            actual_value: Some(actual),
                            actual_line: Some(sym.line_start),
                            status: if matched {
                                ParamDriftStatus::Matched
                            } else {
                                ParamDriftStatus::Mismatch
                            },
                            suggestion: if matched {
                                None
                            } else {
                                Some(format!(
                                    "update spec param or {}:{}",
                                    file_path, sym.line_start
                                ))
                            },
                        });
                    }
                },
            }
        }

        // 2. Code binding resolution
        for b in list_code_bindings(spec_conn, &spec.id)? {
            let file_path = normalize_rel_path(&b.target_path);
            let sym_name = b.target_symbol.trim();

            if !root.join(&file_path).exists() {
                let mut suggestions = Vec::new();
                if !sym_name.is_empty() {
                    if let Some(s) = suggest_symbol_location(cache_conn, &file_path, sym_name)? {
                        suggestions.push(s);
                    }
                }
                broken_bindings.push(BindingDriftItem {
                    spec_id: spec.id.clone(),
                    req_key: b.req_key,
                    target_path: file_path,
                    target_symbol: b.target_symbol,
                    binding_kind: b.binding_kind,
                    reason: "bound file does not exist".into(),
                    suggestions,
                });
                continue;
            }

            if sym_name.is_empty() {
                resolved_bindings.push(ResolvedBinding {
                    spec_id: spec.id.clone(),
                    req_key: b.req_key,
                    target_path: file_path,
                    target_symbol: String::new(),
                    binding_kind: b.binding_kind,
                    line_start: 1,
                    line_end: 1,
                    literal_value: None,
                });
                continue;
            }

            match lookup_symbol(cache_conn, &file_path, sym_name)? {
                Some(sym) => {
                    resolved_bindings.push(ResolvedBinding {
                        spec_id: spec.id.clone(),
                        req_key: b.req_key,
                        target_path: file_path,
                        target_symbol: sym.qualified_name,
                        binding_kind: b.binding_kind,
                        line_start: sym.line_start,
                        line_end: sym.line_end,
                        literal_value: sym.literal_value,
                    });
                }
                None => {
                    let mut suggestions = Vec::new();
                    if let Some(s) = suggest_symbol_location(cache_conn, &file_path, sym_name)? {
                        suggestions.push(s);
                    }
                    broken_bindings.push(BindingDriftItem {
                        spec_id: spec.id.clone(),
                        req_key: b.req_key,
                        target_path: file_path,
                        reason: format!("symbol '{sym_name}' not found in file"),
                        target_symbol: b.target_symbol,
                        binding_kind: b.binding_kind,
                        suggestions,
                    });
                }
            }
        }
    }

    // 3. Orphan @spec / Spec: anchor checks
    for anchor in list_all_anchors(cache_conn)? {
        if let Some(filter) = spec_filter {
            if anchor.spec_id != filter {
                continue;
            }
        }
        match spec_reqs.get(&anchor.spec_id) {
            None => orphan_anchors.push(AnchorDriftItem {
                file_path: anchor.file_path,
                line_start: anchor.line_start,
                spec_id: anchor.spec_id.clone(),
                req_key: anchor.req_key,
                attached_symbol: anchor.attached_symbol,
                reason: format!("anchor references missing spec '{}'", anchor.spec_id),
            }),
            Some(reqs) => {
                if let Some(ref rk) = anchor.req_key {
                    if !rk.starts_with("param:") && !reqs.contains(rk) {
                        orphan_anchors.push(AnchorDriftItem {
                            file_path: anchor.file_path,
                            line_start: anchor.line_start,
                            spec_id: anchor.spec_id.clone(),
                            req_key: Some(rk.clone()),
                            attached_symbol: anchor.attached_symbol,
                            reason: format!(
                                "anchor references missing requirement '{}#{rk}'",
                                anchor.spec_id
                            ),
                        });
                    }
                }
            }
        }
    }

    let has_param_error = param_checks.iter().any(|p| {
        matches!(
            p.status,
            ParamDriftStatus::Mismatch
                | ParamDriftStatus::MissingFile
                | ParamDriftStatus::MissingSymbol
        )
    });
    let ok = !has_param_error && broken_bindings.is_empty() && orphan_anchors.is_empty();

    Ok(DriftReport {
        ok,
        param_checks,
        broken_bindings,
        orphan_anchors,
        resolved_bindings,
    })
}

fn suggest_symbol_location(
    cache_conn: &Connection,
    excluded_file: &str,
    sym_name: &str,
) -> Result<Option<String>> {
    let matches = list_symbols_by_name(cache_conn, sym_name)?;
    let alt = matches.into_iter().find(|s| s.file_path != excluded_file);
    Ok(alt.map(|s| {
        format!(
            "symbol '{}' found in {}:{}",
            s.qualified_name, s.file_path, s.line_start
        )
    }))
}

pub fn values_match(value_type: &str, expected: &str, actual: &str) -> bool {
    let exp = normalize_literal(expected);
    let act = normalize_literal(actual);
    match value_type.to_ascii_lowercase().as_str() {
        "int" | "integer" => match (exp.parse::<i64>(), act.parse::<i64>()) {
            (Ok(a), Ok(b)) => a == b,
            _ => exp == act,
        },
        "float" | "number" => match (exp.parse::<f64>(), act.parse::<f64>()) {
            (Ok(a), Ok(b)) => (a - b).abs() < 1e-6,
            _ => exp == act,
        },
        "bool" | "boolean" => exp.eq_ignore_ascii_case(&act),
        "json" => match (
            serde_json::from_str::<serde_json::Value>(&exp),
            serde_json::from_str::<serde_json::Value>(&act),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => exp == act,
        },
        _ => exp == act,
    }
}
