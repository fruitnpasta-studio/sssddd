pub const SPEC_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS specs (
    id TEXT PRIMARY KEY,
    parent_id TEXT REFERENCES specs(id) ON DELETE SET NULL,
    spec_kind TEXT NOT NULL DEFAULT 'spec',
    title TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0,
    content_hash TEXT NOT NULL,
    git_commit_sha TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_specs_parent ON specs(parent_id, sort_order, id);

CREATE TABLE IF NOT EXISTS requirements (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    req_key TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'MUST',
    text TEXT NOT NULL,
    scenarios_json TEXT NOT NULL DEFAULT '[]',
    content_hash TEXT NOT NULL,
    UNIQUE(spec_id, req_key)
);

CREATE INDEX IF NOT EXISTS idx_requirements_spec ON requirements(spec_id, req_key);

CREATE TABLE IF NOT EXISTS acceptance_criteria (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    ac_key TEXT NOT NULL,
    checked INTEGER NOT NULL DEFAULT 0,
    req_refs_json TEXT NOT NULL DEFAULT '[]',
    test_binding TEXT,
    text TEXT NOT NULL,
    UNIQUE(spec_id, ac_key)
);

CREATE TABLE IF NOT EXISTS params (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    expected_value TEXT NOT NULL,
    value_type TEXT NOT NULL DEFAULT 'string',
    bind_target TEXT,
    UNIQUE(spec_id, name)
);

CREATE TABLE IF NOT EXISTS spec_links (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    src_spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    src_req_key TEXT,
    dst_spec_id TEXT NOT NULL,
    dst_req_key TEXT,
    link_type TEXT NOT NULL,
    span_start INTEGER NOT NULL,
    span_end INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_spec_links_src ON spec_links(src_spec_id);
CREATE INDEX IF NOT EXISTS idx_spec_links_dst ON spec_links(dst_spec_id);

CREATE TABLE IF NOT EXISTS code_bindings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    req_key TEXT NOT NULL DEFAULT '',
    target_path TEXT NOT NULL,
    target_symbol TEXT NOT NULL DEFAULT '',
    binding_kind TEXT NOT NULL DEFAULT 'implements',
    confidence TEXT NOT NULL DEFAULT 'EXTRACTED',
    confidence_score REAL NOT NULL DEFAULT 1.0,
    UNIQUE(spec_id, req_key, target_path, target_symbol, binding_kind)
);

CREATE INDEX IF NOT EXISTS idx_code_bindings_target ON code_bindings(target_path, target_symbol);

CREATE TABLE IF NOT EXISTS pending_ops (
    op_id INTEGER PRIMARY KEY AUTOINCREMENT,
    op_type TEXT NOT NULL,
    target_spec_id TEXT,
    target_req_key TEXT,
    title TEXT NOT NULL DEFAULT '',
    payload_json TEXT NOT NULL DEFAULT '{}',
    raw_text TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT 'human',
    status TEXT NOT NULL DEFAULT 'pending',
    conflict_reason TEXT,
    confidence TEXT NOT NULL DEFAULT 'EXTRACTED',
    confidence_score REAL NOT NULL DEFAULT 1.0,
    created_at INTEGER NOT NULL,
    compacted_at INTEGER
);

CREATE INDEX IF NOT EXISTS idx_pending_ops_status ON pending_ops(status, target_spec_id, op_id);

CREATE TABLE IF NOT EXISTS idea_edges (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    src_op_id INTEGER NOT NULL REFERENCES pending_ops(op_id) ON DELETE CASCADE,
    dst_kind TEXT NOT NULL,
    dst_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    rev_id INTEGER,
    confidence TEXT NOT NULL DEFAULT 'EXTRACTED',
    confidence_score REAL NOT NULL DEFAULT 1.0,
    created_at INTEGER NOT NULL,
    UNIQUE(src_op_id, dst_kind, dst_id, relation)
);

CREATE INDEX IF NOT EXISTS idx_idea_edges_src ON idea_edges(src_op_id);
CREATE INDEX IF NOT EXISTS idx_idea_edges_dst ON idea_edges(dst_kind, dst_id);

CREATE TABLE IF NOT EXISTS revisions (
    rev_id INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id TEXT NOT NULL,
    op_ids_json TEXT NOT NULL DEFAULT '[]',
    actor TEXT NOT NULL,
    before_json TEXT,
    after_json TEXT,
    git_commit_sha TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_revisions_spec ON revisions(spec_id, rev_id);

CREATE TABLE IF NOT EXISTS consolidation_runs (
    run_id INTEGER PRIMARY KEY AUTOINCREMENT,
    mode TEXT NOT NULL,
    ops_processed INTEGER NOT NULL DEFAULT 0,
    conflicts_found INTEGER NOT NULL DEFAULT 0,
    started_at INTEGER NOT NULL,
    finished_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS attachments (
    id TEXT PRIMARY KEY,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    data BLOB NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS op_attachments (
    op_id INTEGER NOT NULL REFERENCES pending_ops(op_id) ON DELETE CASCADE,
    attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,
    PRIMARY KEY(op_id, attachment_id)
);

CREATE TABLE IF NOT EXISTS spec_attachments (
    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,
    PRIMARY KEY(spec_id, attachment_id)
);
"#;
