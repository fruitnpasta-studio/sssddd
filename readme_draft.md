# `sssddd` (`s3d3`) — Solid-State Spec-Driven Development Database *(README Draft)*

> **A single-binary Rust spec database, `tree-sitter` pointer graph, MCP server, and embedded WebUI that keeps human intent, specs, and code permanently synchronized.**

---

## Why `sssddd` Exists (Empirical Evidence from Plain-File SDD)

Before building `s3d3`, we measured real AI-assisted coding sessions on two active **plain-Markdown spec-driven** Godot projects (`sorted` and `need-no-speak`):

| Project | Spec Footprint | Session Length | Spec Reads | Spec Edits |
|---|---|---|---|---|
| **`sorted`** (plain MD) | **124 files, 904 KB** (`README.md` 29 KB, `overview.md` 21 KB) | 544 turns (`c6b19c3e`) | **47 / 130 (36.2%)** · **128.5 KB (42.8% of read chars)** | **25 / 134 (18.7%)** |
| **`sorted`** (plain MD) | same | 159 turns (`f336b56e`) | **6 / 26 (23.1%)** · 15.8 KB | **10 / 28 (35.7%)** |
| **`need-no-speak`** (plain MD) | **67 files, 490 KB** (`global-rules.md` 15 KB, etc.) | 4,583 turns (`05be8fb6`) | **262 / 2,131 (12.3%)** · **627 KB (~157k tokens)** | **280 / 1,033 (27.1%)** |

A single typical feature commit in `sorted` (`d25d361`, *"The crowd speaks out"*) modified **13 files — 6 of which were spec files** (`specs/README.md`, `specs/architecture/overview.md`, `019-waiting-crowd/{spec,design,tasks}.md`, `023-sound-and-music/design.md`) just to keep indexes, cross-links, and task checklists in sync.

**Two core pain points of plain-file SDD:**
1. **Fragile cross-file pointers:** Specs point to other specs and code line numbers, which drift constantly as code evolves.
2. **Append-only chaos:** Revisiting the same feature across sessions scatters conflicting requirements across multiple files.

---

## Measured MCP Token Efficiency (Dogfooding `s3d3` on Itself)

During dogfooding, we measured the exact byte size of `s3d3`'s own MCP responses and replaced verbose pretty-printed JSON with **deduplicated, token-minimal compact text** (with `verbose: true` still available for raw JSON):

| MCP Tool | Before (Pretty JSON) | After (Compact Default) | Reduction |
|---|---:|---:|---|
| **`s3d3_tree`** (7 specs) | `1,732 B` | **`416 B`** | **4.2× smaller** (−76.0%) |
| **`s3d3_context("S3D3-CORE")`** | `14,395 B` *(overflowed)* | **`740 B`** | **19.5× smaller** (−94.9%) |
| **`s3d3_verify`** *(clean repo)* | `4,118 B` | **`62 B`** | **66.4× smaller** (−98.5%) |
| **Multi-op write (`s3d3_submit_op`)** | 5 calls / 2 turns | **1 call / 1 turn** (`ops[]` + `compact: true`) | **5× fewer calls** |

### Live Performance Snapshot (this repo)
- **Full AST index (`s3d3 sync --full`):** 31 Rust files / **317 symbols** indexed in **20 ms**.
- **Verification (`s3d3_verify`):** `OK | errors=0 warnings=0 params_matched=1 bindings_resolved=12`.
- **Single-feature spec update:** **0 Markdown files edited** (vs. 4–6 `.md` files in `sorted`).

### Live Conflict-Guard Test (Zero LLM Key in `s3d3`)
During dogfooding, we tested the offline dated prior-decision guard live:
- **User asked:** *"why in the principles, i don't see the spec left panel"*
- **`s3d3` surfaced:** **`S3D3-WEBUI#R6` (`2026-12-19`, `rev#37`)** — *"Show the left Mind Map panel and divider exclusively in single-pane Specs view; hide both and give full width in Ideas List, Git Diff, and Split View."*
- **Agent response (no code edited):** Cited the exact date and spec ID (`S3D3-WEBUI#R6`, `2026-12-19`) and asked for confirmation before bringing it back — distinguishing an **unaware conflict** (*"why is X missing?"*) from an **intentional reversal** (*"can I bring back X?"*), all with zero LLM API key configured in `s3d3`.

---

## Architecture Overview

1. **Dual-SQLite Split**
   - **`s3d3.db`** *(single durable file, tracked in Git, `journal_mode = DELETE` — no `-wal`/`-shm` sidecars)*: canonical hierarchical spec tree, requirements, typed params, `[[ID#R2]]` links, code bindings, **Ideas List (`pending_ops`)**, `revisions`, and `consolidation_runs`.
   - **`.s3d3/cache.db`** *(gitignored, `journal_mode = WAL`, rebuildable anytime)*: `tree-sitter` AST symbols (Rust, Python, TypeScript/JS/TSX, GDScript), data keys (`.json`, `.toml`, Godot `.tres`), inline `// @spec` anchors, Quiet-Zone `activity_log`, and FTS5 search index.
2. **LSM-Style Workflow (`Ideas List → Quiet-Zone Compactor → Main DB`)**
   - Humans drop raw ideas via **`+ Drop Idea ⌘I`** (no mandatory Spec ID, live FTS5 spec suggestions, collapsible Advanced fields).
   - **Deterministic mode (offline, no API key):** compacts structured ops atomically with full `revisions` & rollback, flags conflicts instead of overwriting.
   - **Optional LLM mode (OpenAI-compatible / Ollama):** semantically merges free-form notes and **auto-routes untargeted ideas** using FTS5 candidates + the spec tree outline.
3. **Full Read / Write / Advise MCP Server (11 Tools)**
   - Both **`stdio`** (`s3d3 mcp`) and **Streamable HTTP** (`/mcp` inside `s3d3 serve`).
   - Tools: `s3d3_tree`, `s3d3_context`, `s3d3_impact`, `s3d3_search`, `s3d3_git_diff`, `s3d3_submit_op` (single or batched + inline compact), `s3d3_list_ops`, `s3d3_bind`, `s3d3_resolve_op`, `s3d3_verify`, `s3d3_compact`.
4. **Embedded WebUI (`s3d3 serve --watch --auto-compact`)**
   - Zero-margin, zero-padding, sharp-corner IDE layout: collapsible **Spec Tree**, clickable `[[ID#R2]]` jumps, **multi-tab Split View**, inline **Code Viewer** modal, **Ideas List** with live pending count, and **Git Diff** view comparing specs + bound code files across commits.

---

## Quickstart

```bash
# Build release binary
cargo build --release --bin s3d3

# Initialize in a repository (with readable git diff driver for s3d3.db)
./target/release/s3d3 init --git-driver
git config diff.s3d3.textconv "s3d3 git-textconv"

# Start WebUI + file watcher + Streamable HTTP /mcp (default port: 55500)
./target/release/s3d3 serve --watch --auto-compact
# WebUI: http://127.0.0.1:55500/
# MCP:   http://127.0.0.1:55500/mcp

# Or install as a user-level background daemon (macOS launchd / Windows Task Scheduler / Linux systemd)
./target/release/s3d3 daemon install --watch --auto-compact
```

---

## Third-Party Attributions
- **Atkinson Hyperlegible Mono** — Copyright (c) Braille Institute, licensed under the **SIL Open Font License (OFL) Version 1.1**. Free for personal and commercial use with attribution (font files may not be sold standalone).

---

## Append Log (Dogfooding Findings & Evidence)
- **2026-12-19:** Initial empirical comparison against `sorted` (124 MD files, 904 KB) and `need-no-speak` (67 MD files, 490 KB).
- **2026-12-19:** Added `s3d3_list_ops` after discovering untargeted human ideas dropped in the WebUI weren't visible via MCP alone.
- **2026-12-19:** Replaced `+ New Spec` with streamlined `+ Drop Idea ⌘I` + live FTS5 suggestions + LLM untargeted idea auto-routing.
- **2026-12-19:** Switched MCP responses to compact deduplicated text + batched `s3d3_submit_op(ops[], compact: true)`, shrinking `s3d3_context` **19.5×** and `s3d3_verify` **66.4×**.
- **2026-12-19:** Upgraded the left Specs panel to a pure-SVG interactive **Mind Map** (pan, zoom, collapse, status bars, zero external icons) paired with a slim draggable divider featuring `<-`, `>|<`, `->` snap buttons and a `::` gripper (`S3D3-WEBUI#R4`).
- **2026-12-19:** Set **Atkinson Hyperlegible Mono** (SIL OFL 1.1) as default WebUI font and added upper-right **`☰`** Options menu with persisted Font selection and Dark / Light / Auto themes across all panels and the Mind Map (`S3D3-WEBUI#R5`).
- **2026-12-19:** Added offline, zero-LLM-key **dated prior-decision overlap detection** (`overlap.rs`, `S3D3-OLTP#R2`, `S3D3-MCP#R4`, `S3D3-WEBUI#R7`) surfacing active and removed requirements with exact `YYYY-MM-DD` date + `rev#` on MCP, WebUI (`+ Drop Idea ⌘I`), and `/api/overlaps`, paired with `AGENTS.md` rule #5 distinguishing unaware conflicts from intentional reversals.
- **2026-12-19:** Added first-class **Principles & ADRs** (`spec_kind = 'spec' | 'principle' | 'adr'`, schema v2 with v1 read-only compatibility), auto-injected into `s3d3_context`, tagged `[PRINCIPLE]`/`[ADR]` in `PRIOR_DECISIONS`, exposed in a dedicated **Principles** WebUI tab, seeded `P1`–`P4` & `ADR-001`–`ADR-006`, and archived `spec.md` to `archive/spec.md`.
- **2026-12-19:** **Live zero-LLM conflict-guard test passed:** asking *"why in the principles, i don't see the spec left panel"* caused the agent to stop before editing, cite **`S3D3-WEBUI#R6` (`2026-12-19`, `rev#37`)**, and ask for confirmation instead of silently reverting the prior decision.
- **2026-12-19:** Unified **Principles** (`S3D3-PRINCIPLES` → `P1`–`P4`) and **ADRs** (`S3D3-ADR` → `ADR-001`–`ADR-006`) directly inside the **`Specs` Mind Map** (`S3D3-WEBUI#R8`), removing the separate top tab so every spec, principle, and ADR shares the same tree, tabs, and Split View.

---

## SDD vs. Brownfield Catch-Up Experiment (Track B & Track A)

Inspired by `Graphify-Labs/graphify`, we implemented **two complementary tracks** in pure Rust with **zero new external crates** (`15 MB` single static binary):
- **Track B (`S3D3-GRAPH`, `ADR-007`) — Built WITH `s3d3` SDD:** Recorded `S3D3-GRAPH` (`R1`–`R6`) and `ADR-007` first, then built cache-side `code_edges` extraction (Rust/Python/TS/JS/GDScript with builtin filtering & same-language resolution), shrink-guard, Louvain-style community detection (`cohesion_score ∈ [0.0, 1.0]`), directed `god_nodes` (degree + Brandes betweenness), `surprising_connections`, Tarjan `import_cycles`, BFS `shortest_path`, `s3d3 coverage`, `s3d3 bootstrap [--diff] [--apply]`, async `post-commit` hook (`s3d3 hook install`), and `token_budget` on `s3d3_context`.
- **Track A (`S3D3-IDEAS`, `ADR-008`) — Built WITHOUT Updating `s3d3.db` (Simulated Non-SDD Engineer):** Deliberately skipped all spec/op/binding updates while implementing schema v3 (`idea_edges`, `confidence`/`confidence_score` with v1/v2 read-only compatibility), `crates/s3d3-core/src/ideas_graph.rs`, automatic `landed_on` provenance recording on compaction, multi-spec `op land`, MCP (`s3d3_idea_graph`, `s3d3_link_idea`), HTTP (`/api/ideas/graph`, `/api/ops/:id/link`, `/api/ops/:id/land`), and WebUI Mind Map idea highlighting + `Idea Provenance` cards.

### What `s3d3` Caught Automatically on the Unspec'd Track A Code
Running `s3d3 sync`, `drift`, `coverage`, and `bootstrap --diff --apply` against the codebase while `s3d3.db` was still frozen at Track B:

| Signal | Automated Detection Result |
|---|---|
| **Param drift (`s3d3 drift`)** | Caught `[PARAM Mismatch] S3D3-CORE#SCHEMA_VERSION: expected '2' vs actual '3' (db/mod.rs:12)` |
| **New file (`s3d3 coverage`)** | Flagged `crates/s3d3-core/src/ideas_graph.rs` (`in=5 out=6`), coupled to `[S3D3-CORE, S3D3-LLM, S3D3-MCP, S3D3-OLTP]` |
| **Draft proposal (`s3d3 bootstrap --diff --apply`)** | Synthesized `op#40` (`AUTO-IDEAS-GRAPH`, `[INFERRED 0.80]`) with candidate bindings (`record_idea_edge`, `record_idea_landing`, `land_idea`, `extract_explicit_idea_links`) and coupled specs |
| **Graph analytics (`s3d3 graph`)** | Indexed **30 code files, 625 resolved edges, 4 communities, 1 import cycle**; pinpointed `lib.rs` (score `1.000`, bet `0.253`), `model.rs` (`in=24`), `error.rs` (`in=21`), `repo.rs` (`in=16`) as top hubs |
| **Reconciliation (`s3d3 op land`)** | Landed `op#40` across `[ADR-008, S3D3-CORE, S3D3-IDEAS]`, bound `S3D3-IDEAS` symbols, updated `SCHEMA_VERSION = 3`, triaged 15 pre-existing helper proposals (`#31`–`#39`, `#41`–`#46`) → **`Check PASSED (0e/0w)`**, **`Drift CLEAN`**, **48.4% → 51.6%** file coverage (**16/31** code files bound) |

### Honest Limitation Observed
- `s3d3 coverage` currently operates at the **file level**, so new functions added inside already-bound files (`oltp.rs`, `compact.rs`, `llm.rs`, `mcp.rs`, `serve.rs`, `webui/index.html`) were **not** flagged individually — only the brand-new file (`ideas_graph.rs`) and typed param drift (`SCHEMA_VERSION`) were caught. Symbol-level diff coverage (comparing newly added public symbols against bound symbols) is a clear next improvement.

### Verification Snapshot (Post Track A + B)
- **Automated tests:** **19/19 passed** (`integration_test`, `milestone2_test`, `milestone3_4_5_test`, `milestone6_track_b_test`, `milestone6_track_a_test`), **0 warnings**.
- **MCP surface:** **16 tools** (`+s3d3_coverage`, `+s3d3_graph`, `+s3d3_bootstrap`, `+s3d3_idea_graph`, `+s3d3_link_idea`).
- **Release binary:** `target/release/s3d3` (**15 MB**, zero new external crates).
- **2026-12-25:** Added **zero-config MCP self-onboarding** (`S3D3-MCP#R6`): `initialize.result.instructions`, `capabilities.prompts` (`prompts/list` & `prompts/get` with `sdd-session`, `sdd-capture-idea`, `sdd-catchup`), and trigger-rich tool descriptions so any connected coding agent follows SDD automatically without requiring end users to edit `AGENTS.md`.

---

## Planned Distribution, Daemon & Multi-Repo Architecture *(Best-Practice Notes)*

1. **GitHub Releases + `curl | sh` Installer**
   - Publish cross-platform release binaries via GitHub Actions alongside a `SHA256SUMS.txt` manifest.
   - `install.sh` verifies SHA-256 checksums and installs into `~/.local/bin/s3d3` (no `sudo` required); pair with a Homebrew tap optionally later.
2. **User-Level Background Daemon & Default Port**
   - Manage as a local service via `s3d3 daemon install|start|stop|status|uninstall` (macOS `launchd` LaunchAgent plist / Linux `systemd --user` unit) plus `s3d3 serve --port <N>`.
   - **Port caveat:** `55500` sits in the IANA/OS ephemeral range (`49152–65535`) and can occasionally collide with temporary outbound connections. Prefer a registered user port (`1024–49151`, e.g. `35500` or `45500`) as the default while still allowing `--port 55500`.
3. **Multi-Repo Switching & URL-Scoped Browser Tabs**
   - Keep `s3d3 init` as the per-repo command and auto-register initialized repos in `~/.s3d3/workspaces.json`.
   - Scope each browser tab independently via the URL (`http://127.0.0.1:<port>/?repo=/path/to/repo`) and pass `?repo=...` on `/api/*` and `/mcp` calls so multiple tabs can view different repos side by side and survive refreshes/bookmarks.
   - **Why not a native browser `<input type="file">` dialog?** Browsers intentionally hide real OS filesystem paths (`C:\fakepath\...` / opaque handles) for security, so they cannot pass a repo path to a local daemon.
   - **Best-practice UI:** Display the current repo path chip next to `check OK`; clicking it opens a server-backed **Workspace Switcher & Folder Browser** modal showing:
     - Registered/recent repos (1-click **Switch** + **Open in New Tab**)
     - Server-side folder browser (`GET /api/fs/list?dir=...`) highlighting existing `s3d3.toml`/`s3d3.db` repos with an **`Init s3d3 here`** button for new repos
     - Direct path input (works across all browsers, OSes, and SSH port-forwarding)
4. **Local Daemon Security**
   - Bind strictly to `127.0.0.1`.
   - Validate `Host` and `Origin` headers to block DNS-rebinding and cross-site requests from untrusted browser tabs once the daemon can access multiple local directories.
