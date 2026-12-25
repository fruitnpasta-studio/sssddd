use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::{Instant, UNIX_EPOCH};

use ignore::WalkBuilder;
use rusqlite::{params, Connection};

use crate::cache::record_activity;
use crate::config::{Config, CONFIG_FILE_NAME};
use crate::error::Result;
use crate::extract::{extract_file, normalize_rel_path};
use crate::model::SyncReport;
use crate::repo::now_epoch_secs;

/// Incrementally hash workspace files with `blake3`, extract AST symbols/data keys
/// and inline `@spec` anchors, and update `.s3d3/cache.db`.
///
/// Never mutates the Git-tracked `s3d3.db`.
pub fn sync_workspace(
    root: &Path,
    cfg: &Config,
    spec_conn: &Connection,
    cache_conn: &Connection,
    full: bool,
) -> Result<SyncReport> {
    let started = Instant::now();
    let skip_dirs: BTreeSet<String> = cfg.paths.skip_dirs.iter().cloned().collect();
    let allowed_exts: BTreeSet<String> = cfg
        .paths
        .code_extensions
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut discovered: BTreeSet<String> = BTreeSet::new();

    // 1. Walk workspace honoring .gitignore and configured skip_dirs
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(move |entry| {
            let name = entry.file_name().to_string_lossy();
            if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                return name != ".git" && !skip_dirs.contains(name.as_ref());
            }
            true
        })
        .build();

    for entry in walker.flatten() {
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !allowed_exts.contains(&ext) {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root) {
            let norm = normalize_rel_path(&rel.to_string_lossy());
            if norm != CONFIG_FILE_NAME {
                discovered.insert(norm);
            }
        }
    }

    // 2. Always include explicitly bound files from s3d3.db if they exist on disk
    let bound_specs = collect_bound_file_specs(spec_conn)?;
    for rel in bound_specs.keys() {
        if root.join(rel).is_file() {
            discovered.insert(rel.clone());
        }
    }

    let force_edges_backfill: bool = cache_conn
        .query_row(
            "SELECT value FROM cache_meta WHERE key = 'edges_schema_version'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .as_deref()
        != Some("1");

    if full {
        cache_conn.execute_batch(
            "DELETE FROM files;
             DELETE FROM symbols;
             DELETE FROM code_anchors;
             DELETE FROM code_edges;",
        )?;
    }

    // Load previously indexed file hashes
    let mut cached_hashes: BTreeMap<String, String> = BTreeMap::new();
    {
        let mut stmt = cache_conn.prepare("SELECT path, blake3 FROM files")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for r in rows {
            let (p, h) = r?;
            cached_hashes.insert(p, h);
        }
    }

    let mut indexed_files = 0usize;
    let mut unchanged_files = 0usize;
    let mut removed_files = 0usize;
    let mut any_edge_change = full || force_edges_backfill;
    let now = now_epoch_secs();

    for rel in &discovered {
        let full_path = root.join(rel);
        let Ok(bytes) = fs::read(&full_path) else {
            continue;
        };
        let hash = blake3::hash(&bytes).to_hex().to_string();

        if !full
            && !force_edges_backfill
            && cached_hashes.get(rel).map(String::as_str) == Some(hash.as_str())
        {
            unchanged_files += 1;
            continue;
        }

        let meta = fs::metadata(&full_path)?;
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let size_bytes = meta.len() as i64;
        let kind = file_kind(rel);

        let prev_symbols: i64 = cache_conn
            .query_row(
                "SELECT COUNT(*) FROM symbols WHERE file_path = ?1",
                [rel],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let extracted_opt = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|source| extract_file(rel, source).ok());

        // Shrink-guard: do not wipe previously cached symbols/edges on transient parse errors.
        if !full && !force_edges_backfill && prev_symbols > 0 {
            if let Some(ref ext) = extracted_opt {
                if ext.symbols.is_empty() && ext.parse_had_error {
                    unchanged_files += 1;
                    continue;
                }
            }
        }

        let tx = cache_conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO files (path, kind, blake3, mtime_ns, size_bytes, last_touched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(path) DO UPDATE SET
                kind = excluded.kind,
                blake3 = excluded.blake3,
                mtime_ns = excluded.mtime_ns,
                size_bytes = excluded.size_bytes,
                last_touched_at = excluded.last_touched_at",
            params![rel, kind, hash, mtime_ns, size_bytes, now],
        )?;
        tx.execute("DELETE FROM symbols WHERE file_path = ?1", [rel])?;
        tx.execute("DELETE FROM code_anchors WHERE file_path = ?1", [rel])?;
        tx.execute("DELETE FROM code_edges WHERE src_file = ?1", [rel])?;

        if let Some(extracted) = extracted_opt {
            let mut sym_stmt = tx.prepare(
                "INSERT INTO symbols
                    (file_path, name, qualified_name, kind, literal_value,
                     line_start, line_end, byte_start, byte_end)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for s in &extracted.symbols {
                sym_stmt.execute(params![
                    s.file_path,
                    s.name,
                    s.qualified_name,
                    s.kind,
                    s.literal_value,
                    s.line_start as i64,
                    s.line_end as i64,
                    s.byte_start as i64,
                    s.byte_end as i64,
                ])?;
            }
            drop(sym_stmt);

            let mut anc_stmt = tx.prepare(
                "INSERT INTO code_anchors
                    (file_path, spec_id, req_key, attached_symbol, line_start, line_end)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for a in &extracted.anchors {
                anc_stmt.execute(params![
                    a.file_path,
                    a.spec_id,
                    a.req_key,
                    a.attached_symbol,
                    a.line_start as i64,
                    a.line_end as i64,
                ])?;
            }
            drop(anc_stmt);

            let mut edge_stmt = tx.prepare(
                "INSERT INTO code_edges
                    (src_file, src_symbol, dst_file, dst_symbol, relation,
                     confidence, confidence_score, line_start)
                 VALUES (?1, ?2, '', ?3, ?4, ?5, ?6, ?7)",
            )?;
            for e in &extracted.edges {
                edge_stmt.execute(params![
                    e.src_file,
                    e.src_symbol,
                    e.dst_symbol,
                    e.relation,
                    e.confidence,
                    e.confidence_score,
                    e.line_start as i64,
                ])?;
            }
            drop(edge_stmt);
        }
        tx.commit()?;
        any_edge_change = true;

        record_activity(cache_conn, "file", rel, "sync")?;
        if let Some(spec_ids) = bound_specs.get(rel) {
            for sid in spec_ids {
                record_activity(cache_conn, "spec", sid, &format!("file:{rel}"))?;
            }
        }
        indexed_files += 1;
    }

    // 3. Remove deleted files from cache
    for old_path in cached_hashes.keys() {
        if !discovered.contains(old_path) {
            cache_conn.execute("DELETE FROM files WHERE path = ?1", [old_path])?;
            cache_conn.execute("DELETE FROM symbols WHERE file_path = ?1", [old_path])?;
            cache_conn.execute("DELETE FROM code_anchors WHERE file_path = ?1", [old_path])?;
            cache_conn.execute("DELETE FROM code_edges WHERE src_file = ?1", [old_path])?;
            removed_files += 1;
            any_edge_change = true;
        }
    }

    if any_edge_change {
        resolve_code_edges(cache_conn)?;
    }

    if force_edges_backfill {
        cache_conn.execute(
            "INSERT OR REPLACE INTO cache_meta (key, value) VALUES ('edges_schema_version', '1')",
            [],
        )?;
    }

    let total_symbols: i64 =
        cache_conn.query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))?;
    let total_anchors: i64 =
        cache_conn.query_row("SELECT COUNT(*) FROM code_anchors", [], |r| r.get(0))?;
    let total_edges: i64 =
        cache_conn.query_row("SELECT COUNT(*) FROM code_edges", [], |r| r.get(0))?;

    Ok(SyncReport {
        scanned_files: discovered.len(),
        indexed_files,
        unchanged_files,
        removed_files,
        total_symbols: total_symbols.max(0) as usize,
        total_anchors: total_anchors.max(0) as usize,
        total_edges: total_edges.max(0) as usize,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

fn file_kind(rel: &str) -> &'static str {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "json" | "toml" | "tres" => "data",
        _ => "code",
    }
}

fn collect_bound_file_specs(spec_conn: &Connection) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    let mut bstmt = spec_conn.prepare("SELECT spec_id, target_path FROM code_bindings")?;
    let brows = bstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for r in brows {
        let (sid, path) = r?;
        let norm = normalize_rel_path(&path);
        if !norm.is_empty() {
            map.entry(norm).or_default().insert(sid);
        }
    }

    let mut pstmt =
        spec_conn.prepare("SELECT spec_id, bind_target FROM params WHERE bind_target IS NOT NULL")?;
    let prows = pstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for r in prows {
        let (sid, target) = r?;
        if let Some((path, _)) = target.split_once("::") {
            let norm = normalize_rel_path(path.trim());
            if !norm.is_empty() {
                map.entry(norm).or_default().insert(sid);
            }
        }
    }

    Ok(map)
}

fn lang_family(rel: &str) -> &'static str {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "rs" => "rust",
        "py" => "python",
        "ts" | "tsx" | "js" | "jsx" | "mjs" => "ts",
        "gd" => "gdscript",
        _ => "other",
    }
}

fn rust_crate_root(rel: &str) -> Option<&str> {
    rel.find("/src/").map(|idx| &rel[..idx + 4])
        .or_else(|| if rel.starts_with("src/") { Some("src") } else { None })
}

/// Resolve `dst_file` on extracted `code_edges` using indexed `files` and `symbols`.
/// Enforces same-language matching and assigns epistemic confidence levels.
pub fn resolve_code_edges(cache_conn: &Connection) -> Result<()> {
    let mut code_files: BTreeSet<String> = BTreeSet::new();
    let mut files_by_lang: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
    {
        let mut stmt = cache_conn.prepare("SELECT path FROM files WHERE kind = 'code'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            let p = r?;
            files_by_lang.entry(lang_family(&p)).or_default().insert(p.clone());
            code_files.insert(p);
        }
    }

    // Index symbols by (lang, base_name) -> Vec<file_path>
    let mut sym_index: BTreeMap<(&'static str, String), BTreeSet<String>> = BTreeMap::new();
    {
        let mut stmt = cache_conn.prepare("SELECT file_path, name FROM symbols")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (fp, name) = r?;
            let fam = lang_family(&fp);
            if fam != "other" {
                sym_index.entry((fam, name)).or_default().insert(fp);
            }
        }
    }

    // Load all edges
    let mut edges: Vec<(i64, String, String, String)> = Vec::new();
    {
        let mut stmt = cache_conn.prepare(
            "SELECT id, src_file, dst_symbol, relation FROM code_edges ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows {
            edges.push(r?);
        }
    }

    // Pass 1: resolve `imports` edges and record src_file -> imported dst_files
    let mut updates: Vec<(i64, String, &'static str, f64)> = Vec::new();
    let mut imported_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (id, src_file, dst_symbol, relation) in &edges {
        if relation != "imports" {
            continue;
        }
        let fam = lang_family(src_file);
        if let Some(target) = resolve_import(src_file, dst_symbol, fam, &code_files, &files_by_lang)
        {
            if target != *src_file {
                imported_by
                    .entry(src_file.clone())
                    .or_default()
                    .insert(target.clone());
                updates.push((*id, target, "EXTRACTED", 1.0));
            } else {
                updates.push((*id, String::new(), "EXTRACTED", 1.0));
            }
        } else {
            updates.push((*id, String::new(), "EXTRACTED", 1.0));
        }
    }

    // Pass 2: resolve `calls` / `extends` / `implements` edges
    for (id, src_file, dst_symbol, relation) in &edges {
        if relation == "imports" {
            continue;
        }
        let fam = lang_family(src_file);
        let base_sym = dst_symbol
            .rsplit("::")
            .next()
            .unwrap_or(dst_symbol)
            .rsplit('.')
            .next()
            .unwrap_or(dst_symbol)
            .trim();
        let Some(cands) = sym_index.get(&(fam, base_sym.to_string())) else {
            updates.push((*id, String::new(), "INFERRED", 0.5));
            continue;
        };

        // Filter out self-file matches first
        let external: Vec<&String> = cands.iter().filter(|f| f.as_str() != src_file).collect();
        if external.is_empty() {
            updates.push((*id, String::new(), "EXTRACTED", 1.0));
            continue;
        }

        // Prefer files explicitly imported by src_file
        if let Some(imports) = imported_by.get(src_file) {
            let imp_hits: Vec<&&String> = external
                .iter()
                .filter(|f| imports.contains(f.as_str()))
                .collect();
            if imp_hits.len() == 1 {
                updates.push((*id, (**imp_hits[0]).clone(), "EXTRACTED", 0.95));
                continue;
            }
            if imp_hits.len() > 1 && imp_hits.len() <= 3 {
                updates.push((*id, (**imp_hits[0]).clone(), "AMBIGUOUS", 0.55));
                continue;
            }
        }

        // For Rust, prefer same crate root
        let scoped: Vec<&String> = if fam == "rust" {
            let src_crate = rust_crate_root(src_file);
            let same_crate: Vec<&String> = external
                .iter()
                .copied()
                .filter(|f| rust_crate_root(f) == src_crate)
                .collect();
            if !same_crate.is_empty() {
                same_crate
            } else {
                external
            }
        } else {
            external
        };

        if scoped.len() == 1 {
            updates.push((*id, scoped[0].clone(), "INFERRED", 0.75));
        } else if scoped.len() <= 3 {
            updates.push((*id, scoped[0].clone(), "AMBIGUOUS", 0.45));
        } else {
            // Too ambiguous — leave unresolved to avoid noisy false hubs.
            updates.push((*id, String::new(), "AMBIGUOUS", 0.25));
        }
    }

    let tx = cache_conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare(
            "UPDATE code_edges SET dst_file = ?2, confidence = ?3, confidence_score = ?4 WHERE id = ?1",
        )?;
        for (id, dst, conf, score) in updates {
            stmt.execute(params![id, dst, conf, score])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn resolve_import(
    src_file: &str,
    dst_symbol: &str,
    fam: &str,
    all_code: &BTreeSet<String>,
    files_by_lang: &BTreeMap<&'static str, BTreeSet<String>>,
) -> Option<String> {
    let lang_files = files_by_lang.get(fam)?;
    match fam {
        "rust" => {
            if let Some(rest) = dst_symbol.strip_prefix("crate::") {
                let crate_root = rust_crate_root(src_file)?;
                let segs: Vec<&str> = rest.split("::").collect();
                for len in (1..=segs.len()).rev() {
                    let sub = segs[..len].join("/");
                    let cand1 = format!("{crate_root}/{sub}.rs");
                    if all_code.contains(&cand1) {
                        return Some(cand1);
                    }
                    let cand2 = format!("{crate_root}/{sub}/mod.rs");
                    if all_code.contains(&cand2) {
                        return Some(cand2);
                    }
                }
            } else if let Some(rest) = dst_symbol.strip_prefix("self::") {
                let dir = Path::new(src_file).parent()?;
                let segs: Vec<&str> = rest.split("::").collect();
                for len in (1..=segs.len()).rev() {
                    let sub = segs[..len].join("/");
                    let base = if dir.as_os_str().is_empty() {
                        sub
                    } else {
                        format!("{}/{sub}", normalize_rel_path(&dir.to_string_lossy()))
                    };
                    let c1 = format!("{base}.rs");
                    if all_code.contains(&c1) {
                        return Some(c1);
                    }
                    let c2 = format!("{base}/mod.rs");
                    if all_code.contains(&c2) {
                        return Some(c2);
                    }
                }
            } else if let Some(rest) = dst_symbol.strip_prefix("super::") {
                let parent = Path::new(src_file).parent()?.parent()?;
                let segs: Vec<&str> = rest.split("::").collect();
                for len in (1..=segs.len()).rev() {
                    let sub = segs[..len].join("/");
                    let base = if parent.as_os_str().is_empty() {
                        sub
                    } else {
                        format!("{}/{sub}", normalize_rel_path(&parent.to_string_lossy()))
                    };
                    let c1 = format!("{base}.rs");
                    if all_code.contains(&c1) {
                        return Some(c1);
                    }
                    let c2 = format!("{base}/mod.rs");
                    if all_code.contains(&c2) {
                        return Some(c2);
                    }
                }
            } else if dst_symbol.contains("::") {
                // Match workspace sibling crate e.g. s3d3_core::graph::analyze_graph
                let segs: Vec<&str> = dst_symbol.split("::").collect();
                let crate_slug = segs[0].replace('_', "-");
                for len in (2..=segs.len()).rev() {
                    let sub = segs[1..len].join("/");
                    let suffix1 = format!("{crate_slug}/src/{sub}.rs");
                    let suffix2 = format!("{crate_slug}/src/{sub}/mod.rs");
                    if let Some(f) = lang_files
                        .iter()
                        .find(|p| p.ends_with(&suffix1) || p.ends_with(&suffix2))
                    {
                        return Some(f.clone());
                    }
                }
                let lib_suffix = format!("{crate_slug}/src/lib.rs");
                if let Some(f) = lang_files.iter().find(|p| p.ends_with(&lib_suffix)) {
                    return Some(f.clone());
                }
            }
            None
        }
        "python" => {
            let trimmed = dst_symbol.trim_start_matches('.');
            let path = trimmed.replace('.', "/");
            let c1 = format!("{path}.py");
            let c2 = format!("{path}/__init__.py");
            if let Some(dir) = Path::new(src_file).parent() {
                let dstr = normalize_rel_path(&dir.to_string_lossy());
                if !dstr.is_empty() {
                    let rel1 = format!("{dstr}/{c1}");
                    if all_code.contains(&rel1) {
                        return Some(rel1);
                    }
                    let rel2 = format!("{dstr}/{c2}");
                    if all_code.contains(&rel2) {
                        return Some(rel2);
                    }
                }
            }
            lang_files
                .iter()
                .find(|p| *p == &c1 || *p == &c2 || p.ends_with(&format!("/{c1}")) || p.ends_with(&format!("/{c2}")))
                .cloned()
        }
        "ts" => {
            if dst_symbol.starts_with('.') {
                let dir = Path::new(src_file).parent()?;
                let joined = join_normalized(dir, dst_symbol);
                for ext in [".ts", ".tsx", ".js", ".jsx", ".mjs", "/index.ts", "/index.js"] {
                    let cand = format!("{joined}{ext}");
                    if all_code.contains(&cand) {
                        return Some(cand);
                    }
                }
                if all_code.contains(&joined) {
                    return Some(joined);
                }
            }
            None
        }
        "gdscript" => {
            let cleaned = dst_symbol.strip_prefix("res://").unwrap_or(dst_symbol);
            let norm = normalize_rel_path(cleaned);
            if all_code.contains(&norm) {
                Some(norm)
            } else {
                lang_files.iter().find(|p| p.ends_with(&norm)).cloned()
            }
        }
        _ => None,
    }
}

fn join_normalized(base: &Path, rel: &str) -> String {
    let mut parts: Vec<String> = normalize_rel_path(&base.to_string_lossy())
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for seg in rel.replace('\\', "/").split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    parts.join("/")
}
