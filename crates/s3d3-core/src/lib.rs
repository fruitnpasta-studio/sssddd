#![recursion_limit = "256"]

pub mod attachments;
pub mod cache;
pub mod check;
pub mod compact;
pub mod config;
pub mod db;
pub mod drift;
pub mod error;
pub mod extract;
pub mod git;
pub mod graph;
pub mod ideas_graph;
pub mod impact;
pub mod links;
pub mod llm;
pub mod mcp;
pub mod merged;
pub mod model;
pub mod oltp;
pub mod overlap;
pub mod repo;
pub mod sync;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::cache::{rebuild_fts, record_activity, search};
use crate::check::run_check;
use crate::compact::compact_deterministic;
use crate::config::Config;
use crate::db::{open_cache_db, open_spec_db};
use crate::drift::evaluate_drift;
use crate::error::Result;
use crate::git::git_diff;
use crate::impact::analyze_impact;
use crate::llm::{
    compact_with_llm, get_masked_llm_config, summarize_idea_titles, update_llm_config, LlmClient,
    MaskedLlmConfig, ProviderLlmClient, UpdateLlmConfigInput,
};
use crate::merged::{build_tree, get_merged_spec};
use crate::model::{
    AcceptanceCriterion, AttachmentData, AttachmentMeta, AutoTitleReport, BootstrapReport,
    CheckReport, CodeBinding, CompactOptions, CompactReport, ContextPack, CoverageReport,
    DriftReport, GitCommitSummary, GitDiffReport, GraphReport, IdeaEdge, IdeaGraph, ImpactReport,
    MergedSpecView, OpStatus, Param, PendingOp, PriorDecision, Requirement, Revision, SearchHit,
    ShortestPathReport, Spec, SpecSnapshot, SubmitOpRequest, SubmitOpResult, SyncReport, TreeNode,
};
use crate::oltp::{list_ops, resolve_op, submit_op};
use crate::repo::{
    list_revisions, list_specs_by_kind, rollback_spec, upsert_ac, upsert_code_binding,
    upsert_param, upsert_requirement, upsert_spec, UpsertSpecInput,
};
use crate::sync::sync_workspace;

pub struct S3d3Engine {
    pub root: PathBuf,
    pub config: Config,
    pub spec_db: Connection,
    pub cache_db: Connection,
}

impl S3d3Engine {
    /// Initialize a brand-new `sssddd` repository layout at `root`.
    pub fn init(root: &Path, configure_git_driver: bool) -> Result<Self> {
        fs::create_dir_all(root)?;
        let config = Config::default();
        config.save(root)?;

        let cache_dir = root.join(".s3d3");
        fs::create_dir_all(&cache_dir)?;
        let cache_gitignore = cache_dir.join(".gitignore");
        if !cache_gitignore.exists() {
            fs::write(&cache_gitignore, "*\n")?;
        }

        if configure_git_driver {
            let gitattributes = root.join(".gitattributes");
            let line = format!("{} diff=s3d3\n", config.spec_db);
            let existing = fs::read_to_string(&gitattributes).unwrap_or_default();
            if !existing.contains("diff=s3d3") {
                let mut next = existing;
                if !next.is_empty() && !next.ends_with('\n') {
                    next.push('\n');
                }
                next.push_str(&line);
                fs::write(&gitattributes, next)?;
            }
        }

        let spec_db = open_spec_db(&config.spec_db_path(root))?;
        let cache_db = open_cache_db(&config.cache_db_path(root))?;
        rebuild_fts(&spec_db, &cache_db)?;

        Ok(Self {
            root: root.to_path_buf(),
            config,
            spec_db,
            cache_db,
        })
    }

    /// Open an existing `sssddd` workspace at `root`.
    pub fn open(root: &Path) -> Result<Self> {
        let config = Config::load(root)?;
        let spec_db = open_spec_db(&config.spec_db_path(root))?;
        let cache_db = open_cache_db(&config.cache_db_path(root))?;
        Ok(Self {
            root: root.to_path_buf(),
            config,
            spec_db,
            cache_db,
        })
    }

    pub fn tree(&self) -> Result<Vec<TreeNode>> {
        build_tree(&self.spec_db)
    }

    pub fn list_specs_by_kind(&self, kind: &str) -> Result<Vec<Spec>> {
        list_specs_by_kind(&self.spec_db, kind)
    }

    pub fn show_spec(&self, spec_id: &str) -> Result<MergedSpecView> {
        self.sync(false)?;
        get_merged_spec(&self.spec_db, &self.cache_db, spec_id)
    }

    pub fn sync(&self, full: bool) -> Result<SyncReport> {
        sync_workspace(&self.root, &self.config, &self.spec_db, &self.cache_db, full)
    }

    pub fn drift(&self, spec_id: Option<&str>) -> Result<DriftReport> {
        self.sync(false)?;
        evaluate_drift(&self.root, &self.spec_db, &self.cache_db, spec_id)
    }

    pub fn impact(&self, target: &str) -> Result<ImpactReport> {
        self.sync(false)?;
        analyze_impact(&self.spec_db, &self.cache_db, target)
    }

    pub fn add_spec(&self, input: &UpsertSpecInput, actor: &str) -> Result<Spec> {
        let spec = upsert_spec(&self.spec_db, input, actor)?;
        record_activity(&self.cache_db, "spec", &spec.id, actor)?;
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(spec)
    }

    pub fn add_requirement(
        &self,
        spec_id: &str,
        req_key: &str,
        kind: &str,
        text: &str,
        scenarios: &[String],
        actor: &str,
    ) -> Result<Requirement> {
        let req = upsert_requirement(&self.spec_db, spec_id, req_key, kind, text, scenarios, actor)?;
        record_activity(&self.cache_db, "spec", spec_id, actor)?;
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(req)
    }

    pub fn add_ac(
        &self,
        spec_id: &str,
        ac_key: &str,
        checked: bool,
        req_refs: &[String],
        test_binding: Option<&str>,
        text: &str,
        actor: &str,
    ) -> Result<AcceptanceCriterion> {
        let ac = upsert_ac(
            &self.spec_db,
            spec_id,
            ac_key,
            checked,
            req_refs,
            test_binding,
            text,
            actor,
        )?;
        record_activity(&self.cache_db, "spec", spec_id, actor)?;
        Ok(ac)
    }

    pub fn set_param(
        &self,
        spec_id: &str,
        name: &str,
        value: &str,
        value_type: &str,
        bind_target: Option<&str>,
        actor: &str,
    ) -> Result<Param> {
        let p = upsert_param(
            &self.spec_db,
            spec_id,
            name,
            value,
            value_type,
            bind_target,
            actor,
        )?;
        record_activity(&self.cache_db, "spec", spec_id, actor)?;
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(p)
    }

    pub fn bind_code(
        &self,
        spec_id: &str,
        req_key: &str,
        target_path: &str,
        target_symbol: &str,
        binding_kind: &str,
        actor: &str,
    ) -> Result<CodeBinding> {
        let b = upsert_code_binding(
            &self.spec_db,
            spec_id,
            req_key,
            target_path,
            target_symbol,
            binding_kind,
            actor,
        )?;
        record_activity(&self.cache_db, "spec", spec_id, actor)?;
        Ok(b)
    }

    pub fn find_prior_decisions(&self, text: &str, limit: usize) -> Result<Vec<PriorDecision>> {
        crate::overlap::find_prior_decisions(&self.spec_db, text, limit)
    }

    pub fn submit_op(&self, req: &SubmitOpRequest) -> Result<SubmitOpResult> {
        let mut res = submit_op(&self.spec_db, req)?;
        let search_text = extract_op_search_text(req);
        if !search_text.trim().is_empty() {
            res.prior_decisions = self.find_prior_decisions(&search_text, 3)?;
        }
        if let Some(ref sid) = req.target_spec_id {
            record_activity(&self.cache_db, "spec", sid, &format!("op:{}", req.author))?;
        }
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(res)
    }

    pub fn list_ops(
        &self,
        status: Option<OpStatus>,
        spec_id: Option<&str>,
    ) -> Result<Vec<PendingOp>> {
        list_ops(&self.spec_db, status, spec_id)
    }

    pub fn resolve_op(
        &self,
        op_id: i64,
        action: &str,
        note: Option<&str>,
    ) -> Result<Option<PendingOp>> {
        let res = resolve_op(&self.spec_db, op_id, action, note)?;
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(res)
    }

    pub fn compact(&self, opts: &CompactOptions) -> Result<CompactReport> {
        compact_deterministic(
            &self.root,
            &self.spec_db,
            &self.cache_db,
            self.config.compactor.cooldown_secs,
            opts,
        )
    }

    pub fn compact_llm(&self, opts: &CompactOptions) -> Result<CompactReport> {
        let client = ProviderLlmClient::from_workspace(&self.root, &self.config)?;
        compact_with_llm(
            &self.root,
            &self.config,
            &self.spec_db,
            &self.cache_db,
            opts,
            &client,
        )
    }

    pub fn compact_with_client(
        &self,
        opts: &CompactOptions,
        client: &dyn LlmClient,
    ) -> Result<CompactReport> {
        compact_with_llm(
            &self.root,
            &self.config,
            &self.spec_db,
            &self.cache_db,
            opts,
            client,
        )
    }

    pub fn auto_title_ideas(&self, op_ids: Option<&[i64]>) -> Result<AutoTitleReport> {
        let client = ProviderLlmClient::from_workspace(&self.root, &self.config)?;
        summarize_idea_titles(&self.spec_db, &self.cache_db, op_ids, &client)
    }

    pub fn get_llm_config(&self) -> Result<MaskedLlmConfig> {
        get_masked_llm_config(&self.root, &self.config)
    }

    pub fn update_llm_config(&self, input: &UpdateLlmConfigInput) -> Result<MaskedLlmConfig> {
        update_llm_config(&self.root, &self.config, input)
    }

    pub fn auto_title_ideas_with_client(
        &self,
        op_ids: Option<&[i64]>,
        client: &dyn LlmClient,
    ) -> Result<AutoTitleReport> {
        summarize_idea_titles(&self.spec_db, &self.cache_db, op_ids, client)
    }

    pub fn context_pack(
        &self,
        spec_id: &str,
        depth: usize,
        include_drift: bool,
    ) -> Result<ContextPack> {
        self.sync(false)?;
        let primary = get_merged_spec(&self.spec_db, &self.cache_db, spec_id)?;
        let mut seen = BTreeSet::new();
        seen.insert(spec_id.to_string());
        let mut frontier: Vec<String> = Vec::new();
        for l in &primary.outgoing_links {
            if seen.insert(l.dst_spec_id.clone()) {
                frontier.push(l.dst_spec_id.clone());
            }
        }
        for c in &primary.children {
            if seen.insert(c.clone()) {
                frontier.push(c.clone());
            }
        }

        let mut related = Vec::new();
        let mut remaining_depth = depth;
        while remaining_depth > 0 && !frontier.is_empty() {
            let mut next_frontier = Vec::new();
            for rid in frontier {
                let view = get_merged_spec(&self.spec_db, &self.cache_db, &rid)?;
                for l in &view.outgoing_links {
                    if seen.insert(l.dst_spec_id.clone()) {
                        next_frontier.push(l.dst_spec_id.clone());
                    }
                }
                for c in &view.children {
                    if seen.insert(c.clone()) {
                        next_frontier.push(c.clone());
                    }
                }
                related.push(view);
            }
            frontier = next_frontier;
            remaining_depth -= 1;
        }

        let drift = if include_drift {
            Some(evaluate_drift(
                &self.root,
                &self.spec_db,
                &self.cache_db,
                Some(spec_id),
            )?)
        } else {
            None
        };

        let principles = self.list_specs_by_kind("principle")?;

        Ok(ContextPack {
            primary,
            related,
            drift,
            principles,
        })
    }

    pub fn git_log(&self, limit: usize) -> Result<Vec<GitCommitSummary>> {
        crate::git::git_log(&self.root, limit)
    }

    pub fn revisions(&self, spec_id: &str) -> Result<Vec<Revision>> {
        list_revisions(&self.spec_db, spec_id)
    }

    pub fn rollback(&self, spec_id: &str, rev_id: i64) -> Result<Option<SpecSnapshot>> {
        let snap = rollback_spec(&self.spec_db, spec_id, rev_id)?;
        record_activity(&self.cache_db, "spec", spec_id, "rollback")?;
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(snap)
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        search(&self.cache_db, query, limit)
    }

    pub fn check(&self) -> Result<CheckReport> {
        self.sync(false)?;
        run_check(&self.root, &self.config, &self.spec_db, &self.cache_db)
    }

    pub fn git_diff(&self, rev_a: &str, rev_b: Option<&str>) -> Result<GitDiffReport> {
        git_diff(&self.root, &self.config.spec_db, rev_a, rev_b)
    }

    pub fn graph(&self) -> Result<GraphReport> {
        self.sync(false)?;
        crate::graph::analyze_graph(&self.spec_db, &self.cache_db)
    }

    pub fn shortest_path(&self, from: &str, to: &str) -> Result<ShortestPathReport> {
        self.sync(false)?;
        crate::graph::shortest_path(&self.cache_db, from, to)
    }

    pub fn coverage(&self) -> Result<CoverageReport> {
        self.sync(false)?;
        crate::graph::analyze_coverage(&self.spec_db, &self.cache_db)
    }

    pub fn bootstrap(&self, diff_only: bool, apply: bool) -> Result<BootstrapReport> {
        self.sync(false)?;
        crate::graph::bootstrap_specs(&self.spec_db, &self.cache_db, diff_only, apply)
    }

    pub fn install_git_hook(&self) -> Result<PathBuf> {
        crate::graph::install_git_hook(&self.root)
    }

    pub fn idea_graph(&self) -> Result<IdeaGraph> {
        crate::ideas_graph::build_idea_graph(&self.spec_db)
    }

    pub fn ideas_for_spec(&self, spec_id: &str) -> Result<Vec<IdeaEdge>> {
        crate::ideas_graph::ideas_for_spec(&self.spec_db, spec_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn link_idea(
        &self,
        op_id: i64,
        dst_kind: &str,
        dst_id: &str,
        relation: &str,
        confidence: &str,
        confidence_score: f64,
    ) -> Result<IdeaEdge> {
        crate::ideas_graph::record_idea_edge(
            &self.spec_db,
            op_id,
            dst_kind,
            dst_id,
            relation,
            None,
            confidence,
            confidence_score,
        )
    }

    pub fn land_idea(
        &self,
        op_id: i64,
        spec_ids: &[String],
        confidence: &str,
        confidence_score: f64,
    ) -> Result<Vec<IdeaEdge>> {
        let edges = crate::ideas_graph::land_idea(
            &self.spec_db,
            op_id,
            spec_ids,
            confidence,
            confidence_score,
        )?;
        rebuild_fts(&self.spec_db, &self.cache_db)?;
        Ok(edges)
    }

    pub fn store_attachment(
        &self,
        filename: &str,
        mime_type: &str,
        data: &[u8],
    ) -> Result<AttachmentMeta> {
        let max_bytes = self.config.attachments.max_image_bytes();
        crate::attachments::store_attachment(&self.spec_db, filename, mime_type, data, max_bytes)
    }

    pub fn get_attachment(&self, id: &str) -> Result<Option<AttachmentData>> {
        crate::attachments::get_attachment(&self.spec_db, id)
    }

    pub fn attach_to_op(&self, op_id: i64, attachment_ids: &[String]) -> Result<()> {
        for att_id in attachment_ids {
            let clean = att_id.trim();
            if !clean.is_empty() {
                crate::attachments::link_op_attachment(&self.spec_db, op_id, clean)?;
            }
        }
        Ok(())
    }

    pub fn attach_to_spec(&self, spec_id: &str, attachment_ids: &[String]) -> Result<()> {
        for att_id in attachment_ids {
            let clean = att_id.trim();
            if !clean.is_empty() {
                crate::attachments::link_spec_attachment(&self.spec_db, spec_id, clean)?;
            }
        }
        Ok(())
    }

    pub fn list_op_attachments(&self, op_id: i64) -> Result<Vec<AttachmentMeta>> {
        crate::attachments::list_op_attachments(&self.spec_db, op_id)
    }

    pub fn list_spec_attachments(&self, spec_id: &str) -> Result<Vec<AttachmentMeta>> {
        crate::attachments::list_spec_attachments(&self.spec_db, spec_id)
    }

    pub fn list_all_op_attachments(
        &self,
    ) -> Result<std::collections::BTreeMap<i64, Vec<AttachmentMeta>>> {
        crate::attachments::list_all_op_attachments(&self.spec_db)
    }

    pub fn update_max_image_size_mb(&mut self, mb: u64) -> Result<u64> {
        let clamped = mb.clamp(1, 50);
        self.config.attachments.max_image_size_mb = clamped;
        self.config.save(&self.root)?;
        Ok(clamped)
    }
}

fn extract_op_search_text(req: &SubmitOpRequest) -> String {
    let mut parts = Vec::new();
    if !req.raw_text.trim().is_empty() {
        parts.push(req.raw_text.clone());
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&req.payload_json) {
        for key in ["text", "summary", "body", "title"] {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                if !s.trim().is_empty() {
                    parts.push(s.to_string());
                }
            }
        }
    }
    parts.join(" ")
}
