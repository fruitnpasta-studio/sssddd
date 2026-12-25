use std::collections::{BTreeSet, VecDeque};

use rusqlite::Connection;

use crate::cache::{list_anchors_for_spec, list_anchors_in_file};
use crate::error::Result;
use crate::extract::normalize_rel_path;
use crate::model::{CodeAnchor, ImpactReport};
use crate::repo::{
    get_spec, list_acs, list_code_bindings, list_incoming_links, list_params, list_specs,
};

pub fn analyze_impact(
    spec_conn: &Connection,
    cache_conn: &Connection,
    target: &str,
) -> Result<ImpactReport> {
    let mut direct_specs: BTreeSet<String> = BTreeSet::new();
    let mut direct_requirements: BTreeSet<String> = BTreeSet::new();
    let mut bound_files: BTreeSet<String> = BTreeSet::new();
    let mut anchors: Vec<CodeAnchor> = Vec::new();

    let target_kind = if get_spec(spec_conn, target)?.is_some() {
        direct_specs.insert(target.to_string());
        for b in list_code_bindings(spec_conn, target)? {
            bound_files.insert(normalize_rel_path(&b.target_path));
        }
        for p in list_params(spec_conn, target)?.into_values() {
            if let Some(bt) = p.bind_target {
                if let Some((f, _)) = bt.split_once("::") {
                    bound_files.insert(normalize_rel_path(f.trim()));
                }
            }
        }
        anchors = list_anchors_for_spec(cache_conn, target)?;
        for a in &anchors {
            bound_files.insert(a.file_path.clone());
        }
        "spec".to_string()
    } else {
        let (file_raw, sym_opt) = match target.split_once("::") {
            Some((f, s)) => (f.trim(), Some(s.trim())),
            None => (target.trim(), None),
        };
        let file_path = normalize_rel_path(file_raw);
        let sym_dot = sym_opt.map(|s| s.replace("::", "."));
        bound_files.insert(file_path.clone());

        for spec in list_specs(spec_conn)? {
            for b in list_code_bindings(spec_conn, &spec.id)? {
                if normalize_rel_path(&b.target_path) != file_path {
                    continue;
                }
                let sym_matches = match sym_opt {
                    None => true,
                    Some(sym) => {
                        b.target_symbol.is_empty()
                            || b.target_symbol == sym
                            || b.target_symbol.replace("::", ".")
                                == sym_dot.as_deref().unwrap_or("")
                    }
                };
                if sym_matches {
                    direct_specs.insert(spec.id.clone());
                    if !b.req_key.is_empty() {
                        direct_requirements.insert(format!("{}#{}", spec.id, b.req_key));
                    }
                }
            }

            for p in list_params(spec_conn, &spec.id)?.into_values() {
                if let Some(bt) = p.bind_target {
                    if let Some((pf, ps)) = bt.split_once("::") {
                        if normalize_rel_path(pf.trim()) == file_path {
                            let sym_matches = match sym_opt {
                                None => true,
                                Some(sym) => {
                                    ps.trim() == sym
                                        || ps.trim().replace("::", ".")
                                            == sym_dot.as_deref().unwrap_or("")
                                }
                            };
                            if sym_matches {
                                direct_specs.insert(spec.id.clone());
                                direct_requirements.insert(format!("{}#param:{}", spec.id, p.name));
                            }
                        }
                    }
                }
            }
        }

        for a in list_anchors_in_file(cache_conn, &file_path)? {
            let sym_matches = match sym_opt {
                None => true,
                Some(sym) => match a.attached_symbol.as_deref() {
                    None => true,
                    Some(attached) => {
                        attached == sym
                            || attached.replace("::", ".") == sym_dot.as_deref().unwrap_or("")
                    }
                },
            };
            if sym_matches {
                direct_specs.insert(a.spec_id.clone());
                if let Some(ref rk) = a.req_key {
                    direct_requirements.insert(format!("{}#{rk}", a.spec_id));
                }
                anchors.push(a);
            }
        }

        if sym_opt.is_some() {
            "symbol".to_string()
        } else {
            "file".to_string()
        }
    };

    // Downstream BFS over incoming spec_links (dst -> src) and hierarchy children (parent -> child)
    let all_specs = list_specs(spec_conn)?;
    let mut visited: BTreeSet<String> = direct_specs.clone();
    let mut queue: VecDeque<String> = direct_specs.iter().cloned().collect();
    let mut downstream_specs: BTreeSet<String> = BTreeSet::new();

    while let Some(current) = queue.pop_front() {
        for link in list_incoming_links(spec_conn, &current)? {
            if visited.insert(link.src_spec_id.clone()) {
                downstream_specs.insert(link.src_spec_id.clone());
                queue.push_back(link.src_spec_id);
            }
        }
        for s in &all_specs {
            if s.parent_id.as_deref() == Some(current.as_str()) && visited.insert(s.id.clone()) {
                downstream_specs.insert(s.id.clone());
                queue.push_back(s.id.clone());
            }
        }
    }

    // Collect tests across direct + downstream specs
    let mut bound_tests: BTreeSet<String> = BTreeSet::new();
    for sid in direct_specs.iter().chain(downstream_specs.iter()) {
        for b in list_code_bindings(spec_conn, sid)? {
            if b.binding_kind == "test" {
                let target_s = if b.target_symbol.is_empty() {
                    normalize_rel_path(&b.target_path)
                } else {
                    format!("{}::{}", normalize_rel_path(&b.target_path), b.target_symbol)
                };
                bound_tests.insert(target_s);
            }
        }
        for ac in list_acs(spec_conn, sid)?.into_values() {
            if let Some(tb) = ac.test_binding.filter(|s| !s.trim().is_empty()) {
                bound_tests.insert(tb);
            }
        }
    }

    Ok(ImpactReport {
        target: target.to_string(),
        target_kind,
        direct_specs: direct_specs.into_iter().collect(),
        direct_requirements: direct_requirements.into_iter().collect(),
        downstream_specs: downstream_specs.into_iter().collect(),
        bound_files: bound_files.into_iter().collect(),
        bound_tests: bound_tests.into_iter().collect(),
        anchors,
    })
}
