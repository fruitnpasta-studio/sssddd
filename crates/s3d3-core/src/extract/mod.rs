pub mod anchors;
pub mod ast;
pub mod data;

use std::path::Path;

use crate::error::Result;
use crate::model::{CodeAnchor, ExtractedEdge, ExtractedSymbol};

#[derive(Debug, Clone, Default)]
pub struct ExtractedFile {
    pub symbols: Vec<ExtractedSymbol>,
    pub anchors: Vec<CodeAnchor>,
    pub edges: Vec<ExtractedEdge>,
    pub parse_had_error: bool,
}

/// Normalize a scalar literal for deterministic comparison:
/// - trims surrounding whitespace
/// - strips matching outer `"..."` or `'...'` quotes
/// - normalizes Python `True`/`False` to `true`/`false`
pub fn normalize_literal(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s[1..s.len() - 1].to_string();
    }
    match s {
        "True" => "true".to_string(),
        "False" => "false".to_string(),
        _ => s.to_string(),
    }
}

pub fn normalize_rel_path(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    s
}

pub fn extract_file(rel_path: &str, source: &str) -> Result<ExtractedFile> {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let (symbols, edges, parse_had_error, is_code) = match ext.as_str() {
        "rs" => {
            let a = ast::extract_rust_full(rel_path, source)?;
            (a.symbols, a.edges, a.parse_had_error, true)
        }
        "py" => {
            let a = ast::extract_python_full(rel_path, source)?;
            (a.symbols, a.edges, a.parse_had_error, true)
        }
        "ts" | "js" | "mjs" => {
            let a = ast::extract_typescript_full(rel_path, source, false)?;
            (a.symbols, a.edges, a.parse_had_error, true)
        }
        "tsx" | "jsx" => {
            let a = ast::extract_typescript_full(rel_path, source, true)?;
            (a.symbols, a.edges, a.parse_had_error, true)
        }
        "gd" => {
            let a = ast::extract_gdscript_full(rel_path, source)?;
            (a.symbols, a.edges, a.parse_had_error, true)
        }
        "json" => (data::extract_json(rel_path, source)?, Vec::new(), false, false),
        "toml" => (data::extract_toml(rel_path, source)?, Vec::new(), false, false),
        "tres" => (data::extract_tres(rel_path, source)?, Vec::new(), false, false),
        _ => (Vec::new(), Vec::new(), false, false),
    };

    let anchors = if is_code {
        anchors::extract_anchors(rel_path, source, &symbols)
    } else {
        Vec::new()
    };

    Ok(ExtractedFile {
        symbols,
        anchors,
        edges,
        parse_had_error,
    })
}
