pub const CACHE_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    blake3 TEXT NOT NULL,
    mtime_ns INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    last_touched_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS symbols (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path TEXT NOT NULL,
    name TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    kind TEXT NOT NULL,
    literal_value TEXT,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    byte_start INTEGER NOT NULL,
    byte_end INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_symbols_file_name ON symbols(file_path, name);

CREATE TABLE IF NOT EXISTS code_anchors (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path TEXT NOT NULL,
    spec_id TEXT NOT NULL,
    req_key TEXT,
    attached_symbol TEXT,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_code_anchors_spec ON code_anchors(spec_id);

CREATE TABLE IF NOT EXISTS code_edges (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    src_file TEXT NOT NULL,
    src_symbol TEXT NOT NULL DEFAULT '',
    dst_file TEXT NOT NULL DEFAULT '',
    dst_symbol TEXT NOT NULL,
    relation TEXT NOT NULL,
    confidence TEXT NOT NULL DEFAULT 'EXTRACTED',
    confidence_score REAL NOT NULL DEFAULT 1.0,
    line_start INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_code_edges_src ON code_edges(src_file, relation);
CREATE INDEX IF NOT EXISTS idx_code_edges_dst ON code_edges(dst_file, dst_symbol);

CREATE TABLE IF NOT EXISTS cache_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS activity_log (
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    last_active_at INTEGER NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY(entity_type, entity_id)
);

CREATE VIRTUAL TABLE IF NOT EXISTS specs_fts USING fts5(
    entity_kind UNINDEXED,
    entity_id UNINDEXED,
    spec_id UNINDEXED,
    title,
    content,
    tokenize = 'unicode61'
);
"#;
