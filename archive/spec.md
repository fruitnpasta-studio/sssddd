# `sssddd` (`s3d3`) — Solid-State Spec-Driven Development Database

> **CLI Binary:** `s3d3`  
> **Stack:** Rust + `rusqlite` (bundled SQLite + FTS5) + `tree-sitter` (Milestone 2) + CLI-first + Full Read/Write/Advise MCP server (Milestone 3) + Local HTTP/WebUI (Milestone 5)  
> **One-Line Pitch:** A SQLite-first, LSM-style specification database and pointer engine that keeps human intent, canonical hierarchical specs, OLTP idea intake, code symbols, and Git history synchronized across humans and AI coding agents.

---

## 1. Core Design Principles

1. **SQLite-First Dual-Database Split.**
   - **`s3d3.db`** (single durable file at repo root, tracked in Git, `PRAGMA journal_mode = DELETE` so no `-wal`/`-shm` sidecars pollute Git): holds the canonical spec tree, requirements, acceptance criteria, typed params, spec-to-spec links, code bindings, OLTP `pending_ops` inbox, `revisions`, and `consolidation_runs`.
   - **`.s3d3/cache.db`** (gitignored local artifact, `PRAGMA journal_mode = WAL`, rebuildable anytime): holds local `tree-sitter` AST symbols, inline `@spec` code anchors, file hashes/mtimes, Quiet-Zone `activity_log`, and FTS5 search index.
   - Separating durable intent (`s3d3.db`) from high-churn local metadata (`.s3d3/cache.db`) prevents every line edit in code from dirtying the Git-tracked spec database.

2. **LSM-Tree / Two-Layer Spec Workflow.**
   - **OLTP Inbox (`pending_ops`):** Humans and coding agents append `NEW`, `UPDATE`, `DELETE`, or free-form `NOTE` operations with zero friction—never blocked by heavy document editing.
   - **Main Canonical Spec Store:** Normalized, hierarchical (`parent_id` tree), conflict-free source of truth.
   - **Merged Read View:** Every read (`s3d3 spec show`, MCP context) deterministically overlays active `pending_ops` on top of Main specs and surfaces active conflicts immediately.

3. **Quiet-Zone Background Compactor (Two-Mode Consolidation).**
   - Tracks file/spec touch activity (`activity_log` + bound code file `mtime`) to detect **quiet regions** not being edited recently, avoiding edit races during active feature work.
   - **Offline / Deterministic mode (default, no API key):** Compacts structured `NEW`/`UPDATE`/`DELETE` ops atomically into the Main DB with full `revisions` audit trail and rollback. Contradictory ops are marked `conflict` instead of silently overwritten. Free-form `NOTE` ops remain queued awaiting structuring or LLM consolidation.
   - **Optional LLM mode (user configures API key for OpenAI-compatible / Ollama / Gemini endpoint):** Semantically merges free-form `NOTE`s and overlapping updates into clean canonical specs, records full `revisions` before/after snapshots for rollback, and flags genuine contradictions as `conflict`.

4. **Full Pointer Model (Zero Hardcoded Line Numbers).**
   - **Spec → Spec inline links:** `[[SPEC-ID]]`, `[[SPEC-ID#R2]]`, `[[SPEC-ID#param:NAME]]` parsed with exact UTF-8 byte spans (`span_start`, `span_end`) for instant clickable jumps in the WebUI.
   - **Spec → Code bindings:** `file::Class.method`, `file::CONST`, plus bindings to tests and data files (`.json`, `.toml`, `.tres`) across Rust, Python, TypeScript/JS, and GDScript (AST extraction in Milestone 2).
   - **Code → Spec inline anchors:** `// @spec ID#R2` / `# @spec ID#R2` comments attached to AST symbols (Milestone 2).

5. **Full Read / Write / Advise MCP Service.**
   - Rather than read-only lookup, `s3d3 mcp` (Milestone 3) provides coding agents with read tools (tree, merged context, impact, search, Git diff), write tools (submit OLTP ops, bind symbols, ack/resolve), and advisory diagnostics (conflicts, broken pointers, drift suggestions).

6. **Git-Native Versioning & Readable Diffs.**
   - `s3d3.db` evolves atomically alongside code commits in Git.
   - `s3d3 git-textconv <db_path>` renders a deterministic, human-readable text snapshot for `.gitattributes` (`diff=s3d3`).
   - `s3d3 git-diff <revA> [revB]` compares two commits structurally across specs, requirements, params, bindings, and cross-references which bound code files changed in the same commit range.

---

## 2. Workspace Architecture

```text
sssddd/
├── Cargo.toml
├── .gitignore
├── spec.md
└── crates/
    ├── s3d3-core/          # Reusable library: config, dual SQLite DBs, OLTP, compactor, links, check, search, git diff
    └── s3d3-cli/           # Binary `s3d3`: clap CLI subcommands (+ future MCP server, watcher, HTTP/WebUI)
```

### Key Dependencies (Milestone 1)
- **Storage & Search:** `rusqlite` (`features = ["bundled"]`) — includes SQLite FTS5.
- **Serialization & Config:** `serde`, `serde_json`, `toml`.
- **Hashing:** `blake3`.
- **CLI & Errors:** `clap` (derive), `thiserror`, `anyhow`.
- **Tests & Git temp extraction:** `tempfile`.

---

## 3. Configuration Contract (`s3d3.toml`)

```toml
version = 1
spec_db = "s3d3.db"
cache_db = ".s3d3/cache.db"

[paths]
code_roots = ["src", "scripts", "tools"]
test_roots = ["tests", "debug"]
skip_dirs = [".git", ".s3d3", "target", "addons", ".godot", "node_modules"]
code_extensions = ["rs", "py", "ts", "tsx", "js", "gd", "json", "toml", "tres"]

[compactor]
cooldown_secs = 300
llm_enabled = false
# llm_endpoint = "http://localhost:11434/v1/chat/completions"
# llm_model = "llama3"
llm_api_key_env = "S3D3_LLM_API_KEY"

[conventions]
statuses = ["brainstorm", "draft", "agreed", "implemented", "needs-update", "standing", "superseded"]
```

---

## 4. Dual SQLite Schemas

### 4.1 Durable Spec Store (`s3d3.db`, Git-tracked, `journal_mode = DELETE`)

```sql
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS specs (
    id TEXT PRIMARY KEY,
    parent_id TEXT REFERENCES specs(id) ON DELETE SET NULL,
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

CREATE TABLE IF NOT EXISTS code_bindings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
    req_key TEXT NOT NULL DEFAULT '',
    target_path TEXT NOT NULL,
    target_symbol TEXT NOT NULL DEFAULT '',
    binding_kind TEXT NOT NULL DEFAULT 'implements',
    UNIQUE(spec_id, req_key, target_path, target_symbol, binding_kind)
);

CREATE TABLE IF NOT EXISTS pending_ops (
    op_id INTEGER PRIMARY KEY AUTOINCREMENT,
    op_type TEXT NOT NULL,          -- 'new' | 'update' | 'delete' | 'note'
    target_spec_id TEXT,
    target_req_key TEXT,
    payload_json TEXT NOT NULL DEFAULT '{}',
    raw_text TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT 'human', -- 'human' | 'agent'
    status TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'compacted' | 'conflict' | 'rejected'
    conflict_reason TEXT,
    created_at INTEGER NOT NULL,
    compacted_at INTEGER
);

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

CREATE TABLE IF NOT EXISTS consolidation_runs (
    run_id INTEGER PRIMARY KEY AUTOINCREMENT,
    mode TEXT NOT NULL,             -- 'deterministic' | 'llm'
    ops_processed INTEGER NOT NULL DEFAULT 0,
    conflicts_found INTEGER NOT NULL DEFAULT 0,
    started_at INTEGER NOT NULL,
    finished_at INTEGER NOT NULL
);
```

### 4.2 Local Cache DB (`.s3d3/cache.db`, gitignored, `journal_mode = WAL`)

```sql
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

CREATE TABLE IF NOT EXISTS code_anchors (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path TEXT NOT NULL,
    spec_id TEXT NOT NULL,
    req_key TEXT,
    attached_symbol TEXT,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL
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
```

---

## 5. CLI Specification (`s3d3`)

Global flags: `--root <PATH>`, `--json`.  
Exit codes: `0` = ok, `1` = check failure/conflicts, `2` = CLI/config error.

| Command | Behavior |
|---|---|
| `s3d3 init [--git-driver]` | Scaffolds `s3d3.toml`, `s3d3.db`, `.s3d3/cache.db`, `.s3d3/.gitignore`; `--git-driver` writes `.gitattributes` `s3d3.db diff=s3d3` and prints git config hint. |
| `s3d3 tree` | Displays hierarchical spec tree with status, pending op count, and conflict badge. |
| `s3d3 spec add` | Inserts/updates a canonical spec (`--id`, `--title`, `--parent`, `--status`, `--summary`, `--body`). |
| `s3d3 spec show <ID>` | Shows **Merged Read View**: canonical spec + requirements + params + bindings + outgoing/incoming `[[ID]]` links + pending OLTP ops + conflicts. |
| `s3d3 spec req-add <SPEC_ID>` | Upserts a requirement (`--key`, `--text`, `--kind MUST\|SHOULD\|MAY`). |
| `s3d3 spec param-set <SPEC_ID>` | Upserts a typed param (`--name`, `--value`, `--value-type`, `--bind`). |
| `s3d3 spec bind <SPEC_ID>` | Adds a code/test/data binding (`--path`, `--symbol`, `--req`, `--kind`). |
| `s3d3 op submit` | Appends a `new` / `update` / `delete` / `note` operation to `pending_ops` and reports immediate conflicts. |
| `s3d3 op list` | Lists OLTP `pending_ops` filtered by `--status` and/or `--spec`. |
| `s3d3 compact` | Runs deterministic Quiet-Zone compaction (`--spec`, `--cooldown`, `--force`). |
| `s3d3 revisions <SPEC_ID>` | Lists before/after revision audit entries for a spec. |
| `s3d3 rollback <SPEC_ID> <REV_ID>` | Restores a spec snapshot from a prior revision and logs a new revision. |
| `s3d3 search <QUERY> [--limit N]` | FTS5 search across Main specs, requirements, params, and active `pending_ops`. |
| `s3d3 check` | Validates links, parent cycles, statuses, unresolved conflicts, ownership collisions, and missing bound files. |
| `s3d3 git-textconv <DB_PATH>` | Prints deterministic canonical text representation of any `s3d3.db` file. |
| `s3d3 git-diff <REV_A> [REV_B]` | Structural spec diff across commits plus cross-referenced changed bound code files. |

---

## 6. Roadmap

### Milestone 1 — Core Dual-SQLite Engine, OLTP Inbox, Compactor & Git Helpers *(Current)*
- Cargo workspace (`s3d3-core`, `s3d3-cli`), `s3d3.toml`, dual SQLite schemas (`s3d3.db` + `.s3d3/cache.db`).
- Hierarchical spec tree with cycle prevention, inline `[[ID#R2]]` link parser with UTF-8 spans.
- OLTP `pending_ops` inbox, Merged Read View, conflict detection.
- Quiet-Zone deterministic compactor with `revisions` audit trail & `rollback`.
- FTS5 search across Main + pending ops, `check` validator, `git-textconv` and `git-diff`.

### Milestone 2 — `tree-sitter` AST Extraction, Inline `@spec` Anchors & Data Files
- Pluggable extractors for Rust, Python, TypeScript/JS, GDScript, plus `.json`/`.toml`/`.tres` data files.
- Live constant/parameter verification (`matched` / `mismatch` / `missing_symbol`).
- Inline `// @spec ID#R2` anchor indexing attached to nearest AST symbols.
- Reverse `impact` traversal from any edited code file to impacted specs, requirements, and tests.

### Milestone 3 — Full Read/Write/Advise MCP Server & Background Watcher
- `s3d3 mcp` (`stdio` JSON-RPC 2.0 + optional Streamable HTTP): read (tree, merged context, impact, search, git diff), write (submit OLTP op, bind symbol, resolve/ack), advise (conflicts, broken pointers, drift).
- `notify`-based background watcher updating `.s3d3/cache.db`, `activity_log`, and triggering Quiet-Zone compaction.

### Milestone 4 — Optional LLM Semantic Compactor
- Pluggable OpenAI-compatible / Ollama / Gemini client gated behind `compactor.llm_enabled` and `llm_api_key_env`.
- Semantically consolidates free-form `NOTE` ops and overlapping edits into canonical specs with full `revisions` snapshots; flags genuine contradictions as `conflict`.

### Milestone 5 — Local HTTP API & WebUI (`s3d3 serve`)
- Single-binary embedded HTTP API + lightweight WebUI:
  - Collapsible hierarchical **Spec Tree** with pending/conflict badges.
  - **Clickable `[[ID#R2]]` links** jumping directly to target spec/requirement/code symbol.
  - **Multi-tab / split-pane viewer** to inspect two specs side by side.
  - **OLTP Review Queue** for approving/rejecting conflicts and notes.
  - **Git Commit Diff View** showing spec changes alongside bound code changes.
