use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use s3d3_core::mcp::handle_jsonrpc;
use s3d3_core::model::{Author, CompactOptions, OpStatus, OpType, SubmitOpRequest};
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::watch::{spawn_watch_thread, WatchOptions};

const WEBUI_HTML: &str = include_str!("webui/index.html");

/// Start the embedded HTTP API + Streamable HTTP `/mcp` + WebUI server on a background thread.
pub fn start_server(
    root: PathBuf,
    bind_addr: &str,
    watch_opts: Option<WatchOptions>,
) -> anyhow::Result<(SocketAddr, Arc<AtomicBool>, JoinHandle<()>)> {
    let server = Server::http(bind_addr)
        .map_err(|e| anyhow::anyhow!("failed to bind {bind_addr}: {e}"))?;
    let addr = server
        .server_addr()
        .to_ip()
        .ok_or_else(|| anyhow::anyhow!("server did not bind to an IP socket"))?;
    let stop = Arc::new(AtomicBool::new(false));

    let watch_handle = watch_opts.map(|wo| spawn_watch_thread(root.clone(), wo, stop.clone()));

    let stop_srv = stop.clone();
    let handle = thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match server.recv_timeout(Duration::from_millis(150)) {
                Ok(Some(req)) => {
                    handle_http_request(&root, req);
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("[s3d3 serve] accept error: {e}");
                    break;
                }
            }
        }
        if let Some(wh) = watch_handle {
            let _ = wh.join();
        }
    });

    Ok((addr, stop, handle))
}

/// Run the HTTP + WebUI server in the foreground until interrupted.
pub fn run_serve(
    root: PathBuf,
    bind_addr: &str,
    watch_opts: Option<WatchOptions>,
) -> anyhow::Result<()> {
    let (addr, _stop, handle) = start_server(root.clone(), bind_addr, watch_opts)?;
    eprintln!("sssddd server listening on http://{addr}");
    eprintln!("  WebUI: http://{addr}/");
    eprintln!("  MCP:   http://{addr}/mcp (Streamable HTTP JSON-RPC 2.0)");
    eprintln!("  Root:  {}", root.display());
    let _ = handle.join();
    Ok(())
}

fn is_loopback_host(raw_host: &str) -> bool {
    let h = raw_host.trim().to_ascii_lowercase();
    let host_only = if h.starts_with('[') {
        h.split(']').next().map(|s| format!("{s}]")).unwrap_or(h)
    } else {
        h.split(':').next().unwrap_or(&h).to_string()
    };
    matches!(host_only.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

fn allowed_loopback_origin(req: &Request) -> (bool, Option<String>) {
    for h in req.headers() {
        let name = h.field.as_str().as_str();
        let val = h.value.as_str().trim();
        if name.eq_ignore_ascii_case("host") && !is_loopback_host(val) {
            return (false, None);
        }
    }
    for h in req.headers() {
        let name = h.field.as_str().as_str();
        let val = h.value.as_str().trim();
        if name.eq_ignore_ascii_case("origin") {
            let low = val.to_ascii_lowercase();
            let stripped = low
                .strip_prefix("http://")
                .or_else(|| low.strip_prefix("https://"));
            match stripped {
                Some(rest) => {
                    let host_part = rest.split('/').next().unwrap_or(rest);
                    if is_loopback_host(host_part) {
                        return (true, Some(val.to_string()));
                    }
                    return (false, None);
                }
                None => return (false, None),
            }
        }
    }
    (true, None)
}

fn extract_repo_header(req: &Request) -> Option<String> {
    for h in req.headers() {
        if h.field.as_str().as_str().eq_ignore_ascii_case("x-s3d3-repo") {
            let v = h.value.as_str().trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn handle_http_request(default_root: &Path, mut req: Request) {
    let (allowed, echo_origin) = allowed_loopback_origin(&req);
    if !allowed {
        let resp = Response::from_data(br#"{"error":"forbidden: non-loopback Host or Origin"}"#.to_vec())
            .with_status_code(StatusCode(403))
            .with_header(header("Content-Type", "application/json; charset=utf-8"));
        let _ = req.respond(resp);
        return;
    }

    let method = req.method().clone();
    let raw_url = req.url().to_string();
    let (path, query_str) = match raw_url.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_url.as_str(), ""),
    };
    let query = parse_query(query_str);
    let repo_override = query
        .get("repo")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| extract_repo_header(&req));
    let active_root = repo_override
        .map(PathBuf::from)
        .unwrap_or_else(|| default_root.to_path_buf());

    // CORS preflight for local tools
    if method == Method::Options {
        let mut resp = Response::from_data(Vec::new())
            .with_status_code(StatusCode(204))
            .with_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"))
            .with_header(header("Access-Control-Allow-Headers", "Content-Type, X-S3d3-Repo"));
        if let Some(ref orig) = echo_origin {
            resp = resp.with_header(header("Access-Control-Allow-Origin", orig));
        }
        let _ = req.respond(resp);
        return;
    }

    if method == Method::Get && (path == "/" || path == "/index.html") {
        let resp = Response::from_data(WEBUI_HTML.as_bytes().to_vec())
            .with_status_code(StatusCode(200))
            .with_header(header("Content-Type", "text/html; charset=utf-8"));
        let _ = req.respond(resp);
        return;
    }

    // Streaming binary image upload (enforces configured max_image_size_mb + 1 byte cap)
    if method == Method::Post && path == "/api/attachments" {
        let mime = req
            .headers()
            .iter()
            .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_else(|| "image/png".to_string());
        let filename = query
            .get("filename")
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("pasted.png")
            .to_string();
        let engine = match S3d3Engine::open(&active_root) {
            Ok(e) => e,
            Err(err) => {
                let data = serde_json::to_vec(&json!({ "error": err.to_string() })).unwrap_or_default();
                let _ = req.respond(
                    Response::from_data(data)
                        .with_status_code(StatusCode(500))
                        .with_header(header("Content-Type", "application/json; charset=utf-8")),
                );
                return;
            }
        };
        let max_bytes = engine.config.attachments.max_image_bytes();
        let mut buf = Vec::new();
        {
            use std::io::Read as _;
            let _ = req
                .as_reader()
                .take((max_bytes + 1) as u64)
                .read_to_end(&mut buf);
        }
        let (code, payload) = if buf.len() > max_bytes {
            (
                413,
                json!({
                    "error": format!(
                        "image exceeds configured limit of {} MB",
                        engine.config.attachments.max_image_size_mb
                    )
                }),
            )
        } else {
            to_resp(engine.store_attachment(&filename, &mime, &buf))
        };
        let data = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
        let mut resp = Response::from_data(data)
            .with_status_code(StatusCode(code))
            .with_header(header("Content-Type", "application/json; charset=utf-8"));
        if let Some(ref orig) = echo_origin {
            resp = resp.with_header(header("Access-Control-Allow-Origin", orig));
        }
        let _ = req.respond(resp);
        return;
    }

    // Raw binary image serve
    if method == Method::Get {
        if let Some(att_id) = path.strip_prefix("/api/attachments/") {
            let clean_id = percent_decode(att_id);
            let engine = match S3d3Engine::open(&active_root) {
                Ok(e) => e,
                Err(_) => {
                    let _ = req.respond(
                        Response::from_data(b"{}".to_vec()).with_status_code(StatusCode(404)),
                    );
                    return;
                }
            };
            match engine.get_attachment(&clean_id) {
                Ok(Some(att)) => {
                    let resp = Response::from_data(att.data)
                        .with_status_code(StatusCode(200))
                        .with_header(header("Content-Type", &att.meta.mime_type))
                        .with_header(header("X-Content-Type-Options", "nosniff"))
                        .with_header(header("Cache-Control", "public, max-age=31536000, immutable"));
                    let _ = req.respond(resp);
                }
                _ => {
                    let _ = req.respond(
                        Response::from_data(br#"{"error":"attachment not found"}"#.to_vec())
                            .with_status_code(StatusCode(404))
                            .with_header(header("Content-Type", "application/json; charset=utf-8")),
                    );
                }
            }
            return;
        }
    }

    let body_bytes = if method == Method::Post {
        let mut buf = Vec::new();
        let _ = req.as_reader().read_to_end(&mut buf);
        buf
    } else {
        Vec::new()
    };

    let (status, payload) = route(&active_root, &method, path, &query, &body_bytes);
    let data = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::from_data(data)
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type", "application/json; charset=utf-8"));
    if let Some(ref orig) = echo_origin {
        resp = resp.with_header(header("Access-Control-Allow-Origin", orig));
    }
    let _ = req.respond(resp);
}

fn route(
    root: &Path,
    method: &Method,
    path: &str,
    query: &BTreeMap<String, String>,
    body: &[u8],
) -> (u16, Value) {
    if *method == Method::Get && path == "/api/health" {
        return (
            200,
            json!({
                "ok": true,
                "root": root.display().to_string(),
                "active_root": root.display().to_string(),
                "initialized": root.join("s3d3.toml").is_file(),
                "version": env!("CARGO_PKG_VERSION"),
            }),
        );
    }

    // Multi-repo workspace registry & cross-platform folder browser endpoints
    if *method == Method::Get && path == "/api/workspaces" {
        let reg = crate::workspaces::load_registry();
        let list: Vec<Value> = reg
            .workspaces
            .into_iter()
            .map(|w| {
                let p = Path::new(&w.path);
                json!({
                    "path": w.path,
                    "name": w.name,
                    "last_opened_at": w.last_opened_at,
                    "exists": p.is_dir(),
                    "initialized": p.join("s3d3.toml").is_file(),
                })
            })
            .collect();
        return (
            200,
            json!({
                "active_repo": root.display().to_string(),
                "active_initialized": root.join("s3d3.toml").is_file(),
                "workspaces": list,
            }),
        );
    }
    if *method == Method::Post && path == "/api/workspaces/open" {
        let v: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => return (400, json!({ "error": e.to_string() })),
        };
        let target = v.get("path").and_then(Value::as_str).unwrap_or("").trim();
        let p = Path::new(target);
        if target.is_empty() || !p.is_dir() {
            return (400, json!({ "error": format!("directory not found: {target}") }));
        }
        let canon = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let _ = crate::workspaces::register_workspace(&canon);
        return (
            200,
            json!({
                "path": canon.display().to_string(),
                "initialized": canon.join("s3d3.toml").is_file(),
            }),
        );
    }
    if *method == Method::Post && path == "/api/workspaces/init" {
        let v: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => return (400, json!({ "error": e.to_string() })),
        };
        let target = v.get("path").and_then(Value::as_str).unwrap_or("").trim();
        let git_driver = v.get("git_driver").and_then(Value::as_bool).unwrap_or(false);
        let p = Path::new(target);
        if target.is_empty() || !p.is_dir() {
            return (400, json!({ "error": format!("directory not found: {target}") }));
        }
        return match S3d3Engine::init(p, git_driver) {
            Ok(engine) => {
                let _ = crate::workspaces::register_workspace(&engine.root);
                (
                    200,
                    json!({
                        "path": engine.root.display().to_string(),
                        "initialized": true,
                    }),
                )
            }
            Err(err) => (500, json!({ "error": err.to_string() })),
        };
    }
    if *method == Method::Get && path == "/api/fs/list" {
        let dir = query.get("dir").map(String::as_str);
        return match crate::workspaces::list_dir_entries(dir) {
            Ok(listing) => (200, serde_json::to_value(listing).unwrap_or_else(|_| json!({}))),
            Err(err) => (400, json!({ "error": err.to_string() })),
        };
    }

    let engine = match S3d3Engine::open(root) {
        Ok(e) => e,
        Err(err) => {
            let uninit = !root.join("s3d3.toml").is_file();
            return (
                if uninit { 404 } else { 500 },
                json!({
                    "error": err.to_string(),
                    "uninitialized": uninit,
                    "root": root.display().to_string(),
                }),
            );
        }
    };

    // Streamable HTTP MCP endpoint
    if *method == Method::Post && path == "/mcp" {
        let req_json: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => {
                return (
                    400,
                    json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": format!("parse error: {e}") }
                    }),
                )
            }
        };
        return match handle_jsonrpc(&engine, &req_json) {
            Some(resp) => (200, resp),
            None => (204, json!({})),
        };
    }

    // Read file endpoint with strict path-traversal protection
    if *method == Method::Get && path == "/api/file" {
        let rel = match query.get("path") {
            Some(p) if !p.trim().is_empty() => p.trim(),
            _ => return (400, json!({ "error": "missing query param 'path'" })),
        };
        let focus_line: usize = query
            .get("line")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let canon_root = match root.canonicalize() {
            Ok(r) => r,
            Err(e) => return (500, json!({ "error": e.to_string() })),
        };
        let candidate = root.join(rel);
        let canon_file = match candidate.canonicalize() {
            Ok(f) => f,
            Err(_) => return (404, json!({ "error": format!("file not found: {rel}") })),
        };
        if !canon_file.starts_with(&canon_root) {
            return (403, json!({ "error": "path traversal denied" }));
        }
        let text = match fs::read_to_string(&canon_file) {
            Ok(t) => t,
            Err(e) => return (500, json!({ "error": e.to_string() })),
        };
        let lines: Vec<Value> = text
            .lines()
            .enumerate()
            .map(|(i, l)| json!({ "line": i + 1, "text": l }))
            .collect();
        return (
            200,
            json!({
                "path": rel,
                "focus_line": focus_line,
                "total_lines": lines.len(),
                "lines": lines,
            }),
        );
    }

    match (method, path) {
        (Method::Get, "/api/tree") => to_resp(engine.tree()),
        (Method::Get, "/api/governance") => {
            let principles = match engine.list_specs_by_kind("principle") {
                Ok(v) => v,
                Err(e) => return (500, json!({ "error": e.to_string() })),
            };
            let adrs = match engine.list_specs_by_kind("adr") {
                Ok(v) => v,
                Err(e) => return (500, json!({ "error": e.to_string() })),
            };
            let enrich = |items: Vec<s3d3_core::model::Spec>| -> Vec<Value> {
                items
                    .into_iter()
                    .map(|s| {
                        let decided_date = s3d3_core::overlap::format_epoch_date(s.updated_at);
                        json!({
                            "spec": s,
                            "decided_date": decided_date,
                        })
                    })
                    .collect()
            };
            (
                200,
                json!({
                    "principles": enrich(principles),
                    "adrs": enrich(adrs),
                }),
            )
        }
        (Method::Get, "/api/check") => to_resp(engine.check()),
        (Method::Get, "/api/settings") => (
            200,
            json!({
                "max_image_size_mb": engine.config.attachments.max_image_size_mb,
            }),
        ),
        (Method::Post, "/api/settings") => {
            let v: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return (400, json!({ "error": e.to_string() })),
            };
            let mut eng = engine;
            if let Some(mb) = v.get("max_image_size_mb").and_then(Value::as_u64) {
                if let Err(e) = eng.update_max_image_size_mb(mb) {
                    return (400, json!({ "error": e.to_string() }));
                }
            }
            (
                200,
                json!({
                    "max_image_size_mb": eng.config.attachments.max_image_size_mb,
                }),
            )
        }
        (Method::Get, "/api/ops/attachments") => to_resp(engine.list_all_op_attachments()),
        (Method::Get, "/api/llm/config") => to_resp(engine.get_llm_config()),
        (Method::Post, "/api/llm/config") => {
            let input: s3d3_core::llm::UpdateLlmConfigInput = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return (400, json!({ "error": e.to_string() })),
            };
            to_resp(engine.update_llm_config(&input))
        }
        (Method::Get, "/api/graph") => to_resp(engine.graph()),
        (Method::Get, "/api/coverage") => to_resp(engine.coverage()),
        (Method::Post, "/api/bootstrap") => {
            let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
            let diff = v.get("diff").and_then(Value::as_bool).unwrap_or(true);
            let apply = v.get("apply").and_then(Value::as_bool).unwrap_or(false);
            to_resp(engine.bootstrap(diff, apply))
        }
        (Method::Get, "/api/drift") => {
            let spec = query.get("spec").map(String::as_str).filter(|s| !s.is_empty());
            to_resp(engine.drift(spec))
        }
        (Method::Get, "/api/impact") => match query.get("target") {
            Some(t) if !t.is_empty() => to_resp(engine.impact(t)),
            _ => (400, json!({ "error": "missing 'target'" })),
        },
        (Method::Get, "/api/search") => {
            let q = query.get("q").map(String::as_str).unwrap_or("");
            let limit: usize = query
                .get("limit")
                .and_then(|s| s.parse().ok())
                .unwrap_or(20);
            to_resp(engine.search(q, limit))
        }
        (Method::Get, "/api/overlaps") => {
            let q = query.get("q").map(String::as_str).unwrap_or("");
            let limit: usize = query
                .get("limit")
                .and_then(|s| s.parse().ok())
                .unwrap_or(5);
            to_resp(engine.find_prior_decisions(q, limit))
        }
        (Method::Get, "/api/ideas/graph") => to_resp(engine.idea_graph()),
        (Method::Get, "/api/ops") => {
            let status = match query.get("status").filter(|s| !s.is_empty()) {
                Some(s) => match s.parse::<OpStatus>() {
                    Ok(st) => Some(st),
                    Err(e) => return (400, json!({ "error": e.to_string() })),
                },
                None => None,
            };
            let spec = query.get("spec").map(String::as_str).filter(|s| !s.is_empty());
            to_resp(engine.list_ops(status, spec))
        }
        (Method::Get, "/api/git/log") => {
            let limit: usize = query
                .get("limit")
                .and_then(|s| s.parse().ok())
                .unwrap_or(30);
            to_resp(engine.git_log(limit))
        }
        (Method::Get, "/api/git/diff") => {
            let rev_a = match query.get("a").filter(|s| !s.is_empty()) {
                Some(a) => a.as_str(),
                None => return (400, json!({ "error": "missing query param 'a'" })),
            };
            let rev_b = query
                .get("b")
                .map(String::as_str)
                .filter(|s| !s.is_empty() && *s != "WORKTREE");
            to_resp(engine.git_diff(rev_a, rev_b))
        }
        (Method::Post, "/api/specs") => {
            let v: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return (400, json!({ "error": e.to_string() })),
            };
            let id = v.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let title = v
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let parent_id = v
                .get("parent_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let spec_kind = v
                .get("spec_kind")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("spec")
                .to_string();
            let status = v
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("draft")
                .to_string();
            let summary = v
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let spec_body = v
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let sort_order = v.get("sort_order").and_then(Value::as_i64).unwrap_or(0);
            to_resp(engine.add_spec(
                &UpsertSpecInput {
                    id,
                    parent_id,
                    spec_kind,
                    title,
                    status,
                    summary,
                    body: spec_body,
                    sort_order,
                    git_commit_sha: None,
                },
                "webui",
            ))
        }
        (Method::Post, "/api/ops") => {
            let v: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => return (400, json!({ "error": e.to_string() })),
            };
            let op_type: OpType = match v
                .get("op_type")
                .and_then(Value::as_str)
                .unwrap_or("note")
                .parse()
            {
                Ok(t) => t,
                Err(e) => return (400, json!({ "error": e.to_string() })),
            };
            let author: Author = match v
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("human")
                .parse()
            {
                Ok(a) => a,
                Err(e) => return (400, json!({ "error": e.to_string() })),
            };
            let target_spec_id = v
                .get("target_spec_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let target_req_key = v
                .get("target_req_key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let payload_json = match v.get("payload") {
                Some(Value::String(s)) => s.clone(),
                Some(pv) => pv.to_string(),
                None => "{}".to_string(),
            };
            let raw_text = v
                .get("raw_text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = v
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let att_ids: Vec<String> = v
                .get("attachment_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let res = engine.submit_op(&SubmitOpRequest {
                op_type,
                target_spec_id,
                target_req_key,
                title,
                payload_json,
                raw_text,
                author,
            });
            if let Ok(ref sub) = res {
                if !att_ids.is_empty() {
                    let _ = engine.attach_to_op(sub.op.op_id, &att_ids);
                }
            }
            to_resp(res)
        }
        (Method::Post, "/api/ops/auto-title") => {
            let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
            let op_ids: Vec<i64> = v
                .get("op_ids")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            let filter = if op_ids.is_empty() {
                None
            } else {
                Some(op_ids.as_slice())
            };
            to_resp(engine.auto_title_ideas(filter))
        }
        (Method::Post, "/api/compact") => {
            let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
            let opts = CompactOptions {
                spec_id: v
                    .get("spec_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                cooldown_secs: v.get("cooldown_secs").and_then(Value::as_u64),
                force: v.get("force").and_then(Value::as_bool).unwrap_or(false),
            };
            let use_llm = v.get("use_llm").and_then(Value::as_bool).unwrap_or(false);
            if use_llm {
                to_resp(engine.compact_llm(&opts))
            } else {
                to_resp(engine.compact(&opts))
            }
        }
        _ => {
            // Dynamic routes
            if let Some(rest) = path.strip_prefix("/api/specs/") {
                let parts: Vec<&str> = rest.split('/').collect();
                let spec_id = percent_decode(parts[0]);
                match (method, parts.as_slice()) {
                    (Method::Get, [_]) => {
                        let view = match engine.show_spec(&spec_id) {
                            Ok(v) => v,
                            Err(e) => return (500, json!({ "error": e.to_string() })),
                        };
                        let drift = engine.drift(Some(&spec_id)).ok();
                        let provenance_ideas = engine.ideas_for_spec(&spec_id).unwrap_or_default();
                        let attachments = engine.list_spec_attachments(&spec_id).unwrap_or_default();
                        return (
                            200,
                            json!({
                                "view": view,
                                "drift": drift,
                                "provenance_ideas": provenance_ideas,
                                "attachments": attachments,
                            }),
                        );
                    }
                    (Method::Post, [_, "requirements"]) => {
                        let v: Value = match serde_json::from_slice(body) {
                            Ok(v) => v,
                            Err(e) => return (400, json!({ "error": e.to_string() })),
                        };
                        let key = v.get("req_key").and_then(Value::as_str).unwrap_or("");
                        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("MUST");
                        let text = v.get("text").and_then(Value::as_str).unwrap_or("");
                        return to_resp(engine.add_requirement(
                            &spec_id,
                            key,
                            kind,
                            text,
                            &[],
                            "webui",
                        ));
                    }
                    (Method::Post, [_, "params"]) => {
                        let v: Value = match serde_json::from_slice(body) {
                            Ok(v) => v,
                            Err(e) => return (400, json!({ "error": e.to_string() })),
                        };
                        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
                        let val = v.get("expected_value").and_then(Value::as_str).unwrap_or("");
                        let vtype = v
                            .get("value_type")
                            .and_then(Value::as_str)
                            .unwrap_or("string");
                        let bind = v
                            .get("bind_target")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        return to_resp(engine.set_param(
                            &spec_id,
                            name,
                            val,
                            vtype,
                            bind,
                            "webui",
                        ));
                    }
                    (Method::Post, [_, "bindings"]) => {
                        let v: Value = match serde_json::from_slice(body) {
                            Ok(v) => v,
                            Err(e) => return (400, json!({ "error": e.to_string() })),
                        };
                        let target_path = v
                            .get("target_path")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let target_symbol = v
                            .get("target_symbol")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let req_key = v.get("req_key").and_then(Value::as_str).unwrap_or("");
                        let kind = v
                            .get("binding_kind")
                            .and_then(Value::as_str)
                            .unwrap_or("implements");
                        return to_resp(engine.bind_code(
                            &spec_id,
                            req_key,
                            target_path,
                            target_symbol,
                            kind,
                            "webui",
                        ));
                    }
                    _ => {}
                }
            }

            if let Some(rest) = path.strip_prefix("/api/ops/") {
                let parts: Vec<&str> = rest.split('/').collect();
                if *method == Method::Post && parts.len() == 2 && parts[1] == "resolve" {
                    let op_id: i64 = match parts[0].parse() {
                        Ok(id) => id,
                        Err(_) => return (400, json!({ "error": "invalid op_id" })),
                    };
                    let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
                    let action = v.get("action").and_then(Value::as_str).unwrap_or("");
                    let note = v
                        .get("blocked_by")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| v.get("note").and_then(Value::as_str));
                    return to_resp(engine.resolve_op(op_id, action, note));
                }
                if *method == Method::Post && parts.len() == 2 && parts[1] == "link" {
                    let op_id: i64 = match parts[0].parse() {
                        Ok(id) => id,
                        Err(_) => return (400, json!({ "error": "invalid op_id" })),
                    };
                    let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
                    let dst_kind = v.get("dst_kind").and_then(Value::as_str).unwrap_or("spec");
                    let dst_id = v.get("dst_id").and_then(Value::as_str).unwrap_or("");
                    let relation = v.get("relation").and_then(Value::as_str).unwrap_or("relates_to");
                    let confidence = v.get("confidence").and_then(Value::as_str).unwrap_or("EXTRACTED");
                    let score = v.get("confidence_score").and_then(Value::as_f64).unwrap_or(1.0);
                    return to_resp(engine.link_idea(op_id, dst_kind, dst_id, relation, confidence, score));
                }
                if *method == Method::Post && parts.len() == 2 && parts[1] == "land" {
                    let op_id: i64 = match parts[0].parse() {
                        Ok(id) => id,
                        Err(_) => return (400, json!({ "error": "invalid op_id" })),
                    };
                    let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
                    let specs: Vec<String> = v
                        .get("specs")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    let confidence = v.get("confidence").and_then(Value::as_str).unwrap_or("EXTRACTED");
                    let score = v.get("confidence_score").and_then(Value::as_f64).unwrap_or(1.0);
                    return to_resp(engine.land_idea(op_id, &specs, confidence, score));
                }
            }

            if let Some(rest) = path.strip_prefix("/api/revisions/") {
                if *method == Method::Get {
                    let spec_id = percent_decode(rest);
                    return to_resp(engine.revisions(&spec_id));
                }
            }

            if let Some(rest) = path.strip_prefix("/api/rollback/") {
                let parts: Vec<&str> = rest.split('/').collect();
                if *method == Method::Post && parts.len() == 2 {
                    let spec_id = percent_decode(parts[0]);
                    let rev_id: i64 = match parts[1].parse() {
                        Ok(id) => id,
                        Err(_) => return (400, json!({ "error": "invalid rev_id" })),
                    };
                    return to_resp(engine.rollback(&spec_id, rev_id));
                }
            }

            (404, json!({ "error": format!("not found: {path}") }))
        }
    }
}

fn to_resp<T: serde::Serialize>(res: s3d3_core::error::Result<T>) -> (u16, Value) {
    match res {
        Ok(v) => (200, serde_json::to_value(v).unwrap_or_else(|_| json!({}))),
        Err(e) => (400, json!({ "error": e.to_string() })),
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid HTTP header")
}

fn parse_query(q: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(input: &str) -> String {
    let mut bytes = Vec::with_capacity(input.len());
    let raw = input.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < raw.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(raw[i + 1]), hex_val(raw[i + 2])) {
                    bytes.push((hi << 4) | lo);
                    i += 3;
                } else {
                    bytes.push(raw[i]);
                    i += 1;
                }
            }
            b => {
                bytes.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
