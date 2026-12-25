use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use s3d3_core::mcp::handle_jsonrpc;
use s3d3_core::S3d3Engine;
use serde_json::Value;

/// Run the stdio JSON-RPC 2.0 MCP server.
/// Supports both newline-delimited JSON and LSP-style `Content-Length:` framing.
/// Never writes logs to stdout.
pub fn run_stdio_mcp(root: &Path) -> anyhow::Result<()> {
    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut writer = io::BufWriter::new(stdout.lock());

    let mut header = String::new();
    loop {
        header.clear();
        let n = reader.read_line(&mut header)?;
        if n == 0 {
            break;
        }
        let trimmed = header.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (payload_str, use_content_length) = if let Some(len_s) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let content_len: usize = len_s.trim().parse().unwrap_or(0);
            // Consume remaining headers until blank line
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h)? == 0 || h.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; content_len];
            reader.read_exact(&mut buf)?;
            (String::from_utf8(buf)?, true)
        } else {
            (trimmed.to_string(), false)
        };

        let req: Value = match serde_json::from_str(&payload_str) {
            Ok(v) => v,
            Err(err) => {
                let err_resp = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {err}") }
                });
                write_frame(&mut writer, &err_resp, use_content_length)?;
                continue;
            }
        };

        let resp_opt = match S3d3Engine::open(root) {
            Ok(engine) => handle_jsonrpc(&engine, &req),
            Err(err) => req.get("id").cloned().map(|id| {
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32603, "message": err.to_string() }
                })
            }),
        };

        if let Some(resp) = resp_opt {
            write_frame(&mut writer, &resp, use_content_length)?;
        }
    }

    Ok(())
}

fn write_frame<W: Write>(writer: &mut W, msg: &Value, use_content_length: bool) -> io::Result<()> {
    let encoded = serde_json::to_string(msg).unwrap_or_else(|_| "{}".to_string());
    if use_content_length {
        write!(
            writer,
            "Content-Length: {}\r\n\r\n{}",
            encoded.len(),
            encoded
        )?;
    } else {
        writeln!(writer, "{encoded}")?;
    }
    writer.flush()
}
