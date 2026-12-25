use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::Connection;

use crate::config::Config;
use crate::drift::evaluate_drift;
use crate::error::Result;
use crate::model::{CheckReport, Diagnostic, OpStatus, ParamDriftStatus, Severity};
use crate::oltp::list_ops;
use crate::repo::{
    list_code_bindings, list_outgoing_links, list_params, list_requirements, list_specs,
};

pub fn run_check(
    root: &Path,
    cfg: &Config,
    spec_conn: &Connection,
    cache_conn: &Connection,
) -> Result<CheckReport> {
    let mut diagnostics = Vec::new();
    let specs = list_specs(spec_conn)?;
    let allowed_statuses: BTreeSet<&str> = cfg
        .conventions
        .statuses
        .iter()
        .map(String::as_str)
        .collect();

    let mut spec_map = BTreeMap::new();
    let mut req_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut param_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for spec in &specs {
        spec_map.insert(spec.id.clone(), spec);
        let reqs = list_requirements(spec_conn, &spec.id)?;
        req_map.insert(spec.id.clone(), reqs.keys().cloned().collect());
        let ps = list_params(spec_conn, &spec.id)?;
        param_map.insert(spec.id.clone(), ps.keys().cloned().collect());
    }

    // Track ownership collisions: (target_path, target_symbol, binding_kind) -> set of spec_ids
    let mut ownership: BTreeMap<(String, String, String), BTreeSet<String>> = BTreeMap::new();

    for spec in &specs {
        // 1. Status validity
        if !allowed_statuses.contains(spec.status.as_str()) {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "invalid_status".into(),
                entity: spec.id.clone(),
                message: format!(
                    "spec '{}' has unknown status '{}'",
                    spec.id, spec.status
                ),
                suggestion: Some(format!(
                    "use one of: {}",
                    cfg.conventions.statuses.join(", ")
                )),
            });
        }

        // 2. Parent existence & cycle check
        if let Some(ref pid) = spec.parent_id {
            if !spec_map.contains_key(pid) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    code: "dangling_parent".into(),
                    entity: spec.id.clone(),
                    message: format!("spec '{}' references missing parent '{}'", spec.id, pid),
                    suggestion: Some("create the parent spec or clear parent_id".into()),
                });
            } else {
                let mut seen = BTreeSet::new();
                let mut cursor = Some(spec.id.as_str());
                while let Some(id) = cursor {
                    if !seen.insert(id) {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Error,
                            code: "parent_cycle".into(),
                            entity: spec.id.clone(),
                            message: format!("hierarchy cycle detected involving '{}'", spec.id),
                            suggestion: Some("break the parent_id cycle".into()),
                        });
                        break;
                    }
                    cursor = spec_map
                        .get(id)
                        .and_then(|s| s.parent_id.as_deref());
                }
            }
        }

        // 3. Inline spec_links target validation
        for link in list_outgoing_links(spec_conn, &spec.id)? {
            if !spec_map.contains_key(&link.dst_spec_id) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    code: "broken_spec_link".into(),
                    entity: spec.id.clone(),
                    message: format!(
                        "link [[{}]] in '{}' points to missing spec '{}'",
                        format_link_target(&link.dst_spec_id, link.dst_req_key.as_deref()),
                        spec.id,
                        link.dst_spec_id
                    ),
                    suggestion: Some(format!("add spec '{}' or fix the pointer", link.dst_spec_id)),
                });
                continue;
            }
            if let Some(ref anchor) = link.dst_req_key {
                if let Some(pname) = anchor.strip_prefix("param:") {
                    let has_param = param_map
                        .get(&link.dst_spec_id)
                        .map(|s| s.contains(pname))
                        .unwrap_or(false);
                    if !has_param {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Error,
                            code: "broken_param_link".into(),
                            entity: spec.id.clone(),
                            message: format!(
                                "link [[{}#param:{pname}]] points to missing param '{pname}'",
                                link.dst_spec_id
                            ),
                            suggestion: Some(format!(
                                "define param '{pname}' on '{}'",
                                link.dst_spec_id
                            )),
                        });
                    }
                } else {
                    let has_req = req_map
                        .get(&link.dst_spec_id)
                        .map(|s| s.contains(anchor))
                        .unwrap_or(false);
                    if !has_req {
                        diagnostics.push(Diagnostic {
                            severity: Severity::Error,
                            code: "broken_req_link".into(),
                            entity: spec.id.clone(),
                            message: format!(
                                "link [[{}#{anchor}]] points to missing requirement '{anchor}'",
                                link.dst_spec_id
                            ),
                            suggestion: Some(format!(
                                "add requirement '{anchor}' to '{}'",
                                link.dst_spec_id
                            )),
                        });
                    }
                }
            }
        }

        // 4. Code binding checks
        for b in list_code_bindings(spec_conn, &spec.id)? {
            let bound_path = root.join(&b.target_path);
            if !bound_path.exists() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    code: "missing_bound_file".into(),
                    entity: spec.id.clone(),
                    message: format!(
                        "binding on '{}' points to missing file '{}'",
                        spec.id, b.target_path
                    ),
                    suggestion: Some("verify path or update binding after rename/move".into()),
                });
            }

            if b.binding_kind == "implements" || b.binding_kind == "param" {
                ownership
                    .entry((
                        b.target_path.clone(),
                        b.target_symbol.clone(),
                        b.binding_kind.clone(),
                    ))
                    .or_default()
                    .insert(spec.id.clone());
            }
        }
    }

    // 5. Ownership collisions across specs
    for ((path, sym, kind), owners) in ownership {
        if owners.len() > 1 {
            let list: Vec<&str> = owners.iter().map(String::as_str).collect();
            let target = if sym.is_empty() {
                path
            } else {
                format!("{path}::{sym}")
            };
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "ownership_collision".into(),
                entity: target.clone(),
                message: format!(
                    "multiple specs claim '{kind}' ownership of '{target}': {}",
                    list.join(", ")
                ),
                suggestion: Some(
                    "assign exclusive ownership to one spec and link others with [[ID]]".into(),
                ),
            });
        }
    }

    // 6. Unresolved conflict ops in OLTP inbox
    for op in list_ops(spec_conn, Some(OpStatus::Conflict), None)? {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "unresolved_conflict".into(),
            entity: format!("op#{}", op.op_id),
            message: format!(
                "pending op#{} ({}) on '{}' is in conflict: {}",
                op.op_id,
                op.op_type,
                op.target_spec_id.as_deref().unwrap_or("<none>"),
                op.conflict_reason
                    .as_deref()
                    .unwrap_or("unresolved conflict")
            ),
            suggestion: Some("resolve or reject the conflicting op before releasing".into()),
        });
    }

    // 7. Live AST/data drift checks (params, symbols, orphan @spec anchors)
    let drift = evaluate_drift(root, spec_conn, cache_conn, None)?;
    for p in drift.param_checks {
        match p.status {
            ParamDriftStatus::Mismatch => diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "param_mismatch".into(),
                entity: format!("{}#param:{}", p.spec_id, p.param_name),
                message: format!(
                    "param '{}' expected '{}' but found '{}' at line {}",
                    p.param_name,
                    p.expected_value,
                    p.actual_value.unwrap_or_default(),
                    p.actual_line.unwrap_or(0)
                ),
                suggestion: p.suggestion,
            }),
            ParamDriftStatus::MissingSymbol => diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "missing_param_symbol".into(),
                entity: format!("{}#param:{}", p.spec_id, p.param_name),
                message: format!(
                    "param '{}' binding '{}' symbol not found",
                    p.param_name,
                    p.bind_target.unwrap_or_default()
                ),
                suggestion: p.suggestion,
            }),
            ParamDriftStatus::MissingFile => diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "missing_param_file".into(),
                entity: format!("{}#param:{}", p.spec_id, p.param_name),
                message: format!(
                    "param '{}' binding '{}' file does not exist",
                    p.param_name,
                    p.bind_target.unwrap_or_default()
                ),
                suggestion: p.suggestion,
            }),
            ParamDriftStatus::NonLiteral => diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                code: "non_literal_param".into(),
                entity: format!("{}#param:{}", p.spec_id, p.param_name),
                message: format!(
                    "param '{}' bound symbol at line {} is not a scalar literal",
                    p.param_name,
                    p.actual_line.unwrap_or(0)
                ),
                suggestion: p.suggestion,
            }),
            ParamDriftStatus::Matched | ParamDriftStatus::Unbound => {}
        }
    }
    for b in drift.broken_bindings {
        if b.reason != "bound file does not exist" {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "missing_bound_symbol".into(),
                entity: format!("{}::{}", b.target_path, b.target_symbol),
                message: format!("binding on '{}' broken: {}", b.spec_id, b.reason),
                suggestion: b.suggestions.into_iter().next(),
            });
        }
    }
    for a in drift.orphan_anchors {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "orphan_code_anchor".into(),
            entity: format!("{}:{}", a.file_path, a.line_start),
            message: a.reason,
            suggestion: Some("update or remove the stale @spec / Spec: comment".into()),
        });
    }

    let error_count = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warning_count = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();

    Ok(CheckReport {
        ok: error_count == 0,
        error_count,
        warning_count,
        diagnostics,
    })
}

fn format_link_target(spec_id: &str, req_key: Option<&str>) -> String {
    match req_key {
        Some(k) => format!("{spec_id}#{k}"),
        None => spec_id.to_string(),
    }
}
