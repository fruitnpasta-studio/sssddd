# SolidStateSpecDrivenDevelopmentDatabase

**`sssddd` (`s3d3`) — Stop babysitting scattered spec files. Ship specs at the speed of Rust.**

> **One 15 MB binary. Zero cloud lock-in. 16 MCP tools. Live AST pointers. Instant human control.**

[![Binary](https://img.shields.io/badge/binary-Rust%20%7C%2015%20MB-orange)](#how)
[![MCP](https://img.shields.io/badge/MCP-16%20tools%20%2B%20prompts-blue)](#register-the-mcp-server-zero-config)
[![Offline](https://img.shields.io/badge/mode-Offline--First-brightgreen)](#what)
[![License](https://img.shields.io/badge/license-MITNC--1.1-lightgrey)](LICENSE)

---

## What

**`sssddd` (`s3d3`)** is a lightweight, single-binary **Rust MCP service** that replaces brittle `.xml` / `.md` spec-file sprawl with a **Git-tracked SQLite spec database** and a live **`tree-sitter` code graph**.

Connect it once to your coding agent to stop burning tokens on stale indexes, broken line numbers, and multi-file spec edits — keeping humans in final control while accelerating Spec-Driven Development. *(Want the architecture deep dive? Jump to [Detailed What](#detailed-what).)*

---

## Why

| Benefit / Metric | Traditional File SDD | **`sssddd` (`s3d3`)** |
|---|---|---|
| **Token usage per read** | ✗ Bloated index & doc dumps *(up to 42.8% of reads)* | ✓ **4.2× – 66.4× smaller** *(`416 B` tree · `740 B` context · `62 B` verify)* |
| **Multi-update round-trips** | ✗ Many sequential file edits | ✓ **5× fewer calls** *(1 batched MCP op + inline compact)* |
| **Response / index speed** | ✗ Repeated full-file scans | ✓ **20 ms** full AST index · **2 ms** incremental sync |
| **Disk writes per feature** | ✗ **4 – 6 spec files** rewritten per commit | ✓ **0 `.md`/`.xml` edits** *(1 atomic SQLite transaction)* |
| **Pointer accuracy** | ✗ Hardcoded line numbers rot on refactor | ✓ **Live AST resolution** + param drift detection |
| **Conflict memory** | ✗ Scattered across old docs & PR threads | ✓ **Zero-LLM dated `PRIOR_DECISIONS` guard** + rollback |
| **Brownfield catch-up** | ✗ Manual audits when code moves ahead | ✓ **Automated `coverage` & `bootstrap --diff`** |
| **Agent onboarding** | ✗ Manual `AGENTS.md` / prompt wiring | ✓ **Zero-config MCP** `instructions` + prompts |
| **Visual inspection** | ✗ Raw text files in an editor | ✓ **Embedded WebUI** (Mind Map, Link Graph, Git Diff) |

*(Live measurements update as `sssddd` evolves — see full anonymized data in [Detailed Why](#detailed-why).)*

### Theoretical Scale Estimate: 1,000,000-LOC Codebase

| Metric *(1M-LOC Est.)* | Plain `.md` / `.xml` Specs | **`sssddd` (`s3d3`)** | Estimated Impact |
|---|---|---|---|
| **Spec files on disk** | ~800 – 1,500 files (~6 – 12 MB) | **1 tracked DB (`s3d3.db`)** | **Zero file sprawl** |
| **Per-task orientation** | ~9,000 – 20,000 tokens | **~200 – 500 tokens** | **~20× – 40× fewer tokens** |
| **Spec edits per PR** | 3 – 6 index/link/doc files | **0 `.md`/`.xml` files** | **Zero index merge conflicts** |
| **Spec-sync time per task** | ~15 – 45 s extra LLM turns | **< 1 s** | **Hours saved per sprint** |

> *Theoretical estimates extrapolated from measured `Repo-1` / `Repo-2` / `Repo-3` ratios; actual savings vary by codebase structure and model.*

### Built-In WebUI (`http://127.0.0.1:55500/`)

A sharp, zero-dependency, single-file GUI embedded directly inside the binary:
- **SVG Spec Mind Map** — Unified tree for Specs, Principles, and ADRs with **Markdown + inline images**.
- **Ideas List & 8:2 Link Graph** — Frozen sortable table (`ID desc`), status symbols (`✓` / `✕` / `-><-` / `?`), **clipboard image paste (`⌘I`)**, **LLM Auto-Title**, and multi-level link graph (green compacted, yellow conflict, red rejected-by arrows).
- **Git Spec + Code Diff** — Side-by-side structural spec changes and modified bound files across commits.
- **Multi-Repo Switcher** — Click the repo path chip next to `check OK` to browse folders, init new repos, or open separate repos in independent browser tabs (`/?repo=...`).

---

## How

### Install

**macOS & Linux (`curl`)**
```bash
curl -fsSL https://raw.githubusercontent.com/fruitnpasta-studio/sssddd/main/install.sh | sh
```

**Windows (PowerShell)**
```powershell
irm https://raw.githubusercontent.com/fruitnpasta-studio/sssddd/main/install.ps1 | iex
```

**From Source (Rust)**
```bash
cargo build --release --bin s3d3
```

### Init & Catch Up a Repo

```bash
s3d3 init --git-driver
git config diff.s3d3.textconv "s3d3 git-textconv"
s3d3 hook install              # optional async post-commit sync

s3d3 coverage                  # detect unspec'd code files
s3d3 bootstrap --diff --apply  # queue INFERRED draft specs into Ideas List
```

### Run as a Background Daemon (Default Port `55500`)

```bash
s3d3 daemon install --watch --auto-compact             # macOS launchd / Windows Task Scheduler / Linux systemd
s3d3 daemon install --port 45500 --watch --auto-compact # custom port
s3d3 daemon status | stop | start | uninstall
```

### Run Without Daemon & Custom Port

```bash
s3d3 serve --watch --auto-compact            # default port 55500
s3d3 serve --port 45500 --watch              # custom port
s3d3 serve --addr 127.0.0.1:45500 --init     # explicit address + auto-init
```

> *If your OS assigns port `55500` to an ephemeral outbound connection, pass `--port 45500` or `--port 35500`.*

### Run Without WebUI (Headless / CLI / Stdio MCP)

```bash
s3d3 mcp                       # stdio MCP only (no HTTP port, no WebUI)
s3d3 watch --auto-compact      # watcher & compactor only
s3d3 check && s3d3 drift       # CI / local verification
s3d3 graph --god-nodes --communities --cycles
```

### Register the MCP Server (Zero-Config)

**Streamable HTTP (running daemon):**
```json
{ "mcpServers": { "s3d3": { "url": "http://127.0.0.1:55500/mcp" } } }
```

**Stdio (headless, no daemon):**
```json
{ "mcpServers": { "s3d3": { "command": "s3d3", "args": ["mcp", "--root", "/path/to/your/repo"] } } }
```

---

## License & Attributions

- **License:** **MIT + No Capture License (`MITNC-1.1`)** — `SPDX-License-Identifier: LicenseRef-MITNC-1.1`. See [LICENSE](LICENSE). *(Source-available license; not OSI Open Source.)*
- **Font:** **Atkinson Hyperlegible Mono** — Copyright (c) Braille Institute, **SIL Open Font License (OFL) Version 1.1**.

---

## You Look Like You Want to Read More (or You're an Agent)

### Detailed What

`s3d3` turns Spec-Driven Development into a database operation:

- **Durable Spec Tree (`s3d3.db`)** — Tracked right inside Git (SQLite `DELETE` mode, **zero `-wal`/`-shm` sidecars**) with readable `git diff` via `s3d3 git-textconv`. Stores hierarchical specs, requirements, typed parameters, Principles, ADRs, inline `[[ID#R2]]` links, and deduplicated image attachments.
- **Live Pointer Graph (`.s3d3/cache.db`)** — Gitignored, rebuildable in milliseconds. Uses `tree-sitter` (Rust, Python, TypeScript/JS/TSX, GDScript) plus `.json`/`.toml`/`.tres` extractors to dynamically resolve symbol bindings, parameters, and directed dependency edges (`imports`, `calls`, `extends`, `implements`).
- **Ideas Hypergraph (`pending_ops` + `idea_edges`)** — Every human request or screenshot lands cleanly in an LSM-style **Ideas List** before compacting into canonical specs. One idea can land across multiple specs with permanent `landed_on`, `conflicts_with`, and `rejected_by` lineage — never lost, never overwritten.
- **Zero-Config MCP Self-Onboarding** — Connect `s3d3` to any coding agent once. Its `initialize.instructions`, action-triggered tool descriptions, and built-in MCP prompts (`sdd-session`, `sdd-capture-idea`, `sdd-catchup`) teach your agent to follow Spec-Driven Development automatically — no manual `AGENTS.md` setup required for end users.
- **Offline-First, Optional Multi-Provider LLM** — Deterministic compaction, prior-decision conflict detection, code-ahead-of-spec coverage, and brownfield bootstrap run **100% locally with zero API key**. Want semantic merging or auto-titled ideas? Plug in your API key for **OpenAI, Gemini, Claude, AWS Bedrock, or Azure OpenAI** (stored locally in gitignored `.s3d3/secrets.json`, mode `0600`).

### Detailed Why

#### Anonymized Repository Measurements (`Repo-1`, `Repo-2`, `Repo-3`)

| Repository | Approach | Spec Footprint | Session Length | Spec Reads | Spec Edits |
|---|---|---|---|---|---|
| **`Repo-1`** *(A)* | Plain `.md` files | **124 files · 904 KB** *(index 29 KB, overview 21 KB)* | 544 turns | **47 / 130 (36.2%)** · **128.5 KB (42.8% of read chars)** | **25 / 134 (18.7%)** |
| **`Repo-1`** *(B)* | Plain `.md` files | same | 159 turns | **6 / 26 (23.1%)** · 15.8 KB | **10 / 28 (35.7%)** |
| **`Repo-2`** | Plain `.md` files | **67 files · 490 KB** *(rules 15 KB+)* | 4,583 turns | **262 / 2,131 (12.3%)** · **627 KB (~157k tokens)** | **280 / 1,033 (27.1%)** |
| **`Repo-3`** *(`sssddd`)* | **`s3d3` SQLite + AST** | **1 file (`s3d3.db`)** · **0 `.md`/`.xml` specs** | Live dogfooding | **`416 B` tree · `740 B` context · `62 B` verify** | **1 batched call · 0 index edits** |

In `Repo-1`, one typical feature commit touched **13 files — 6 of which were spec files** just to keep indexes, architecture overviews, cross-links, and task checklists synchronized.

#### Measured MCP Payload Reductions (`Repo-3`)

| MCP Tool | Before (Pretty JSON) | After (Compact Default) | Reduction |
|---|---:|---:|---|
| **`s3d3_tree`** | `1,732 B` | **`416 B`** | **4.2× smaller** (−76.0%) |
| **`s3d3_context`** *(single spec)* | `14,395 B` | **`740 B`** | **19.5× smaller** (−94.9%) |
| **`s3d3_verify`** *(clean repo)* | `4,118 B` | **`62 B`** | **66.4× smaller** (−98.5%) |
| **Multi-op write (`s3d3_submit_op`)** | 5 calls / 2 turns | **1 call / 1 turn** (`ops[]` + `compact: true`) | **5× fewer calls** |

#### Live Conflict-Guard & Brownfield Catch-Up Results

- **Zero-LLM Prior-Decision Guard:** Asking *"why don't I see the left panel?"* with no LLM key configured surfaced **`S3D3-WEBUI#R6` (`2026-12-19`, `rev#37`)**; the agent stopped before editing, cited the exact date and spec ID, and asked for confirmation instead of silently reverting history.
- **Brownfield Catch-Up Experiment:** Implementing a full module (`ideas_graph.rs`) *without* updating specs (simulating a non-SDD teammate) was automatically detected:
  - `s3d3 drift` flagged `[PARAM Mismatch] S3D3-CORE#SCHEMA_VERSION: expected '2' vs actual '3'` (exact file & line).
  - `s3d3 coverage` flagged `ideas_graph.rs` (`in=5 out=6`) and its 4 coupled specs.
  - `s3d3 bootstrap --diff --apply` queued an `INFERRED` draft spec with candidate symbol bindings into the Ideas List.
  - `s3d3 graph` mapped **30 code files, 625 resolved edges, 4 modularity communities, and 1 import cycle**.
- **Honest limitation:** `s3d3 coverage` currently checks at the **file level**, so new functions added inside already-bound files are not flagged individually yet (symbol-level diff coverage is planned).
