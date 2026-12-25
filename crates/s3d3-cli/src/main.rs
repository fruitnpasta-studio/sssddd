mod daemon;
mod mcp_stdio;
mod serve;
mod watch;
mod workspaces;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use s3d3_core::config::find_project_root;
use s3d3_core::git::render_textconv;
use s3d3_core::model::{
    Author, CompactOptions, MergedSpecView, OpStatus, OpType, ParamDriftStatus, Severity,
    SubmitOpRequest, TreeNode,
};
use s3d3_core::repo::UpsertSpecInput;
use s3d3_core::S3d3Engine;

#[derive(Debug, Parser)]
#[command(
    name = "s3d3",
    version,
    about = "Solid-State Spec-Driven Development Database"
)]
struct Cli {
    /// Repository root containing s3d3.toml (defaults to nearest parent)
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    /// Output machine-readable JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Scaffold s3d3.toml, s3d3.db, and .s3d3/cache.db
    Init {
        /// Also add `s3d3.db diff=s3d3` to .gitattributes
        #[arg(long)]
        git_driver: bool,
    },
    /// Show hierarchical spec tree with pending/conflict badges
    Tree,
    /// Manage canonical specs, requirements, params, and code bindings
    Spec {
        #[command(subcommand)]
        action: SpecAction,
    },
    /// Manage the OLTP pending_ops inbox
    Op {
        #[command(subcommand)]
        action: OpAction,
    },
    /// Deterministically compact quiet-zone pending_ops into Main DB
    Compact {
        /// Restrict compaction to one spec ID
        #[arg(long)]
        spec: Option<String>,
        /// Override quiet-zone cooldown (seconds)
        #[arg(long)]
        cooldown: Option<u64>,
        /// Bypass quiet-zone cooldown check
        #[arg(long)]
        force: bool,
        /// Use configured LLM endpoint to semantically consolidate notes/overlapping ops
        #[arg(long)]
        llm: bool,
    },
    /// Run the full Read/Write/Advise MCP server over stdio JSON-RPC 2.0
    Mcp,
    /// Watch repo files, keep .s3d3/cache.db warm, and optionally auto-compact quiet zones
    Watch {
        /// Automatically compact quiet-zone pending_ops
        #[arg(long)]
        auto_compact: bool,
        /// Use configured LLM endpoint when auto-compacting
        #[arg(long)]
        llm: bool,
        /// Compaction sweep interval in seconds
        #[arg(long, default_value_t = 30)]
        interval: u64,
    },
    /// Run the local HTTP API, Streamable HTTP /mcp endpoint, and embedded WebUI
    Serve {
        /// Port to bind on 127.0.0.1 (default: 55500)
        #[arg(long, default_value_t = workspaces::DEFAULT_PORT)]
        port: u16,
        /// Explicit socket address override (e.g. 127.0.0.1:55500)
        #[arg(long)]
        addr: Option<String>,
        /// Initialize s3d3 in the target directory if s3d3.toml does not exist
        #[arg(long)]
        init: bool,
        /// Also start background file watcher
        #[arg(long)]
        watch: bool,
        /// Enable quiet-zone auto-compaction in the watcher
        #[arg(long)]
        auto_compact: bool,
        /// Use configured LLM endpoint when auto-compacting
        #[arg(long)]
        llm: bool,
    },
    /// Manage the user-level s3d3 background daemon (macOS launchd, Windows Task Scheduler, Linux systemd)
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// List revision audit trail for a spec
    Revisions { spec_id: String },
    /// Roll a spec back to a prior revision snapshot
    Rollback { spec_id: String, rev_id: i64 },
    /// Search Main specs, requirements, params, and active pending ops
    Search {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Validate links, hierarchy cycles, statuses, conflicts, and bindings
    Check,
    /// Incrementally index code/data AST symbols and @spec anchors into .s3d3/cache.db
    Sync {
        /// Wipe cache symbols/anchors and re-index everything from scratch
        #[arg(long)]
        full: bool,
    },
    /// Report live param mismatches, broken symbol bindings, and orphan @spec anchors
    Drift {
        /// Filter drift report to one spec ID
        #[arg(long)]
        spec: Option<String>,
    },
    /// Reverse graph impact analysis for a file path, file::symbol, or spec ID
    Impact { target: String },
    /// Render deterministic text snapshot of an s3d3.db file for git diff textconv
    GitTextconv { db_path: PathBuf },
    /// Diff specs and cross-referenced bound code files between git commits
    GitDiff {
        rev_a: String,
        rev_b: Option<String>,
    },
    /// Analyze cached code dependency graph (communities, god nodes, cycles, surprising connections, shortest path)
    Graph {
        #[arg(long)]
        god_nodes: bool,
        #[arg(long)]
        communities: bool,
        #[arg(long)]
        cycles: bool,
        #[arg(long)]
        surprising: bool,
        #[arg(long, num_args = 2, value_names = ["FROM", "TO"])]
        path: Option<Vec<String>>,
    },
    /// Report code-ahead-of-spec coverage (unspec'd files, communities, spec-crossing edges)
    Coverage {
        /// Exit with non-zero status if any code file is unspec'd
        #[arg(long)]
        strict: bool,
    },
    /// Synthesize INFERRED draft spec proposals from code graph communities/files
    Bootstrap {
        /// Only propose specs for currently unspec'd files
        #[arg(long)]
        diff: bool,
        /// Queue proposals as pending notes into the Ideas List (s3d3.db)
        #[arg(long)]
        apply: bool,
    },
    /// Manage git hooks
    Hook {
        #[command(subcommand)]
        action: HookAction,
    },
}

#[derive(Debug, Subcommand)]
enum HookAction {
    /// Install async non-blocking post-commit hook running `s3d3 sync`
    Install,
}

#[derive(Debug, Subcommand)]
enum DaemonAction {
    /// Install and start the user-level s3d3 background daemon
    Install {
        #[arg(long, default_value_t = workspaces::DEFAULT_PORT)]
        port: u16,
        #[arg(long)]
        watch: bool,
        #[arg(long)]
        auto_compact: bool,
    },
    /// Start the installed daemon
    Start,
    /// Stop the running daemon
    Stop,
    /// Show daemon status
    Status,
    /// Stop and uninstall the daemon
    Uninstall,
}

#[derive(Debug, Subcommand)]
enum SpecAction {
    /// Insert or update a canonical spec, principle, or ADR
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long, default_value = "spec")]
        kind: String,
        #[arg(long, default_value = "draft")]
        status: String,
        #[arg(long, default_value = "")]
        summary: String,
        #[arg(long, default_value = "")]
        body: String,
        #[arg(long, default_value_t = 0)]
        sort_order: i64,
    },
    /// List specs filtered by optional kind (spec, principle, adr)
    List {
        #[arg(long)]
        kind: Option<String>,
    },
    /// Show Merged Read View (canonical spec + active pending_ops + conflicts)
    Show { id: String },
    /// Upsert a requirement on a spec
    ReqAdd {
        spec_id: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        text: String,
        #[arg(long, default_value = "MUST")]
        kind: String,
    },
    /// Upsert a typed parameter on a spec
    ParamSet {
        spec_id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        value: String,
        #[arg(long, default_value = "string")]
        value_type: String,
        #[arg(long)]
        bind: Option<String>,
    },
    /// Attach a code/test/data binding to a spec
    Bind {
        spec_id: String,
        #[arg(long)]
        path: String,
        #[arg(long, default_value = "")]
        symbol: String,
        #[arg(long, default_value = "")]
        req: String,
        #[arg(long, default_value = "implements")]
        kind: String,
    },
}

#[derive(Debug, Subcommand)]
enum OpAction {
    /// Append a new/update/delete/note operation to the OLTP inbox
    Submit {
        #[arg(long = "type")]
        op_type: String,
        #[arg(long)]
        spec: Option<String>,
        #[arg(long)]
        req: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "{}")]
        payload: String,
        #[arg(long, default_value = "")]
        text: String,
        #[arg(long, default_value = "human")]
        author: String,
    },
    /// List OLTP operations
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        spec: Option<String>,
    },
    /// Resolve a pending or conflicting op (reject, retry, or delete)
    Resolve {
        op_id: i64,
        #[arg(long)]
        action: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Show the Ideas Graph (permanent idea nodes and where they landed across specs)
    Graph,
    /// Link an idea op to a spec, requirement, param, or another idea
    Link {
        op_id: i64,
        #[arg(long, default_value = "spec")]
        dst_kind: String,
        #[arg(long)]
        dst_id: String,
        #[arg(long, default_value = "relates_to")]
        relation: String,
        #[arg(long, default_value = "EXTRACTED")]
        confidence: String,
    },
    /// Mark an idea op as landed (compacted) across one or more spec IDs
    Land {
        op_id: i64,
        #[arg(long = "spec", required = true)]
        specs: Vec<String>,
        #[arg(long, default_value = "EXTRACTED")]
        confidence: String,
    },
    /// Generate concise titles for untitled ideas using the configured LLM
    AutoTitle {
        #[arg(long = "op")]
        op_ids: Vec<i64>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn resolve_root(explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    if let Some(r) = explicit {
        return Ok(r);
    }
    let cwd = std::env::current_dir()?;
    Ok(find_project_root(&cwd)?)
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let json = cli.json;

    match cli.command {
        Commands::GitTextconv { db_path } => {
            let text = render_textconv(&db_path)?;
            print!("{text}");
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Init { git_driver } => {
            let root = match cli.root {
                Some(r) => r,
                None => std::env::current_dir()?,
            };
            let engine = S3d3Engine::init(&root, git_driver)?;
            let _ = workspaces::register_workspace(&engine.root);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "root": engine.root,
                        "spec_db": engine.config.spec_db,
                        "cache_db": engine.config.cache_db,
                        "git_driver": git_driver,
                    }))?
                );
            } else {
                println!("Initialized sssddd at {}", engine.root.display());
                println!("  spec_db:  {}", engine.config.spec_db);
                println!("  cache_db: {}", engine.config.cache_db);
                if git_driver {
                    println!("  git:      added `{} diff=s3d3` to .gitattributes", engine.config.spec_db);
                    println!("            run: git config diff.s3d3.textconv \"s3d3 git-textconv\"");
                }
            }
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Mcp => {
            let root = resolve_root(cli.root)?;
            mcp_stdio::run_stdio_mcp(&root)?;
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Watch {
            auto_compact,
            llm,
            interval,
        } => {
            let root = resolve_root(cli.root)?;
            let stop = Arc::new(AtomicBool::new(false));
            watch::run_watch_loop(
                root,
                watch::WatchOptions {
                    auto_compact,
                    use_llm: llm,
                    compact_interval_secs: interval,
                },
                stop,
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Serve {
            port,
            addr,
            init,
            watch,
            auto_compact,
            llm,
        } => {
            let root = if let Some(r) = cli.root {
                r
            } else if let Ok(cwd) = std::env::current_dir() {
                if let Ok(found) = find_project_root(&cwd) {
                    found
                } else if let Some(def) = workspaces::load_registry().default_repo {
                    let p = PathBuf::from(def);
                    if p.is_dir() { p } else { cwd }
                } else {
                    cwd
                }
            } else {
                PathBuf::from(".")
            };
            if init && !root.join("s3d3.toml").is_file() {
                let engine = S3d3Engine::init(&root, false)?;
                let _ = workspaces::register_workspace(&engine.root);
            } else if root.join("s3d3.toml").is_file() {
                let _ = workspaces::register_workspace(&root);
            }
            let bind_addr = addr.unwrap_or_else(|| format!("127.0.0.1:{port}"));
            let watch_opts = if (watch || auto_compact) && root.join("s3d3.toml").is_file() {
                Some(watch::WatchOptions {
                    auto_compact,
                    use_llm: llm,
                    compact_interval_secs: 30,
                })
            } else {
                None
            };
            serve::run_serve(root, &bind_addr, watch_opts)?;
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Daemon { action } => {
            let msg = match action {
                DaemonAction::Install {
                    port,
                    watch,
                    auto_compact,
                } => {
                    let root_opt = cli
                        .root
                        .or_else(|| {
                            std::env::current_dir()
                                .ok()
                                .and_then(|d| find_project_root(&d).ok())
                        });
                    daemon::install(port, watch, auto_compact, root_opt.as_deref())?
                }
                DaemonAction::Start => daemon::start()?,
                DaemonAction::Stop => daemon::stop()?,
                DaemonAction::Status => daemon::status()?,
                DaemonAction::Uninstall => daemon::uninstall()?,
            };
            println!("{msg}");
            return Ok(ExitCode::SUCCESS);
        }
        other => {
            let root = resolve_root(cli.root)?;
            let engine = S3d3Engine::open(&root)?;
            match other {
                Commands::Tree => {
                    let tree = engine.tree()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&tree)?);
                    } else if tree.is_empty() {
                        println!("(no specs yet)");
                    } else {
                        for node in &tree {
                            print_tree_node(node, 0);
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Spec { action } => match action {
                    SpecAction::Add {
                        id,
                        title,
                        parent,
                        kind,
                        status,
                        summary,
                        body,
                        sort_order,
                    } => {
                        let spec = engine.add_spec(
                            &UpsertSpecInput {
                                id,
                                parent_id: parent,
                                spec_kind: kind,
                                title,
                                status,
                                summary,
                                body,
                                sort_order,
                                git_commit_sha: None,
                            },
                            "cli",
                        )?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&spec)?);
                        } else {
                            println!(
                                "Saved {} {} — {} [{}]",
                                spec.spec_kind, spec.id, spec.title, spec.status
                            );
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    SpecAction::List { kind } => {
                        let specs = match kind {
                            Some(ref k) => engine.list_specs_by_kind(k)?,
                            None => s3d3_core::repo::list_specs(&engine.spec_db)?,
                        };
                        if json {
                            println!("{}", serde_json::to_string_pretty(&specs)?);
                        } else if specs.is_empty() {
                            println!("(none)");
                        } else {
                            for s in &specs {
                                println!(
                                    "[{}] {} — {} [{}]{}",
                                    s.spec_kind,
                                    s.id,
                                    s.title,
                                    s.status,
                                    if s.summary.is_empty() {
                                        String::new()
                                    } else {
                                        format!(": {}", s.summary)
                                    }
                                );
                            }
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    SpecAction::Show { id } => {
                        let view = engine.show_spec(&id)?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&view)?);
                        } else {
                            print_merged_view(&id, &view);
                        }
                        if view.conflicts.is_empty() {
                            Ok(ExitCode::SUCCESS)
                        } else {
                            Ok(ExitCode::from(1))
                        }
                    }
                    SpecAction::ReqAdd {
                        spec_id,
                        key,
                        text,
                        kind,
                    } => {
                        let req =
                            engine.add_requirement(&spec_id, &key, &kind, &text, &[], "cli")?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&req)?);
                        } else {
                            println!("Saved requirement {}#{} [{}]", spec_id, req.req_key, req.kind);
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    SpecAction::ParamSet {
                        spec_id,
                        name,
                        value,
                        value_type,
                        bind,
                    } => {
                        let p = engine.set_param(
                            &spec_id,
                            &name,
                            &value,
                            &value_type,
                            bind.as_deref(),
                            "cli",
                        )?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&p)?);
                        } else {
                            println!("Saved param {}#{} = {}", spec_id, p.name, p.expected_value);
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    SpecAction::Bind {
                        spec_id,
                        path,
                        symbol,
                        req,
                        kind,
                    } => {
                        let b = engine.bind_code(&spec_id, &req, &path, &symbol, &kind, "cli")?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&b)?);
                        } else {
                            println!("Bound {} -> {} ({})", spec_id, b.target_path, b.binding_kind);
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                },
                Commands::Op { action } => match action {
                    OpAction::Submit {
                        op_type,
                        spec,
                        req,
                        title,
                        payload,
                        text,
                        author,
                    } => {
                        let req_obj = SubmitOpRequest {
                            op_type: op_type.parse::<OpType>()?,
                            target_spec_id: spec,
                            target_req_key: req,
                            title,
                            payload_json: payload,
                            raw_text: text,
                            author: author.parse::<Author>()?,
                        };
                        let res = engine.submit_op(&req_obj)?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&res)?);
                        } else {
                            println!(
                                "Queued op#{} ({}) -> {}",
                                res.op.op_id,
                                res.op.op_type,
                                res.op.target_spec_id.as_deref().unwrap_or("<none>")
                            );
                            for w in &res.warnings {
                                println!("  warning: {w}");
                            }
                            for c in &res.conflicts {
                                println!("  conflict: {c}");
                            }
                        }
                        if res.conflicts.is_empty() {
                            Ok(ExitCode::SUCCESS)
                        } else {
                            Ok(ExitCode::from(1))
                        }
                    }
                    OpAction::List { status, spec } => {
                        let status_filter = match status {
                            Some(s) => Some(s.parse::<OpStatus>()?),
                            None => None,
                        };
                        let ops = engine.list_ops(status_filter, spec.as_deref())?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&ops)?);
                        } else if ops.is_empty() {
                            println!("(no ops)");
                        } else {
                            for op in &ops {
                                println!(
                                    "op#{} [{} | {} | {}] target={}{}",
                                    op.op_id,
                                    op.status,
                                    op.op_type,
                                    op.author,
                                    op.target_spec_id.as_deref().unwrap_or("<none>"),
                                    op.target_req_key
                                        .as_deref()
                                        .map(|k| format!("#{k}"))
                                        .unwrap_or_default()
                                );
                                if !op.raw_text.is_empty() {
                                    println!("  {}", op.raw_text);
                                }
                                if let Some(ref reason) = op.conflict_reason {
                                    println!("  CONFLICT: {reason}");
                                }
                            }
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    OpAction::Resolve {
                        op_id,
                        action,
                        note,
                    } => {
                        let res = engine.resolve_op(op_id, &action, note.as_deref())?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&res)?);
                        } else {
                            println!("Resolved op#{op_id} with action '{action}'");
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    OpAction::Graph => {
                        let g = engine.idea_graph()?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&g)?);
                        } else {
                            println!(
                                "Ideas Graph: {} node(s), {} edge(s), {} spec(s) traced",
                                g.nodes.len(),
                                g.edges.len(),
                                g.spec_to_ideas.len()
                            );
                            for n in &g.nodes {
                                let landed = if n.landed_specs.is_empty() {
                                    String::new()
                                } else {
                                    format!(" landed=[{}]", n.landed_specs.join(", "))
                                };
                                let rel = if n.related_specs.is_empty() {
                                    String::new()
                                } else {
                                    format!(" rel=[{}]", n.related_specs.join(", "))
                                };
                                let links = if n.linked_ideas.is_empty() {
                                    String::new()
                                } else {
                                    format!(" ideas=[{}]", n.linked_ideas.join(", "))
                                };
                                println!(
                                    "  op#{} [{} | {} | {}]{landed}{rel}{links}",
                                    n.op_id, n.status, n.op_type, n.confidence
                                );
                            }
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    OpAction::Link {
                        op_id,
                        dst_kind,
                        dst_id,
                        relation,
                        confidence,
                    } => {
                        let score = if confidence.eq_ignore_ascii_case("INFERRED") {
                            0.85
                        } else if confidence.eq_ignore_ascii_case("AMBIGUOUS") {
                            0.5
                        } else {
                            1.0
                        };
                        let edge = engine.link_idea(
                            op_id,
                            &dst_kind,
                            &dst_id,
                            &relation,
                            &confidence,
                            score,
                        )?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&edge)?);
                        } else {
                            println!(
                                "Linked op#{} --[{}|{}]--> {} ({})",
                                edge.src_op_id,
                                edge.relation,
                                edge.confidence,
                                edge.dst_id,
                                edge.dst_kind
                            );
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    OpAction::Land {
                        op_id,
                        specs,
                        confidence,
                    } => {
                        let score = if confidence.eq_ignore_ascii_case("INFERRED") {
                            0.85
                        } else {
                            1.0
                        };
                        let edges = engine.land_idea(op_id, &specs, &confidence, score)?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&edges)?);
                        } else {
                            println!(
                                "Landed op#{op_id} on [{}] ({}, {} edge(s))",
                                specs.join(", "),
                                confidence,
                                edges.len()
                            );
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    OpAction::AutoTitle { op_ids } => {
                        let filter = if op_ids.is_empty() {
                            None
                        } else {
                            Some(op_ids.as_slice())
                        };
                        let rep = engine.auto_title_ideas(filter)?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&rep)?);
                        } else {
                            println!(
                                "Auto-title: {} updated, {} skipped",
                                rep.updated_count, rep.skipped_count
                            );
                            for (id, t) in &rep.titles {
                                println!("  op#{id} -> {t}");
                            }
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                },
                Commands::Compact {
                    spec,
                    cooldown,
                    force,
                    llm,
                } => {
                    let opts = CompactOptions {
                        spec_id: spec,
                        cooldown_secs: cooldown,
                        force,
                    };
                    let report = if llm {
                        engine.compact_llm(&opts)?
                    } else {
                        engine.compact(&opts)?
                    };
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        println!(
                            "Compaction run#{} ({}): {} compacted, {} conflict(s), {} note(s) deferred, {} spec(s) skipped",
                            report.run_id,
                            report.mode,
                            report.ops_compacted,
                            report.conflicts_found,
                            report.ops_deferred_notes,
                            report.skipped_specs.len()
                        );
                        for s in &report.skipped_specs {
                            println!("  skipped {}: {}", s.spec_id, s.reason);
                        }
                        for c in &report.conflict_messages {
                            println!("  conflict: {c}");
                        }
                    }
                    if report.conflicts_found == 0 {
                        Ok(ExitCode::SUCCESS)
                    } else {
                        Ok(ExitCode::from(1))
                    }
                }
                Commands::Revisions { spec_id } => {
                    let revs = engine.revisions(&spec_id)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&revs)?);
                    } else if revs.is_empty() {
                        println!("(no revisions for {spec_id})");
                    } else {
                        for r in &revs {
                            println!(
                                "rev#{} [{}] actor={} ops={:?} ts={}",
                                r.rev_id, r.spec_id, r.actor, r.op_ids, r.created_at
                            );
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Rollback { spec_id, rev_id } => {
                    let snap = engine.rollback(&spec_id, rev_id)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&snap)?);
                    } else if snap.is_some() {
                        println!("Rolled back {spec_id} to rev#{rev_id}");
                    } else {
                        println!("Rolled back {spec_id} to rev#{rev_id} (spec deleted)");
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Search { query, limit } => {
                    let hits = engine.search(&query, limit)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&hits)?);
                    } else if hits.is_empty() {
                        println!("(no matches)");
                    } else {
                        for h in &hits {
                            println!(
                                "[{}] {} — {} :: {}",
                                h.entity_kind, h.entity_id, h.title, h.snippet
                            );
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Check => {
                    let report = engine.check()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        println!(
                            "Check {}: {} error(s), {} warning(s)",
                            if report.ok { "PASSED" } else { "FAILED" },
                            report.error_count,
                            report.warning_count
                        );
                        for d in &report.diagnostics {
                            let sev = match d.severity {
                                Severity::Error => "ERROR",
                                Severity::Warning => "WARN",
                                Severity::Info => "INFO",
                            };
                            println!("  [{sev}] {} ({}): {}", d.code, d.entity, d.message);
                        }
                    }
                    if report.ok {
                        Ok(ExitCode::SUCCESS)
                    } else {
                        Ok(ExitCode::from(1))
                    }
                }
                Commands::Sync { full } => {
                    let report = engine.sync(full)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        println!(
                            "Synced {} file(s): {} indexed, {} unchanged, {} removed ({} symbols, {} anchors) in {}ms",
                            report.scanned_files,
                            report.indexed_files,
                            report.unchanged_files,
                            report.removed_files,
                            report.total_symbols,
                            report.total_anchors,
                            report.duration_ms
                        );
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Drift { spec } => {
                    let report = engine.drift(spec.as_deref())?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        println!(
                            "Drift {}: {} param check(s), {} broken binding(s), {} orphan anchor(s)",
                            if report.ok { "CLEAN" } else { "DETECTED" },
                            report.param_checks.len(),
                            report.broken_bindings.len(),
                            report.orphan_anchors.len()
                        );
                        for p in &report.param_checks {
                            if p.status != ParamDriftStatus::Matched
                                && p.status != ParamDriftStatus::Unbound
                            {
                                println!(
                                    "  [PARAM {:?}] {}#{}: expected '{}' vs actual '{}' (line {:?})",
                                    p.status,
                                    p.spec_id,
                                    p.param_name,
                                    p.expected_value,
                                    p.actual_value.as_deref().unwrap_or("<none>"),
                                    p.actual_line
                                );
                                if let Some(ref s) = p.suggestion {
                                    println!("    hint: {s}");
                                }
                            }
                        }
                        for b in &report.broken_bindings {
                            println!(
                                "  [BIND] {} -> {}::{}: {}",
                                b.spec_id, b.target_path, b.target_symbol, b.reason
                            );
                            for s in &b.suggestions {
                                println!("    hint: {s}");
                            }
                        }
                        for a in &report.orphan_anchors {
                            println!(
                                "  [ANCHOR] {}:{} — {}",
                                a.file_path, a.line_start, a.reason
                            );
                        }
                    }
                    if report.ok {
                        Ok(ExitCode::SUCCESS)
                    } else {
                        Ok(ExitCode::from(1))
                    }
                }
                Commands::Impact { target } => {
                    let report = engine.impact(&target)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        println!("Impact for {} ({})", report.target, report.target_kind);
                        if !report.direct_specs.is_empty() {
                            println!("  direct specs: {}", report.direct_specs.join(", "));
                        }
                        if !report.direct_requirements.is_empty() {
                            println!(
                                "  direct requirements: {}",
                                report.direct_requirements.join(", ")
                            );
                        }
                        if !report.downstream_specs.is_empty() {
                            println!(
                                "  downstream specs: {}",
                                report.downstream_specs.join(", ")
                            );
                        }
                        if !report.bound_files.is_empty() {
                            println!("  bound files: {}", report.bound_files.join(", "));
                        }
                        if !report.bound_tests.is_empty() {
                            println!("  tests: {}", report.bound_tests.join(", "));
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::GitDiff { rev_a, rev_b } => {
                    let report = engine.git_diff(&rev_a, rev_b.as_deref())?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        println!("Diff {} -> {}", report.rev_a, report.rev_b);
                        if report.spec_diffs.is_empty() {
                            println!("  (no spec differences)");
                        }
                        for sd in &report.spec_diffs {
                            println!("  [{}] {}", sd.change_kind, sd.spec_id);
                            for fd in &sd.field_diffs {
                                println!("    field {}: {:?} -> {:?}", fd.field, fd.before, fd.after);
                            }
                            for rd in &sd.requirement_diffs {
                                println!("    req {}: {:?} -> {:?}", rd.field, rd.before, rd.after);
                            }
                            for pd in &sd.param_diffs {
                                println!("    param {}: {:?} -> {:?}", pd.field, pd.before, pd.after);
                            }
                            for bd in &sd.binding_diffs {
                                println!("    bind {}: {:?} -> {:?}", bd.field, bd.before, bd.after);
                            }
                            if !sd.changed_bound_files.is_empty() {
                                println!(
                                    "    changed bound files: {}",
                                    sd.changed_bound_files.join(", ")
                                );
                            }
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Graph {
                    god_nodes,
                    communities,
                    cycles,
                    surprising,
                    path,
                } => {
                    if let Some(pair) = path {
                        let rep = engine.shortest_path(&pair[0], &pair[1])?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&rep)?);
                        } else if !rep.found {
                            println!("No path found between {} and {}", rep.from, rep.to);
                        } else {
                            let dir = if rep.directed { "directed" } else { "undirected" };
                            println!("Path ({dir}, {} hop(s)): {}", rep.hops.len(), rep.from);
                            for h in &rep.hops {
                                println!(
                                    "  --[{} {}]--> {} ({})",
                                    h.relation, h.dst_symbol, h.dst_file, h.confidence
                                );
                            }
                        }
                        return Ok(ExitCode::SUCCESS);
                    }
                    let report = engine.graph()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        let show_all = !god_nodes && !communities && !cycles && !surprising;
                        println!(
                            "Graph: {} code file(s), {} resolved edge(s), {} unresolved, {} communities, {} cycle(s)",
                            report.total_files,
                            report.total_resolved_edges,
                            report.total_unresolved_edges,
                            report.communities.len(),
                            report.import_cycles.len()
                        );
                        if show_all || communities {
                            println!("Communities:");
                            for c in &report.communities {
                                println!(
                                    "  #{} {} — {} file(s), cohesion={:.2} (in={}, ext={}) specs=[{}]",
                                    c.id,
                                    c.label,
                                    c.files.len(),
                                    c.cohesion_score,
                                    c.internal_edges,
                                    c.external_edges,
                                    c.bound_specs.join(", ")
                                );
                            }
                        }
                        if show_all || god_nodes {
                            println!("God Nodes (top 10):");
                            for gn in report.god_nodes.iter().take(10) {
                                println!(
                                    "  {} — in={} out={} bet={:.3} score={:.3} comm=#{} specs=[{}]",
                                    gn.file_path,
                                    gn.in_degree,
                                    gn.out_degree,
                                    gn.betweenness,
                                    gn.score,
                                    gn.community_id,
                                    gn.bound_specs.join(", ")
                                );
                            }
                        }
                        if show_all || surprising {
                            println!("Surprising Connections ({}):", report.surprising_connections.len());
                            for sc in report.surprising_connections.iter().take(15) {
                                let bflag = if sc.crosses_spec_boundary {
                                    " [SPEC-BOUNDARY]"
                                } else {
                                    ""
                                };
                                println!(
                                    "  {} (c{}) --[{}]--> {} (c{}){bflag}",
                                    sc.src_file,
                                    sc.src_community,
                                    sc.relation,
                                    sc.dst_file,
                                    sc.dst_community
                                );
                            }
                        }
                        if show_all || cycles {
                            println!("Import Cycles ({}):", report.import_cycles.len());
                            for cy in &report.import_cycles {
                                println!("  cycle: {}", cy.files.join(" <-> "));
                            }
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Coverage { strict } => {
                    let rep = engine.coverage()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&rep)?);
                    } else {
                        println!(
                            "Coverage: {}/{} code file(s) bound ({:.1}%), {} unspec'd, {} spec-crossing edge(s)",
                            rep.bound_files,
                            rep.total_code_files,
                            rep.file_coverage_pct,
                            rep.unspecd_file_count,
                            rep.spec_crossing_edges.len()
                        );
                        if !rep.unspecd_files.is_empty() {
                            println!("Unspec'd files:");
                            for u in &rep.unspecd_files {
                                let coupled = if u.coupled_specs.is_empty() {
                                    String::new()
                                } else {
                                    format!(" coupled=[{}]", u.coupled_specs.join(", "))
                                };
                                println!(
                                    "  - {} (c#{} {}, in={} out={}){coupled}",
                                    u.file_path, u.community_id, u.community_label, u.in_degree, u.out_degree
                                );
                            }
                        }
                        if !rep.spec_crossing_edges.is_empty() {
                            println!("Spec-crossing edges (top 15):");
                            for e in rep.spec_crossing_edges.iter().take(15) {
                                println!(
                                    "  - {} --[{}]--> {} (unspec'd: {}, spec: {})",
                                    e.src_file,
                                    e.relation,
                                    e.dst_file,
                                    e.unspecd_file,
                                    e.spec_ids.join(", ")
                                );
                            }
                        }
                    }
                    if strict && rep.unspecd_file_count > 0 {
                        Ok(ExitCode::from(1))
                    } else {
                        Ok(ExitCode::SUCCESS)
                    }
                }
                Commands::Bootstrap { diff, apply } => {
                    let rep = engine.bootstrap(diff, apply)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&rep)?);
                    } else {
                        println!(
                            "Bootstrap (diff={diff}, apply={apply}): {} proposal(s), {} queued op(s)",
                            rep.proposals.len(),
                            rep.queued_op_ids.len()
                        );
                        for p in &rep.proposals {
                            println!(
                                "  - {} [{} {:.2}] {}",
                                p.proposed_spec_id, p.confidence, p.confidence_score, p.title
                            );
                            println!("      files: {}", p.files.join(", "));
                            if !p.candidate_bindings.is_empty() {
                                println!("      bindings: {}", p.candidate_bindings.join(", "));
                            }
                            if !p.coupled_specs.is_empty() {
                                println!("      coupled: {}", p.coupled_specs.join(", "));
                            }
                        }
                        if !rep.queued_op_ids.is_empty() {
                            println!(
                                "Queued op IDs: {}",
                                rep.queued_op_ids
                                    .iter()
                                    .map(|id| format!("#{id}"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                        }
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Commands::Hook { action } => match action {
                    HookAction::Install => {
                        let path = engine.install_git_hook()?;
                        if json {
                            println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "hook_path": path }))?);
                        } else {
                            println!("Installed async post-commit hook at {}", path.display());
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                },
                Commands::Init { .. }
                | Commands::GitTextconv { .. }
                | Commands::Mcp
                | Commands::Watch { .. }
                | Commands::Serve { .. }
                | Commands::Daemon { .. } => unreachable!(),
            }
        }
    }
}

fn print_tree_node(node: &TreeNode, depth: usize) {
    let indent = "  ".repeat(depth);
    let mut badges = Vec::new();
    if node.pending_op_count > 0 {
        badges.push(format!("{} pending", node.pending_op_count));
    }
    if node.conflict_count > 0 {
        badges.push(format!("{} conflict", node.conflict_count));
    }
    let badge_str = if badges.is_empty() {
        String::new()
    } else {
        format!(" ({})", badges.join(", "))
    };
    println!(
        "{indent}- {} — {} [{}]{badge_str}",
        node.id, node.title, node.status
    );
    for child in &node.children {
        print_tree_node(child, depth + 1);
    }
}

fn print_merged_view(spec_id: &str, view: &MergedSpecView) {
    match view.spec {
        Some(ref s) => {
            println!("{} — {} [{}]", s.id, s.title, s.status);
            if let Some(ref pid) = s.parent_id {
                println!("  parent: {pid}");
            }
            if !s.summary.is_empty() {
                println!("  summary: {}", s.summary);
            }
            if !s.body.is_empty() {
                println!("  body:\n{}", s.body);
            }
        }
        None => {
            println!("{spec_id} [pending / not yet in Main DB]");
        }
    }
    if !view.children.is_empty() {
        println!("  children: {}", view.children.join(", "));
    }
    if !view.requirements.is_empty() {
        println!("  requirements:");
        for (k, r) in &view.requirements {
            println!("    - {k} [{}]: {}", r.kind, r.text);
        }
    }
    if !view.params.is_empty() {
        println!("  params:");
        for (k, p) in &view.params {
            println!("    - {k} ({}) = {}", p.value_type, p.expected_value);
        }
    }
    if !view.code_bindings.is_empty() {
        println!("  bindings:");
        for b in &view.code_bindings {
            let sym = if b.target_symbol.is_empty() {
                String::new()
            } else {
                format!("::{}", b.target_symbol)
            };
            let live = view
                .resolved_bindings
                .iter()
                .find(|rb| {
                    rb.target_path == b.target_path
                        && (rb.target_symbol == b.target_symbol
                            || rb.target_symbol == b.target_symbol.replace("::", "."))
                })
                .map(|rb| format!(" [L{}-L{}]", rb.line_start, rb.line_end))
                .unwrap_or_default();
            println!("    - ({}) {}{sym}{live}", b.binding_kind, b.target_path);
        }
    }
    if !view.code_anchors.is_empty() {
        println!("  anchors:");
        for a in &view.code_anchors {
            let req = a
                .req_key
                .as_deref()
                .map(|k| format!("#{k}"))
                .unwrap_or_default();
            let sym = a
                .attached_symbol
                .as_deref()
                .map(|s| format!(" -> {s}"))
                .unwrap_or_default();
            println!(
                "    - {}:{} ({}{req}){sym}",
                a.file_path, a.line_start, a.spec_id
            );
        }
    }
    if !view.outgoing_links.is_empty() {
        println!("  outgoing links:");
        for l in &view.outgoing_links {
            let anchor = l
                .dst_req_key
                .as_deref()
                .map(|a| format!("#{a}"))
                .unwrap_or_default();
            println!(
                "    -> [[{}{}]] ({} {}..{})",
                l.dst_spec_id, anchor, l.link_type, l.span_start, l.span_end
            );
        }
    }
    if !view.incoming_links.is_empty() {
        println!("  incoming links:");
        for l in &view.incoming_links {
            println!("    <- {}", l.src_spec_id);
        }
    }
    if !view.pending_ops.is_empty() {
        println!("  pending ops ({}):", view.pending_ops.len());
        for op in &view.pending_ops {
            println!(
                "    - op#{} [{} | {}] {}",
                op.op_id, op.status, op.op_type, op.raw_text
            );
        }
    }
    if !view.conflicts.is_empty() {
        println!("  CONFLICTS:");
        for c in &view.conflicts {
            println!("    ! {c}");
        }
    }
}
