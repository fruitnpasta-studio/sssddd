use std::fmt::Write as _;

use serde_json::{json, Value};

use crate::model::{
    Author, CompactOptions, ContextPack, DriftReport, GitDiffReport, ImpactReport, MergedSpecView,
    OpStatus, OpType, ParamDriftStatus, PendingOp, PriorDecision, SearchHit, SubmitOpRequest,
    TreeNode,
};
use crate::S3d3Engine;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

pub const MCP_SERVER_INSTRUCTIONS: &str = "\
s3d3 is the source of truth for this project's specs, principles, ADRs, and ideas.\n\
Follow this Spec-Driven Development workflow automatically:\n\
1. Record first: Whenever the user asks for a new feature, requirement, UI tweak, or design change, call s3d3_submit_op (never bypass pending_ops) before editing code.\n\
2. Read before editing: Call s3d3_tree, s3d3_list_ops, and s3d3_context to align changes with canonical specs, principles, and pending human ideas.\n\
3. Prior-decision guard: When s3d3_submit_op or s3d3_list_ops returns PRIOR_DECISIONS, stop and cite SPEC#Rk (YYYY-MM-DD) if the user seems unaware of the prior rule; proceed smoothly on intentional reversals.\n\
4. Keep bindings & verify: Call s3d3_bind after creating or moving symbols, and call s3d3_verify before finishing.\n\
5. Brownfield catch-up: Use s3d3_coverage and s3d3_bootstrap to reconcile code changes made outside SDD.";

/// Handle one JSON-RPC 2.0 MCP request or notification.
/// Returns `None` for notifications (no `id`).
pub fn handle_jsonrpc(engine: &S3d3Engine, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

    // Notifications have no `id` and expect no response.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap();

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": {}, "prompts": {} },
                "serverInfo": {
                    "name": "s3d3",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "instructions": MCP_SERVER_INSTRUCTIONS
            }
        })),
        "prompts/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "prompts": prompt_definitions()
            }
        })),
        "prompts/get" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let pname = params.get("name").and_then(Value::as_str).unwrap_or("");
            let pargs = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match get_prompt(pname, &pargs) {
                Some(res) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": res
                })),
                None => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32602,
                        "message": format!("unknown prompt: {pname}")
                    }
                })),
            }
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        })),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = call_tool(engine, tool_name, &args);
            match result {
                Ok(text) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": text
                        }],
                        "isError": false
                    }
                })),
                Err(msg) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": msg
                        }],
                        "isError": true
                    }
                })),
            }
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("method not found: {other}")
            }
        })),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "s3d3_tree",
            "description": "CALL BEFORE EDITING to orient on the project's canonical specs, principles, and ADRs (compact 1-line-per-node tree with pending/conflict badges).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_context",
            "description": "CALL BEFORE EDITING a module to load its token-minimal merged spec, active principles, pending ideas, live resolved line bindings, and drift. Default depth=0; supports optional token_budget.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Spec ID (e.g. RES-001)" },
                    "depth": { "type": "integer", "description": "Link/child expansion depth (default 0)" },
                    "include_drift": { "type": "boolean", "description": "Include live param/binding drift (default true)" },
                    "token_budget": { "type": "integer", "description": "Optional approximate token cap (chars/4)" },
                    "verbose": { "type": "boolean", "default": false }
                },
                "required": ["id"]
            }
        },
        {
            "name": "s3d3_impact",
            "description": "Reverse graph traversal from a file path, file::symbol, or spec ID showing impacted specs, downstream dependents, and tests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "File path, file::symbol, or spec ID" },
                    "verbose": { "type": "boolean", "default": false }
                },
                "required": ["target"]
            }
        },
        {
            "name": "s3d3_search",
            "description": "Full-text FTS5 search across canonical specs, requirements, params, and active pending OLTP ops.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "default": 20 },
                    "verbose": { "type": "boolean", "default": false }
                },
                "required": ["query"]
            }
        },
        {
            "name": "s3d3_git_diff",
            "description": "Structural diff of s3d3.db specs/requirements/params/bindings plus changed bound code files between git commits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rev_a": { "type": "string" },
                    "rev_b": { "type": "string" },
                    "verbose": { "type": "boolean", "default": false }
                },
                "required": ["rev_a"]
            }
        },
        {
            "name": "s3d3_submit_op",
            "description": "CALL FIRST whenever the user requests a new feature, UI tweak, requirement, or design change. Appends one op or a batch (ops[]) to the Ideas List (pending_ops) with optional inline compact: true, and returns dated PRIOR_DECISIONS overlap checks. Never bypass pending_ops.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op_type": { "type": "string", "enum": ["new", "update", "delete", "note"] },
                    "target_spec_id": { "type": "string" },
                    "target_req_key": { "type": "string" },
                    "title": { "type": "string", "description": "Optional short title" },
                    "payload": { "type": "object" },
                    "raw_text": { "type": "string" },
                    "author": { "type": "string", "enum": ["human", "agent"], "default": "agent" },
                    "ops": {
                        "type": "array",
                        "description": "Batch of operations to submit in a single round-trip",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op_type": { "type": "string", "enum": ["new", "update", "delete", "note"] },
                                "target_spec_id": { "type": "string" },
                                "target_req_key": { "type": "string" },
                                "title": { "type": "string" },
                                "payload": { "type": "object" },
                                "raw_text": { "type": "string" },
                                "author": { "type": "string", "enum": ["human", "agent"] }
                            },
                            "required": ["op_type"]
                        }
                    },
                    "compact": { "type": "boolean", "default": false, "description": "Immediately compact after submitting" },
                    "force": { "type": "boolean", "default": true, "description": "Bypass quiet-zone when compact=true" }
                }
            }
        },
        {
            "name": "s3d3_list_ops",
            "description": "Inspect pending, conflicting, compacted, or untargeted human ideas dropped in the Ideas List before making changes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["pending", "conflict", "compacted", "rejected"] },
                    "spec_id": { "type": "string" },
                    "untargeted_only": { "type": "boolean", "default": false },
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_bind",
            "description": "CALL AFTER creating or moving code symbols to keep canonical spec pointers synchronized with live AST locations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "spec_id": { "type": "string" },
                    "target_path": { "type": "string" },
                    "target_symbol": { "type": "string", "default": "" },
                    "req_key": { "type": "string", "default": "" },
                    "binding_kind": { "type": "string", "enum": ["implements", "param", "test", "data"], "default": "implements" }
                },
                "required": ["spec_id", "target_path"]
            }
        },
        {
            "name": "s3d3_resolve_op",
            "description": "Resolve a pending or conflicting OLTP operation (reject, retry, or delete).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op_id": { "type": "integer" },
                    "action": { "type": "string", "enum": ["reject", "retry", "delete"] },
                    "note": { "type": "string" }
                },
                "required": ["op_id", "action"]
            }
        },
        {
            "name": "s3d3_verify",
            "description": "CALL BEFORE FINISHING any code or spec change to verify zero broken links, zero param drift, and zero orphan anchors (1-line summary when OK).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "spec_id": { "type": "string" },
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_compact",
            "description": "Run quiet-zone compaction from pending_ops into the canonical Main DB (deterministic by default, optional LLM mode).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "spec_id": { "type": "string" },
                    "force": { "type": "boolean", "default": false },
                    "use_llm": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_coverage",
            "description": "Detect code-ahead-of-spec drift: unspec'd code files, unspec'd communities, and spec-crossing edges.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_graph",
            "description": "Query the cached code dependency graph (communities, god nodes, surprising connections, import cycles) or shortest_path when from+to are supplied.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "Optional source file/symbol for shortest_path" },
                    "to": { "type": "string", "description": "Optional destination file/symbol for shortest_path" },
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_bootstrap",
            "description": "Synthesize INFERRED draft spec proposals and candidate bindings from unspec'd (diff=true) or all code files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "diff": { "type": "boolean", "default": true },
                    "apply": { "type": "boolean", "default": false },
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_idea_graph",
            "description": "Return the Ideas Graph linking permanent human/agent idea nodes to specs, requirements, and other ideas (with optional op_id or spec_id filter).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op_id": { "type": "integer" },
                    "spec_id": { "type": "string" },
                    "verbose": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "s3d3_link_idea",
            "description": "Link an idea op to a spec, requirement, param, or another idea with epistemic confidence; optionally mark as landed_on/compacted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op_id": { "type": "integer" },
                    "dst_kind": { "type": "string", "enum": ["spec", "requirement", "param", "idea"], "default": "spec" },
                    "dst_id": { "type": "string" },
                    "relation": { "type": "string", "enum": ["landed_on", "relates_to", "supersedes", "conflicts_with", "spawned_from"], "default": "relates_to" },
                    "mark_landed": { "type": "boolean", "default": false },
                    "confidence": { "type": "string", "enum": ["EXTRACTED", "INFERRED", "AMBIGUOUS"], "default": "EXTRACTED" },
                    "confidence_score": { "type": "number", "default": 1.0 }
                },
                "required": ["op_id", "dst_id"]
            }
        }
    ])
}

fn prompt_definitions() -> Value {
    json!([
        {
            "name": "sdd-session",
            "description": "Start a spec-driven coding session using s3d3 (inspect tree, pending ideas, and context before editing).",
            "arguments": []
        },
        {
            "name": "sdd-capture-idea",
            "description": "Capture a user request into s3d3 Ideas List, check PRIOR_DECISIONS for conflicts, and promote/land it into specs.",
            "arguments": [
                {
                    "name": "idea",
                    "description": "The user's feature, requirement, or design change",
                    "required": false
                }
            ]
        },
        {
            "name": "sdd-catchup",
            "description": "Run s3d3_coverage and s3d3_bootstrap to reconcile brownfield code changes back into specs.",
            "arguments": []
        }
    ])
}

fn get_prompt(name: &str, args: &Value) -> Option<Value> {
    match name {
        "sdd-session" => Some(json!({
            "description": "Start a spec-driven coding session using s3d3.",
            "messages": [{
                "role": "user",
                "content": {
                    "type": "text",
                    "text": "Call s3d3_tree and s3d3_list_ops(status='pending') to review canonical specs, principles, ADRs, and pending human ideas. Before editing any module, call s3d3_context. Before finishing, update bindings with s3d3_bind and run s3d3_verify."
                }
            }]
        })),
        "sdd-capture-idea" => {
            let idea = args
                .get("idea")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("<describe the user's request>");
            Some(json!({
                "description": "Capture an idea in s3d3 Ideas List and check PRIOR_DECISIONS.",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!("Record this request in s3d3 via s3d3_submit_op (do not bypass pending_ops): {idea}\nCheck any returned PRIOR_DECISIONS (stop and cite SPEC#Rk + YYYY-MM-DD if it appears to be an unaware conflict; otherwise promote/land via compact:true or s3d3_link_idea).")
                    }
                }]
            }))
        }
        "sdd-catchup" => Some(json!({
            "description": "Reconcile brownfield code changes back into s3d3 specs.",
            "messages": [{
                "role": "user",
                "content": {
                    "type": "text",
                    "text": "Call s3d3_coverage to identify unspec'd code files and spec-crossing edges, then call s3d3_bootstrap(diff=true, apply=false) to review INFERRED draft spec proposals before promoting them into canonical specs."
                }
            }]
        })),
        _ => None,
    }
}

fn call_tool(engine: &S3d3Engine, name: &str, args: &Value) -> Result<String, String> {
    let verbose = args.get("verbose").and_then(Value::as_bool).unwrap_or(false);

    match name {
        "s3d3_tree" => {
            let tree = engine.tree().map_err(|e| e.to_string())?;
            if verbose {
                to_json(&tree)
            } else {
                let mut out = format_tree(&tree);
                let p_count = engine.list_specs_by_kind("principle").map(|v| v.len()).unwrap_or(0);
                let a_count = engine.list_specs_by_kind("adr").map(|v| v.len()).unwrap_or(0);
                if p_count > 0 || a_count > 0 {
                    let _ = write!(out, "\ngovernance: {p_count} principle(s), {a_count} ADR(s)");
                }
                Ok(out)
            }
        }
        "s3d3_context" => {
            let id = req_str(args, "id")?;
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(0) as usize;
            let include_drift = args
                .get("include_drift")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let token_budget = args.get("token_budget").and_then(Value::as_u64).map(|b| b as usize);
            let pack = engine
                .context_pack(id, depth, include_drift)
                .map_err(|e| e.to_string())?;
            if verbose {
                to_json(&pack)
            } else {
                let mut text = format_context(id, &pack);
                if let Some(budget) = token_budget {
                    let max_chars = budget.saturating_mul(4);
                    if text.len() > max_chars {
                        let mut end = max_chars;
                        while end > 0 && !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        text.truncate(end);
                        let _ = write!(text, "\n[truncated to token_budget={budget}]");
                    }
                }
                Ok(text)
            }
        }
        "s3d3_impact" => {
            let target = req_str(args, "target")?;
            let report = engine.impact(target).map_err(|e| e.to_string())?;
            if verbose {
                to_json(&report)
            } else {
                Ok(format_impact(&report))
            }
        }
        "s3d3_search" => {
            let query = req_str(args, "query")?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
            let hits = engine.search(query, limit).map_err(|e| e.to_string())?;
            if verbose {
                to_json(&hits)
            } else {
                Ok(format_search(&hits))
            }
        }
        "s3d3_git_diff" => {
            let rev_a = req_str(args, "rev_a")?;
            let rev_b = args.get("rev_b").and_then(Value::as_str);
            let diff = engine.git_diff(rev_a, rev_b).map_err(|e| e.to_string())?;
            if verbose {
                to_json(&diff)
            } else {
                Ok(format_git_diff(&diff))
            }
        }
        "s3d3_submit_op" => {
            let do_compact = args.get("compact").and_then(Value::as_bool).unwrap_or(false);
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(true);
            let items: Vec<Value> = if let Some(arr) = args.get("ops").and_then(Value::as_array) {
                arr.clone()
            } else {
                vec![args.clone()]
            };

            let mut op_ids = Vec::with_capacity(items.len());
            let mut warnings = Vec::new();
            let mut conflicts = Vec::new();
            let mut prior_seen = std::collections::BTreeSet::new();
            let mut priors: Vec<PriorDecision> = Vec::new();

            for item in &items {
                let req = parse_submit_op(item)?;
                let res = engine.submit_op(&req).map_err(|e| e.to_string())?;
                op_ids.push(res.op.op_id);
                for w in res.warnings {
                    warnings.push(format!("op#{}: {w}", res.op.op_id));
                }
                for c in res.conflicts {
                    conflicts.push(format!("op#{}: {c}", res.op.op_id));
                }
                for p in res.prior_decisions {
                    if prior_seen.insert((p.spec_id.clone(), p.req_key.clone(), p.kind.clone())) {
                        priors.push(p);
                    }
                }
            }

            let mut out = format!(
                "queued {} op(s): {}",
                op_ids.len(),
                op_ids
                    .iter()
                    .map(|id| format!("#{id}"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            if do_compact {
                let rep = engine
                    .compact(&CompactOptions {
                        spec_id: None,
                        cooldown_secs: None,
                        force,
                    })
                    .map_err(|e| e.to_string())?;
                let _ = write!(
                    out,
                    " | compact({}): {} ok, {} conflict, {} deferred",
                    rep.mode, rep.ops_compacted, rep.conflicts_found, rep.ops_deferred_notes
                );
                for c in rep.conflict_messages {
                    let _ = write!(out, "\n  CONFLICT: {c}");
                }
            }
            for w in warnings {
                let _ = write!(out, "\n  WARN: {w}");
            }
            for c in conflicts {
                let _ = write!(out, "\n  CONFLICT: {c}");
            }
            if !priors.is_empty() {
                out.push_str("\nPRIOR_DECISIONS (check unaware conflict vs intentional reversal):");
                for p in priors {
                    let target = match p.req_key {
                        Some(ref k) => format!("{}#{k}", p.spec_id),
                        None => p.spec_id.clone(),
                    };
                    let rev = p
                        .rev_id
                        .map(|r| format!(", rev#{r}"))
                        .unwrap_or_default();
                    let kind = match p.kind.as_str() {
                        "principle" => " [PRINCIPLE]",
                        "adr" => " [ADR]",
                        "removed_req" => " [REMOVED]",
                        _ => "",
                    };
                    let _ = write!(
                        out,
                        "\n  - {target}{kind} ({}{rev}, matched: {}): {}",
                        p.decided_date,
                        p.matched_terms.join(","),
                        p.text
                    );
                }
            }
            Ok(out)
        }
        "s3d3_list_ops" => {
            let status = match args.get("status").and_then(Value::as_str) {
                Some(s) if !s.is_empty() => Some(s.parse::<OpStatus>().map_err(|e| format!("{e}"))?),
                _ => None,
            };
            let spec_id = args
                .get("spec_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let untargeted_only = args
                .get("untargeted_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut ops = engine
                .list_ops(status, spec_id)
                .map_err(|e| e.to_string())?;
            if untargeted_only {
                ops.retain(|op| {
                    op.target_spec_id
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                });
            }
            if verbose {
                to_json(&ops)
            } else {
                Ok(format_ops_with_priors(engine, &ops))
            }
        }
        "s3d3_bind" => {
            let spec_id = req_str(args, "spec_id")?;
            let target_path = req_str(args, "target_path")?;
            let target_symbol = args
                .get("target_symbol")
                .and_then(Value::as_str)
                .unwrap_or("");
            let req_key = args.get("req_key").and_then(Value::as_str).unwrap_or("");
            let kind = args
                .get("binding_kind")
                .and_then(Value::as_str)
                .unwrap_or("implements");
            let b = engine
                .bind_code(spec_id, req_key, target_path, target_symbol, kind, "agent")
                .map_err(|e| e.to_string())?;
            let sym = if b.target_symbol.is_empty() {
                String::new()
            } else {
                format!("::{}", b.target_symbol)
            };
            Ok(format!(
                "bound {} -> {}{sym} ({})",
                b.spec_id, b.target_path, b.binding_kind
            ))
        }
        "s3d3_resolve_op" => {
            let op_id = args
                .get("op_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing required integer argument 'op_id'".to_string())?;
            let action = req_str(args, "action")?;
            let note = args.get("note").and_then(Value::as_str);
            let res = engine
                .resolve_op(op_id, action, note)
                .map_err(|e| e.to_string())?;
            match res {
                Some(op) => Ok(format!("op#{} -> {}", op.op_id, op.status)),
                None => Ok(format!("op#{op_id} -> deleted")),
            }
        }
        "s3d3_verify" => {
            let spec_id = args.get("spec_id").and_then(Value::as_str);
            let check = engine.check().map_err(|e| e.to_string())?;
            let drift = engine.drift(spec_id).map_err(|e| e.to_string())?;
            if verbose {
                to_json(&json!({
                    "ok": check.ok && drift.ok,
                    "check": check,
                    "drift": drift,
                }))
            } else {
                Ok(format_verify(&check, &drift))
            }
        }
        "s3d3_compact" => {
            let spec_id = args
                .get("spec_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            let use_llm = args
                .get("use_llm")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let opts = CompactOptions {
                spec_id,
                cooldown_secs: None,
                force,
            };
            let rep = if use_llm {
                engine.compact_llm(&opts)
            } else {
                engine.compact(&opts)
            }
            .map_err(|e| e.to_string())?;
            let mut out = format!(
                "compact run#{} ({}): {} ok, {} conflict, {} deferred, {} skipped",
                rep.run_id,
                rep.mode,
                rep.ops_compacted,
                rep.conflicts_found,
                rep.ops_deferred_notes,
                rep.skipped_specs.len()
            );
            if !rep.compacted_specs.is_empty() {
                let _ = write!(out, " [{}]", rep.compacted_specs.join(", "));
            }
            for c in rep.conflict_messages {
                let _ = write!(out, "\n  CONFLICT: {c}");
            }
            Ok(out)
        }
        "s3d3_coverage" => {
            let rep = engine.coverage().map_err(|e| e.to_string())?;
            if verbose {
                to_json(&rep)
            } else {
                let mut out = format!(
                    "coverage: {}/{} code files bound ({:.1}%), {} unspec'd, {} spec-crossing edge(s)",
                    rep.bound_files,
                    rep.total_code_files,
                    rep.file_coverage_pct,
                    rep.unspecd_file_count,
                    rep.spec_crossing_edges.len()
                );
                for u in rep.unspecd_files.iter().take(15) {
                    let coupled = if u.coupled_specs.is_empty() {
                        String::new()
                    } else {
                        format!(" [coupled: {}]", u.coupled_specs.join(","))
                    };
                    let _ = write!(out, "\n  UNSPEC'D {}{coupled}", u.file_path);
                }
                Ok(out)
            }
        }
        "s3d3_graph" => {
            let from = args.get("from").and_then(Value::as_str).filter(|s| !s.is_empty());
            let to = args.get("to").and_then(Value::as_str).filter(|s| !s.is_empty());
            if let (Some(f), Some(t)) = (from, to) {
                let p = engine.shortest_path(f, t).map_err(|e| e.to_string())?;
                if verbose {
                    to_json(&p)
                } else if !p.found {
                    Ok(format!("no path: {} -> {}", p.from, p.to))
                } else {
                    let dir = if p.directed { "directed" } else { "undirected" };
                    let mut out = format!("path ({dir}, {} hop(s)): {}", p.hops.len(), p.from);
                    for h in &p.hops {
                        let _ = write!(out, " --[{}]--> {}", h.relation, h.dst_file);
                    }
                    Ok(out)
                }
            } else {
                let g = engine.graph().map_err(|e| e.to_string())?;
                if verbose {
                    to_json(&g)
                } else {
                    let mut out = format!(
                        "graph: {} files, {} resolved edges, {} communities, {} god nodes, {} surprising, {} import cycles",
                        g.total_files,
                        g.total_resolved_edges,
                        g.communities.len(),
                        g.god_nodes.len(),
                        g.surprising_connections.len(),
                        g.import_cycles.len()
                    );
                    for gn in g.god_nodes.iter().take(5) {
                        let _ = write!(
                            out,
                            "\n  GOD {} (in={} out={} bet={:.3} score={:.3})",
                            gn.file_path, gn.in_degree, gn.out_degree, gn.betweenness, gn.score
                        );
                    }
                    Ok(out)
                }
            }
        }
        "s3d3_bootstrap" => {
            let diff = args.get("diff").and_then(Value::as_bool).unwrap_or(true);
            let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
            let rep = engine.bootstrap(diff, apply).map_err(|e| e.to_string())?;
            if verbose {
                to_json(&rep)
            } else {
                let mut out = format!(
                    "bootstrap (diff={diff}, apply={apply}): {} proposal(s), {} queued",
                    rep.proposals.len(),
                    rep.queued_op_ids.len()
                );
                for p in rep.proposals.iter().take(15) {
                    let _ = write!(
                        out,
                        "\n  {} [{} {:.2}] {} ({} files)",
                        p.proposed_spec_id,
                        p.confidence,
                        p.confidence_score,
                        p.title,
                        p.files.len()
                    );
                }
                Ok(out)
            }
        }
        "s3d3_idea_graph" => {
            let op_id = args.get("op_id").and_then(Value::as_i64);
            let spec_id = args.get("spec_id").and_then(Value::as_str).filter(|s| !s.is_empty());
            if let Some(sid) = spec_id {
                let edges = engine.ideas_for_spec(sid).map_err(|e| e.to_string())?;
                if verbose {
                    to_json(&edges)
                } else if edges.is_empty() {
                    Ok(format!("(no ideas linked to {sid})"))
                } else {
                    Ok(edges
                        .iter()
                        .map(|e| {
                            format!(
                                "op#{} --[{}|{}]--> {} ({})",
                                e.src_op_id, e.relation, e.confidence, e.dst_id, e.dst_kind
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            } else {
                let g = engine.idea_graph().map_err(|e| e.to_string())?;
                if verbose {
                    to_json(&g)
                } else {
                    let nodes: Vec<_> = g
                        .nodes
                        .iter()
                        .filter(|n| op_id.map(|id| n.op_id == id).unwrap_or(true))
                        .collect();
                    let mut out = format!(
                        "idea_graph: {} node(s), {} edge(s), {} spec(s) traced",
                        nodes.len(),
                        g.edges.len(),
                        g.spec_to_ideas.len()
                    );
                    for n in nodes.iter().take(20) {
                        let landed = if n.landed_specs.is_empty() {
                            String::new()
                        } else {
                            format!(" landed=[{}]", n.landed_specs.join(","))
                        };
                        let rel = if n.related_specs.is_empty() {
                            String::new()
                        } else {
                            format!(" rel=[{}]", n.related_specs.join(","))
                        };
                        let _ = write!(
                            out,
                            "\n  op#{} [{}|{}]{landed}{rel}",
                            n.op_id, n.status, n.confidence
                        );
                    }
                    Ok(out)
                }
            }
        }
        "s3d3_link_idea" => {
            let op_id = args
                .get("op_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing required integer argument 'op_id'".to_string())?;
            let dst_kind = args
                .get("dst_kind")
                .and_then(Value::as_str)
                .unwrap_or("spec");
            let dst_id = req_str(args, "dst_id")?;
            let relation = args
                .get("relation")
                .and_then(Value::as_str)
                .unwrap_or("relates_to");
            let mark_landed = args
                .get("mark_landed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let confidence = args
                .get("confidence")
                .and_then(Value::as_str)
                .unwrap_or("EXTRACTED");
            let score = args
                .get("confidence_score")
                .and_then(Value::as_f64)
                .unwrap_or(if confidence == "INFERRED" { 0.85 } else { 1.0 });
            if mark_landed && dst_kind == "spec" {
                let ids: Vec<String> = dst_id
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let edges = engine
                    .land_idea(op_id, &ids, confidence, score)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "landed op#{op_id} -> {} ({}, {} edge(s))",
                    ids.join(", "),
                    confidence,
                    edges.len()
                ))
            } else {
                let edge = engine
                    .link_idea(op_id, dst_kind, dst_id, relation, confidence, score)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "linked op#{} --[{}|{}]--> {} ({})",
                    edge.src_op_id, edge.relation, edge.confidence, edge.dst_id, edge.dst_kind
                ))
            }
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

fn parse_submit_op(args: &Value) -> Result<SubmitOpRequest, String> {
    let op_type: OpType = req_str(args, "op_type")?.parse().map_err(|e| format!("{e}"))?;
    let target_spec_id = args
        .get("target_spec_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let target_req_key = args
        .get("target_req_key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let payload_json = match args.get("payload") {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "{}".to_string(),
    };
    let raw_text = args
        .get("raw_text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let author: Author = args
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("agent")
        .parse()
        .map_err(|e| format!("{e}"))?;
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    Ok(SubmitOpRequest {
        op_type,
        target_spec_id,
        target_req_key,
        title,
        payload_json,
        raw_text,
        author,
    })
}

fn to_json<T: serde::Serialize>(val: &T) -> Result<String, String> {
    serde_json::to_string(val).map_err(|e| e.to_string())
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

// --- Compact token-minimal formatters ---

fn format_tree(nodes: &[TreeNode]) -> String {
    if nodes.is_empty() {
        return "(no specs)".to_string();
    }
    let mut out = String::new();
    fn walk(nodes: &[TreeNode], depth: usize, out: &mut String) {
        for n in nodes {
            for _ in 0..depth {
                out.push_str("  ");
            }
            let kind_prefix = if n.spec_kind != "spec" {
                format!("{}|", n.spec_kind)
            } else {
                String::new()
            };
            let _ = write!(out, "- {} [{kind_prefix}{}] {}", n.id, n.status, n.title);
            if n.pending_op_count > 0 || n.conflict_count > 0 {
                let _ = write!(
                    out,
                    " ({}p{}!)",
                    n.pending_op_count,
                    if n.conflict_count > 0 {
                        format!(",{}", n.conflict_count)
                    } else {
                        String::new()
                    }
                );
            }
            out.push('\n');
            walk(&n.children, depth + 1, out);
        }
    }
    walk(nodes, 0, &mut out);
    out.trim_end().to_string()
}

fn format_context(spec_id: &str, pack: &ContextPack) -> String {
    let mut out = String::new();
    format_view(spec_id, &pack.primary, pack.drift.as_ref(), &mut out);
    if !pack.principles.is_empty() {
        out.push_str("\nprinciples:\n");
        for p in &pack.principles {
            let rule = if p.summary.is_empty() {
                &p.title
            } else {
                &p.summary
            };
            let _ = writeln!(out, "  - {}: {rule}", p.id);
        }
    }
    if !pack.related.is_empty() {
        out.push_str("\nrelated:\n");
        for rel in &pack.related {
            if let Some(ref s) = rel.spec {
                let _ = writeln!(out, "  - {} [{}] {}: {}", s.id, s.status, s.title, s.summary);
                for (k, r) in &rel.requirements {
                    let _ = writeln!(out, "      {k} [{}]: {}", r.kind, r.text);
                }
            }
        }
    }
    out.trim_end().to_string()
}

fn format_view(
    spec_id: &str,
    v: &MergedSpecView,
    drift: Option<&DriftReport>,
    out: &mut String,
) {
    match v.spec {
        Some(ref s) => {
            let parent = s
                .parent_id
                .as_deref()
                .map(|p| format!(" (parent: {p})"))
                .unwrap_or_default();
            let _ = writeln!(out, "{} [{}] {}{parent}", s.id, s.status, s.title);
            if !s.summary.is_empty() {
                let _ = writeln!(out, "summary: {}", s.summary);
            }
            if !s.body.is_empty() {
                let _ = writeln!(out, "body:\n{}", s.body);
            }
        }
        None => {
            let _ = writeln!(out, "{spec_id} [pending]");
        }
    }
    if !v.children.is_empty() {
        let _ = writeln!(out, "children: {}", v.children.join(", "));
    }
    if !v.requirements.is_empty() {
        out.push_str("reqs:\n");
        for (k, r) in &v.requirements {
            let _ = writeln!(out, "  {k} [{}]: {}", r.kind, r.text);
        }
    }
    if !v.params.is_empty() {
        out.push_str("params:\n");
        for (k, p) in &v.params {
            let status_note = drift
                .and_then(|d| d.param_checks.iter().find(|pc| pc.param_name == *k))
                .map(|pc| {
                    let line = pc
                        .actual_line
                        .map(|l| format!(":L{l}"))
                        .unwrap_or_default();
                    let actual = match pc.status {
                        ParamDriftStatus::Matched => format!("matched{line}"),
                        ParamDriftStatus::Mismatch => format!(
                            "MISMATCH actual={} expected={}{line}",
                            pc.actual_value.as_deref().unwrap_or("?"),
                            pc.expected_value
                        ),
                        other => format!("{other:?}{line}"),
                    };
                    format!(" [{actual}]")
                })
                .unwrap_or_default();
            let bind = p
                .bind_target
                .as_deref()
                .map(|b| format!(" -> {b}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  {k}={} ({}){bind}{status_note}",
                p.expected_value, p.value_type
            );
        }
    }
    if !v.code_bindings.is_empty() {
        out.push_str("bindings:\n");
        for b in &v.code_bindings {
            let sym = if b.target_symbol.is_empty() {
                String::new()
            } else {
                format!("::{}", b.target_symbol)
            };
            let live = v
                .resolved_bindings
                .iter()
                .find(|rb| {
                    rb.target_path == b.target_path
                        && (rb.target_symbol == b.target_symbol
                            || rb.target_symbol == b.target_symbol.replace("::", "."))
                })
                .map(|rb| format!(" [L{}-L{}]", rb.line_start, rb.line_end))
                .unwrap_or_default();
            let req = if b.req_key.is_empty() {
                String::new()
            } else {
                format!("#{}", b.req_key)
            };
            let _ = writeln!(
                out,
                "  ({}){req} {}{sym}{live}",
                b.binding_kind, b.target_path
            );
        }
    }
    if !v.code_anchors.is_empty() {
        out.push_str("anchors:\n");
        for a in &v.code_anchors {
            let sym = a
                .attached_symbol
                .as_deref()
                .map(|s| format!(" -> {s}"))
                .unwrap_or_default();
            let _ = writeln!(out, "  {}:{}{sym}", a.file_path, a.line_start);
        }
    }
    if !v.outgoing_links.is_empty() {
        let links: Vec<String> = v
            .outgoing_links
            .iter()
            .map(|l| match l.dst_req_key {
                Some(ref k) => format!("[[{}#{k}]]", l.dst_spec_id),
                None => format!("[[{}]]", l.dst_spec_id),
            })
            .collect();
        let _ = writeln!(out, "links: {}", links.join(" "));
    }
    if !v.pending_ops.is_empty() {
        out.push_str("pending_ops:\n");
        for op in &v.pending_ops {
            let content = if op.raw_text.trim().is_empty() {
                &op.payload_json
            } else {
                op.raw_text.trim()
            };
            let _ = writeln!(
                out,
                "  op#{} [{}|{}] {content}",
                op.op_id, op.status, op.op_type
            );
        }
    }
    if !v.conflicts.is_empty() {
        out.push_str("conflicts:\n");
        for c in &v.conflicts {
            let _ = writeln!(out, "  ! {c}");
        }
    }
}

fn format_verify(check: &crate::model::CheckReport, drift: &DriftReport) -> String {
    let ok = check.ok && drift.ok;
    let params_matched = drift
        .param_checks
        .iter()
        .filter(|p| p.status == ParamDriftStatus::Matched)
        .count();
    if ok {
        return format!(
            "OK | errors={} warnings={} params_matched={} bindings_resolved={}",
            check.error_count,
            check.warning_count,
            params_matched,
            drift.resolved_bindings.len()
        );
    }

    let mut out = format!(
        "FAIL | errors={} warnings={} broken_bindings={} orphan_anchors={}",
        check.error_count,
        check.warning_count,
        drift.broken_bindings.len(),
        drift.orphan_anchors.len()
    );
    for d in &check.diagnostics {
        let _ = write!(out, "\n  [{:?}] {} ({}): {}", d.severity, d.code, d.entity, d.message);
    }
    for b in &drift.broken_bindings {
        let _ = write!(
            out,
            "\n  [BIND] {} -> {}::{}: {}",
            b.spec_id, b.target_path, b.target_symbol, b.reason
        );
    }
    for a in &drift.orphan_anchors {
        let _ = write!(out, "\n  [ANCHOR] {}:{} {}", a.file_path, a.line_start, a.reason);
    }
    out
}

fn format_ops_with_priors(engine: &S3d3Engine, ops: &[PendingOp]) -> String {
    if ops.is_empty() {
        return "(no ops)".to_string();
    }
    let mut out = String::new();
    for op in ops {
        let target = match (op.target_spec_id.as_deref(), op.target_req_key.as_deref()) {
            (Some(s), Some(k)) => format!("{s}#{k}"),
            (Some(s), None) => s.to_string(),
            _ => "untargeted".to_string(),
        };
        let content = if op.raw_text.trim().is_empty() {
            op.payload_json.as_str()
        } else {
            op.raw_text.trim()
        };
        let conflict = op
            .conflict_reason
            .as_deref()
            .map(|r| format!(" [CONFLICT: {r}]"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "op#{} [{}|{}|{}] {target}: {content}{conflict}",
            op.op_id, op.status, op.op_type, op.author
        );
        if matches!(op.status, OpStatus::Pending | OpStatus::Conflict) {
            if let Ok(priors) = engine.find_prior_decisions(content, 2) {
                for p in priors {
                    let pt = match p.req_key {
                        Some(ref k) => format!("{}#{k}", p.spec_id),
                        None => p.spec_id.clone(),
                    };
                    let rev = p
                        .rev_id
                        .map(|r| format!(", rev#{r}"))
                        .unwrap_or_default();
                    let kind = match p.kind.as_str() {
                        "principle" => " [PRINCIPLE]",
                        "adr" => " [ADR]",
                        "removed_req" => " [REMOVED]",
                        _ => "",
                    };
                    let _ = writeln!(
                        out,
                        "  -> PRIOR_DECISION {pt}{kind} ({}{rev}): {}",
                        p.decided_date, p.text
                    );
                }
            }
        }
    }
    out.trim_end().to_string()
}

fn format_impact(rep: &ImpactReport) -> String {
    let mut out = format!("{} ({})", rep.target, rep.target_kind);
    if !rep.direct_specs.is_empty() {
        let _ = write!(out, "\ndirect: {}", rep.direct_specs.join(", "));
    }
    if !rep.direct_requirements.is_empty() {
        let _ = write!(out, "\nreqs: {}", rep.direct_requirements.join(", "));
    }
    if !rep.downstream_specs.is_empty() {
        let _ = write!(out, "\ndownstream: {}", rep.downstream_specs.join(", "));
    }
    if !rep.bound_files.is_empty() {
        let _ = write!(out, "\nfiles: {}", rep.bound_files.join(", "));
    }
    if !rep.bound_tests.is_empty() {
        let _ = write!(out, "\ntests: {}", rep.bound_tests.join(", "));
    }
    out
}

fn format_search(hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return "(no matches)".to_string();
    }
    hits.iter()
        .map(|h| format!("[{}] {} — {} :: {}", h.entity_kind, h.entity_id, h.title, h.snippet))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_git_diff(diff: &GitDiffReport) -> String {
    if diff.spec_diffs.is_empty() {
        return format!("{} -> {}: (no spec diffs)", diff.rev_a, diff.rev_b);
    }
    let mut out = format!("{} -> {}", diff.rev_a, diff.rev_b);
    for sd in &diff.spec_diffs {
        let _ = write!(out, "\n[{}] {}", sd.change_kind, sd.spec_id);
        for f in &sd.field_diffs {
            let _ = write!(out, "\n  field {}: {} -> {}", f.field, f.before, f.after);
        }
        for r in &sd.requirement_diffs {
            let _ = write!(out, "\n  req {}: {} -> {}", r.field, r.before, r.after);
        }
        for p in &sd.param_diffs {
            let _ = write!(out, "\n  param {}: {} -> {}", p.field, p.before, p.after);
        }
        if !sd.changed_bound_files.is_empty() {
            let _ = write!(out, "\n  bound_files: {}", sd.changed_bound_files.join(", "));
        }
    }
    out
}
