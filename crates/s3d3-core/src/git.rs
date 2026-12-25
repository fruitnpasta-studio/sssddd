use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use rusqlite::Connection;
use tempfile::TempDir;

use crate::db::open_spec_db_readonly;
use crate::error::{Result, S3d3Error};
use crate::model::{FieldDiff, GitCommitSummary, GitDiffReport, OpStatus, SpecDiff, SpecSnapshot};
use crate::oltp::list_ops;
use crate::repo::{get_spec_snapshot, list_specs};

/// Render any `s3d3.db` file into a deterministic, human-readable text format
/// suitable for `.gitattributes` `diff=s3d3` (`git config diff.s3d3.textconv`).
pub fn render_textconv(db_path: &Path) -> Result<String> {
    let conn = open_spec_db_readonly(db_path)?;
    let mut out = String::new();

    for spec in list_specs(&conn)? {
        let Some(snap) = get_spec_snapshot(&conn, &spec.id)? else {
            continue;
        };
        writeln!(out, "[spec {}] {}", snap.spec.id, snap.spec.title).unwrap();
        writeln!(out, "  status: {}", snap.spec.status).unwrap();
        if let Some(ref pid) = snap.spec.parent_id {
            writeln!(out, "  parent: {pid}").unwrap();
        }
        if !snap.spec.summary.is_empty() {
            writeln!(out, "  summary: {}", snap.spec.summary.replace('\n', " ")).unwrap();
        }
        if !snap.spec.body.is_empty() {
            writeln!(out, "  body:").unwrap();
            for line in snap.spec.body.lines() {
                writeln!(out, "    {line}").unwrap();
            }
        }
        for (key, req) in &snap.requirements {
            writeln!(out, "  req {key} [{}]: {}", req.kind, req.text).unwrap();
        }
        for (key, ac) in &snap.acceptance_criteria {
            let mark = if ac.checked { "x" } else { " " };
            writeln!(out, "  ac [{mark}] {key}: {}", ac.text).unwrap();
        }
        for (name, p) in &snap.params {
            let bind = p
                .bind_target
                .as_deref()
                .map(|b| format!(" -> {b}"))
                .unwrap_or_default();
            writeln!(
                out,
                "  param {name} ({}) = {}{bind}",
                p.value_type, p.expected_value
            )
            .unwrap();
        }
        for b in &snap.code_bindings {
            let sym = if b.target_symbol.is_empty() {
                String::new()
            } else {
                format!("::{}", b.target_symbol)
            };
            let req = if b.req_key.is_empty() {
                String::new()
            } else {
                format!(" [{}]", b.req_key)
            };
            writeln!(
                out,
                "  bind ({}){req}: {}{sym}",
                b.binding_kind, b.target_path
            )
            .unwrap();
        }
        for att in crate::attachments::list_spec_attachments(&conn, &snap.spec.id)? {
            writeln!(
                out,
                "  attachment {}: {} ({}, {} B)",
                att.id, att.filename, att.mime_type, att.size_bytes
            )
            .unwrap();
        }
        writeln!(out).unwrap();
    }

    let pending = list_ops(&conn, Some(OpStatus::Pending), None)?;
    let conflicts = list_ops(&conn, Some(OpStatus::Conflict), None)?;
    if !pending.is_empty() || !conflicts.is_empty() {
        writeln!(out, "[oltp queue]").unwrap();
        for op in pending.into_iter().chain(conflicts.into_iter()) {
            writeln!(
                out,
                "  op#{} ({}/{}) target={}: {}{}",
                op.op_id,
                op.op_type,
                op.status,
                op.target_spec_id.as_deref().unwrap_or("<none>"),
                op.raw_text.replace('\n', " "),
                op.conflict_reason
                    .as_deref()
                    .map(|r| format!(" [CONFLICT: {r}]"))
                    .unwrap_or_default()
            )
            .unwrap();
        }
    }

    Ok(out)
}

/// Compare `s3d3.db` (and bound code files) between `rev_a` and `rev_b`
/// (or working-tree `s3d3.db` if `rev_b` is `None`).
pub fn git_diff(
    repo_root: &Path,
    spec_db_rel: &str,
    rev_a: &str,
    rev_b: Option<&str>,
) -> Result<GitDiffReport> {
    let tmp = TempDir::new()?;
    let db_a_path = tmp.path().join("a.db");
    let db_a_bytes = git_show_bytes(repo_root, rev_a, spec_db_rel)?;
    fs::write(&db_a_path, db_a_bytes)?;

    let (rev_b_label, db_b_path) = match rev_b {
        Some(rb) => {
            let p = tmp.path().join("b.db");
            let bytes = git_show_bytes(repo_root, rb, spec_db_rel)?;
            fs::write(&p, bytes)?;
            (rb.to_string(), p)
        }
        None => ("WORKTREE".to_string(), repo_root.join(spec_db_rel)),
    };

    let conn_a = open_spec_db_readonly(&db_a_path)?;
    let conn_b = open_spec_db_readonly(&db_b_path)?;

    let snaps_a = load_all_snapshots(&conn_a)?;
    let snaps_b = load_all_snapshots(&conn_b)?;
    let changed_code_files = git_changed_files(repo_root, rev_a, rev_b, spec_db_rel)?;

    let all_ids: BTreeSet<String> = snaps_a
        .keys()
        .chain(snaps_b.keys())
        .cloned()
        .collect();

    let mut spec_diffs = Vec::new();
    for id in all_ids {
        match (snaps_a.get(&id), snaps_b.get(&id)) {
            (None, Some(after)) => {
                let changed_bound_files = matching_bound_files(after, &changed_code_files);
                spec_diffs.push(SpecDiff {
                    spec_id: id,
                    change_kind: "added".into(),
                    field_diffs: vec![FieldDiff {
                        field: "title".into(),
                        before: String::new(),
                        after: after.spec.title.clone(),
                    }],
                    requirement_diffs: after
                        .requirements
                        .iter()
                        .map(|(k, r)| FieldDiff {
                            field: k.clone(),
                            before: String::new(),
                            after: r.text.clone(),
                        })
                        .collect(),
                    param_diffs: after
                        .params
                        .iter()
                        .map(|(k, p)| FieldDiff {
                            field: k.clone(),
                            before: String::new(),
                            after: p.expected_value.clone(),
                        })
                        .collect(),
                    binding_diffs: after
                        .code_bindings
                        .iter()
                        .map(|b| FieldDiff {
                            field: format_binding(b),
                            before: String::new(),
                            after: b.binding_kind.clone(),
                        })
                        .collect(),
                    changed_bound_files,
                });
            }
            (Some(before), None) => {
                let changed_bound_files = matching_bound_files(before, &changed_code_files);
                spec_diffs.push(SpecDiff {
                    spec_id: id,
                    change_kind: "removed".into(),
                    field_diffs: vec![FieldDiff {
                        field: "title".into(),
                        before: before.spec.title.clone(),
                        after: String::new(),
                    }],
                    requirement_diffs: before
                        .requirements
                        .iter()
                        .map(|(k, r)| FieldDiff {
                            field: k.clone(),
                            before: r.text.clone(),
                            after: String::new(),
                        })
                        .collect(),
                    param_diffs: before
                        .params
                        .iter()
                        .map(|(k, p)| FieldDiff {
                            field: k.clone(),
                            before: p.expected_value.clone(),
                            after: String::new(),
                        })
                        .collect(),
                    binding_diffs: before
                        .code_bindings
                        .iter()
                        .map(|b| FieldDiff {
                            field: format_binding(b),
                            before: b.binding_kind.clone(),
                            after: String::new(),
                        })
                        .collect(),
                    changed_bound_files,
                });
            }
            (Some(before), Some(after)) => {
                let diff = diff_snapshots(&id, before, after, &changed_code_files);
                if !diff.field_diffs.is_empty()
                    || !diff.requirement_diffs.is_empty()
                    || !diff.param_diffs.is_empty()
                    || !diff.binding_diffs.is_empty()
                    || !diff.changed_bound_files.is_empty()
                {
                    spec_diffs.push(diff);
                }
            }
            (None, None) => {}
        }
    }

    Ok(GitDiffReport {
        rev_a: rev_a.to_string(),
        rev_b: rev_b_label,
        spec_diffs,
        changed_code_files,
    })
}

fn load_all_snapshots(conn: &Connection) -> Result<BTreeMap<String, SpecSnapshot>> {
    let mut map = BTreeMap::new();
    for spec in list_specs(conn)? {
        if let Some(snap) = get_spec_snapshot(conn, &spec.id)? {
            map.insert(spec.id, snap);
        }
    }
    Ok(map)
}

fn diff_snapshots(
    spec_id: &str,
    before: &SpecSnapshot,
    after: &SpecSnapshot,
    changed_code_files: &BTreeMap<String, String>,
) -> SpecDiff {
    let mut field_diffs = Vec::new();
    let check_field = |diffs: &mut Vec<FieldDiff>, name: &str, a: &str, b: &str| {
        if a != b {
            diffs.push(FieldDiff {
                field: name.to_string(),
                before: a.to_string(),
                after: b.to_string(),
            });
        }
    };
    check_field(&mut field_diffs, "title", &before.spec.title, &after.spec.title);
    check_field(&mut field_diffs, "status", &before.spec.status, &after.spec.status);
    check_field(
        &mut field_diffs,
        "parent_id",
        before.spec.parent_id.as_deref().unwrap_or(""),
        after.spec.parent_id.as_deref().unwrap_or(""),
    );
    check_field(&mut field_diffs, "summary", &before.spec.summary, &after.spec.summary);
    check_field(&mut field_diffs, "body", &before.spec.body, &after.spec.body);

    let mut requirement_diffs = Vec::new();
    let req_keys: BTreeSet<_> = before
        .requirements
        .keys()
        .chain(after.requirements.keys())
        .collect();
    for k in req_keys {
        match (before.requirements.get(k), after.requirements.get(k)) {
            (None, Some(r)) => requirement_diffs.push(FieldDiff {
                field: k.clone(),
                before: String::new(),
                after: format!("[{}] {}", r.kind, r.text),
            }),
            (Some(r), None) => requirement_diffs.push(FieldDiff {
                field: k.clone(),
                before: format!("[{}] {}", r.kind, r.text),
                after: String::new(),
            }),
            (Some(r1), Some(r2)) if r1.kind != r2.kind || r1.text != r2.text => {
                requirement_diffs.push(FieldDiff {
                    field: k.clone(),
                    before: format!("[{}] {}", r1.kind, r1.text),
                    after: format!("[{}] {}", r2.kind, r2.text),
                });
            }
            _ => {}
        }
    }

    let mut param_diffs = Vec::new();
    let param_keys: BTreeSet<_> = before.params.keys().chain(after.params.keys()).collect();
    for k in param_keys {
        match (before.params.get(k), after.params.get(k)) {
            (None, Some(p)) => param_diffs.push(FieldDiff {
                field: k.clone(),
                before: String::new(),
                after: p.expected_value.clone(),
            }),
            (Some(p), None) => param_diffs.push(FieldDiff {
                field: k.clone(),
                before: p.expected_value.clone(),
                after: String::new(),
            }),
            (Some(p1), Some(p2))
                if p1.expected_value != p2.expected_value
                    || p1.value_type != p2.value_type
                    || p1.bind_target != p2.bind_target =>
            {
                param_diffs.push(FieldDiff {
                    field: k.clone(),
                    before: p1.expected_value.clone(),
                    after: p2.expected_value.clone(),
                });
            }
            _ => {}
        }
    }

    let binds_a: BTreeMap<String, String> = before
        .code_bindings
        .iter()
        .map(|b| (format_binding(b), b.binding_kind.clone()))
        .collect();
    let binds_b: BTreeMap<String, String> = after
        .code_bindings
        .iter()
        .map(|b| (format_binding(b), b.binding_kind.clone()))
        .collect();
    let mut binding_diffs = Vec::new();
    let bind_keys: BTreeSet<_> = binds_a.keys().chain(binds_b.keys()).collect();
    for k in bind_keys {
        match (binds_a.get(k), binds_b.get(k)) {
            (None, Some(v)) => binding_diffs.push(FieldDiff {
                field: k.clone(),
                before: String::new(),
                after: v.clone(),
            }),
            (Some(v), None) => binding_diffs.push(FieldDiff {
                field: k.clone(),
                before: v.clone(),
                after: String::new(),
            }),
            _ => {}
        }
    }

    let mut bound_set = BTreeSet::new();
    for f in matching_bound_files(before, changed_code_files) {
        bound_set.insert(f);
    }
    for f in matching_bound_files(after, changed_code_files) {
        bound_set.insert(f);
    }

    SpecDiff {
        spec_id: spec_id.to_string(),
        change_kind: "modified".into(),
        field_diffs,
        requirement_diffs,
        param_diffs,
        binding_diffs,
        changed_bound_files: bound_set.into_iter().collect(),
    }
}

fn format_binding(b: &crate::model::CodeBinding) -> String {
    if b.target_symbol.is_empty() {
        b.target_path.clone()
    } else {
        format!("{}::{}", b.target_path, b.target_symbol)
    }
}

fn matching_bound_files(
    snap: &SpecSnapshot,
    changed_code_files: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut set = BTreeSet::new();
    for b in &snap.code_bindings {
        if changed_code_files.contains_key(&b.target_path) {
            set.insert(b.target_path.clone());
        }
    }
    set.into_iter().collect()
}

fn git_show_bytes(repo_root: &Path, rev: &str, rel_path: &str) -> Result<Vec<u8>> {
    let spec = format!("{rev}:{rel_path}");
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("show")
        .arg(&spec)
        .output()
        .map_err(|e| S3d3Error::Git(format!("failed to invoke git: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(S3d3Error::Git(format!(
            "git show {spec} failed: {}",
            stderr.trim()
        )));
    }
    Ok(out.stdout)
}

fn git_changed_files(
    repo_root: &Path,
    rev_a: &str,
    rev_b: Option<&str>,
    spec_db_rel: &str,
) -> Result<BTreeMap<String, String>> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo_root)
        .arg("diff")
        .arg("--name-status")
        .arg(rev_a);
    if let Some(rb) = rev_b {
        cmd.arg(rb);
    }
    let out = cmd
        .output()
        .map_err(|e| S3d3Error::Git(format!("failed to invoke git diff: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(S3d3Error::Git(format!(
            "git diff failed: {}",
            stderr.trim()
        )));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut files = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 2 {
            let status = parts[0].to_string();
            let path = parts.last().copied().unwrap_or("").to_string();
            if path != spec_db_rel && !path.is_empty() {
                files.insert(path, status);
            }
        }
    }
    Ok(files)
}

/// Return recent git commit summaries (empty vec if not a git repo or no commits).
pub fn git_log(repo_root: &Path, limit: usize) -> Result<Vec<GitCommitSummary>> {
    let n = limit.max(1).to_string();
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("log")
        .arg("-n")
        .arg(&n)
        .arg("--pretty=format:%H%x1f%h%x1f%cs%x1f%s")
        .output();
    let Ok(output) = out else {
        return Ok(Vec::new());
    };
    if !output.status.success() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut commits = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() >= 4 {
            commits.push(GitCommitSummary {
                sha: parts[0].to_string(),
                short_sha: parts[1].to_string(),
                date: parts[2].to_string(),
                subject: parts[3].to_string(),
            });
        }
    }
    Ok(commits)
}
