use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use crate::cache::{list_anchors_for_spec, lookup_symbol};
use crate::error::Result;
use crate::extract::normalize_rel_path;
use crate::model::{MergedSpecView, OpStatus, ResolvedBinding, Spec, TreeNode};
use crate::oltp::list_ops;
use crate::repo::{
    get_spec, list_acs, list_code_bindings, list_incoming_links, list_outgoing_links, list_params,
    list_requirements, list_specs,
};

/// Build a deterministic hierarchical tree of all canonical nodes (`spec`, `principle`, `adr`),
/// annotated with active pending op counts and conflict counts.
pub fn build_tree(spec_conn: &Connection) -> Result<Vec<TreeNode>> {
    let specs = list_specs(spec_conn)?;
    let mut pending_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut conflict_counts: BTreeMap<String, usize> = BTreeMap::new();

    for op in list_ops(spec_conn, None, None)? {
        let Some(sid) = op.target_spec_id else {
            continue;
        };
        match op.status {
            OpStatus::Pending => *pending_counts.entry(sid).or_default() += 1,
            OpStatus::Conflict => *conflict_counts.entry(sid).or_default() += 1,
            OpStatus::Compacted | OpStatus::Rejected => {}
        }
    }

    let spec_ids: BTreeSet<String> = specs.iter().map(|s| s.id.clone()).collect();
    let mut children_map: BTreeMap<Option<String>, Vec<Spec>> = BTreeMap::new();
    for spec in specs {
        // If parent_id points to a missing spec, promote to root so it stays visible.
        let key = spec
            .parent_id
            .clone()
            .filter(|pid| spec_ids.contains(pid));
        children_map.entry(key).or_default().push(spec);
    }

    fn build_branch(
        parent: Option<&str>,
        children_map: &BTreeMap<Option<String>, Vec<Spec>>,
        pending_counts: &BTreeMap<String, usize>,
        conflict_counts: &BTreeMap<String, usize>,
        visited: &mut BTreeSet<String>,
    ) -> Vec<TreeNode> {
        let key = parent.map(str::to_string);
        let Some(siblings) = children_map.get(&key) else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        for s in siblings {
            if !visited.insert(s.id.clone()) {
                continue;
            }
            let children = build_branch(
                Some(&s.id),
                children_map,
                pending_counts,
                conflict_counts,
                visited,
            );
            nodes.push(TreeNode {
                id: s.id.clone(),
                title: s.title.clone(),
                status: s.status.clone(),
                spec_kind: s.spec_kind.clone(),
                parent_id: s.parent_id.clone(),
                pending_op_count: pending_counts.get(&s.id).copied().unwrap_or(0),
                conflict_count: conflict_counts.get(&s.id).copied().unwrap_or(0),
                children,
            });
        }
        nodes
    }

    let mut visited = BTreeSet::new();
    Ok(build_branch(
        None,
        &children_map,
        &pending_counts,
        &conflict_counts,
        &mut visited,
    ))
}

/// Read the Merged View for a spec: canonical Main state overlaid with active
/// `pending_ops` (`pending` and `conflict`), live resolved code bindings, and `@spec` anchors.
pub fn get_merged_spec(
    spec_conn: &Connection,
    cache_conn: &Connection,
    spec_id: &str,
) -> Result<MergedSpecView> {
    let spec = get_spec(spec_conn, spec_id)?;
    let all_specs = list_specs(spec_conn)?;
    let children: Vec<String> = all_specs
        .into_iter()
        .filter(|s| s.parent_id.as_deref() == Some(spec_id))
        .map(|s| s.id)
        .collect();

    let (requirements, acceptance_criteria, params, outgoing_links, incoming_links, code_bindings) =
        if spec.is_some() {
            (
                list_requirements(spec_conn, spec_id)?,
                list_acs(spec_conn, spec_id)?,
                list_params(spec_conn, spec_id)?,
                list_outgoing_links(spec_conn, spec_id)?,
                list_incoming_links(spec_conn, spec_id)?,
                list_code_bindings(spec_conn, spec_id)?,
            )
        } else {
            (
                BTreeMap::new(),
                BTreeMap::new(),
                BTreeMap::new(),
                Vec::new(),
                list_incoming_links(spec_conn, spec_id)?,
                Vec::new(),
            )
        };

    let all_ops = list_ops(spec_conn, None, Some(spec_id))?;
    let active_ops: Vec<_> = all_ops
        .into_iter()
        .filter(|op| matches!(op.status, OpStatus::Pending | OpStatus::Conflict))
        .collect();

    let mut conflicts = Vec::new();
    for op in &active_ops {
        if op.status == OpStatus::Conflict {
            conflicts.push(format!(
                "op#{}: {}",
                op.op_id,
                op.conflict_reason
                    .clone()
                    .unwrap_or_else(|| "unresolved conflict".into())
            ));
        }
    }

    let mut resolved_bindings = Vec::new();
    for b in &code_bindings {
        let fp = normalize_rel_path(&b.target_path);
        if b.target_symbol.trim().is_empty() {
            continue;
        }
        if let Some(sym) = lookup_symbol(cache_conn, &fp, b.target_symbol.trim())? {
            resolved_bindings.push(ResolvedBinding {
                spec_id: b.spec_id.clone(),
                req_key: b.req_key.clone(),
                target_path: fp,
                target_symbol: sym.qualified_name,
                binding_kind: b.binding_kind.clone(),
                line_start: sym.line_start,
                line_end: sym.line_end,
                literal_value: sym.literal_value,
            });
        }
    }
    let code_anchors = list_anchors_for_spec(cache_conn, spec_id)?;

    Ok(MergedSpecView {
        spec,
        children,
        requirements,
        acceptance_criteria,
        params,
        outgoing_links,
        incoming_links,
        code_bindings,
        resolved_bindings,
        code_anchors,
        pending_ops: active_ops,
        conflicts,
    })
}
