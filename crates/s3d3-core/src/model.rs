use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Result, S3d3Error};

fn default_spec_kind() -> String {
    "spec".to_string()
}

fn default_confidence() -> String {
    "EXTRACTED".to_string()
}

fn default_confidence_score() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Spec {
    pub id: String,
    pub parent_id: Option<String>,
    #[serde(default = "default_spec_kind")]
    pub spec_kind: String,
    pub title: String,
    pub status: String,
    pub summary: String,
    pub body: String,
    pub sort_order: i64,
    pub content_hash: String,
    pub git_commit_sha: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Requirement {
    pub id: i64,
    pub spec_id: String,
    pub req_key: String,
    pub kind: String,
    pub text: String,
    pub scenarios: Vec<String>,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcceptanceCriterion {
    pub id: i64,
    pub spec_id: String,
    pub ac_key: String,
    pub checked: bool,
    pub req_refs: Vec<String>,
    pub test_binding: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Param {
    pub id: i64,
    pub spec_id: String,
    pub name: String,
    pub expected_value: String,
    pub value_type: String,
    pub bind_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecLink {
    pub id: i64,
    pub src_spec_id: String,
    pub src_req_key: Option<String>,
    pub dst_spec_id: String,
    pub dst_req_key: Option<String>,
    pub link_type: String,
    pub span_start: usize,
    pub span_end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CodeBinding {
    pub id: i64,
    pub spec_id: String,
    pub req_key: String,
    pub target_path: String,
    pub target_symbol: String,
    pub binding_kind: String,
    #[serde(default = "default_confidence")]
    pub confidence: String,
    #[serde(default = "default_confidence_score")]
    pub confidence_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpecSnapshot {
    pub spec: Spec,
    pub requirements: BTreeMap<String, Requirement>,
    pub acceptance_criteria: BTreeMap<String, AcceptanceCriterion>,
    pub params: BTreeMap<String, Param>,
    pub code_bindings: Vec<CodeBinding>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OpType {
    New,
    Update,
    Delete,
    Note,
}

impl fmt::Display for OpType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            OpType::New => "new",
            OpType::Update => "update",
            OpType::Delete => "delete",
            OpType::Note => "note",
        };
        f.write_str(s)
    }
}

impl FromStr for OpType {
    type Err = S3d3Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "new" => Ok(OpType::New),
            "update" => Ok(OpType::Update),
            "delete" => Ok(OpType::Delete),
            "note" => Ok(OpType::Note),
            other => Err(S3d3Error::InvalidInput(format!(
                "invalid op_type '{other}' (expected: new, update, delete, note)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OpStatus {
    Pending,
    Compacted,
    Conflict,
    Rejected,
}

impl fmt::Display for OpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            OpStatus::Pending => "pending",
            OpStatus::Compacted => "compacted",
            OpStatus::Conflict => "conflict",
            OpStatus::Rejected => "rejected",
        };
        f.write_str(s)
    }
}

impl FromStr for OpStatus {
    type Err = S3d3Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(OpStatus::Pending),
            "compacted" => Ok(OpStatus::Compacted),
            "conflict" => Ok(OpStatus::Conflict),
            "rejected" => Ok(OpStatus::Rejected),
            other => Err(S3d3Error::InvalidInput(format!(
                "invalid op_status '{other}' (expected: pending, compacted, conflict, rejected)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Author {
    Human,
    Agent,
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Author::Human => "human",
            Author::Agent => "agent",
        };
        f.write_str(s)
    }
}

impl FromStr for Author {
    type Err = S3d3Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "human" => Ok(Author::Human),
            "agent" => Ok(Author::Agent),
            other => Err(S3d3Error::InvalidInput(format!(
                "invalid author '{other}' (expected: human, agent)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingOp {
    pub op_id: i64,
    pub op_type: OpType,
    pub target_spec_id: Option<String>,
    pub target_req_key: Option<String>,
    #[serde(default)]
    pub title: String,
    pub payload_json: String,
    pub raw_text: String,
    pub author: Author,
    pub status: OpStatus,
    pub conflict_reason: Option<String>,
    #[serde(default = "default_confidence")]
    pub confidence: String,
    #[serde(default = "default_confidence_score")]
    pub confidence_score: f64,
    pub created_at: i64,
    pub compacted_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitOpRequest {
    pub op_type: OpType,
    pub target_spec_id: Option<String>,
    pub target_req_key: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub payload_json: String,
    pub raw_text: String,
    pub author: Author,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PriorDecision {
    pub spec_id: String,
    pub req_key: Option<String>,
    pub rev_id: Option<i64>,
    pub decided_at: i64,
    pub decided_date: String,
    pub kind: String, // "active_req" | "active_spec" | "removed_req"
    pub text: String,
    pub matched_terms: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitOpResult {
    pub op: PendingOp,
    pub warnings: Vec<String>,
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub prior_decisions: Vec<PriorDecision>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Revision {
    pub rev_id: i64,
    pub spec_id: String,
    pub op_ids: Vec<i64>,
    pub actor: String,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    pub git_commit_sha: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConsolidationRun {
    pub run_id: i64,
    pub mode: String,
    pub ops_processed: i64,
    pub conflicts_found: i64,
    pub started_at: i64,
    pub finished_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TreeNode {
    pub id: String,
    pub title: String,
    pub status: String,
    #[serde(default = "default_spec_kind")]
    pub spec_kind: String,
    pub parent_id: Option<String>,
    pub pending_op_count: usize,
    pub conflict_count: usize,
    pub children: Vec<TreeNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergedSpecView {
    pub spec: Option<Spec>,
    pub children: Vec<String>,
    pub requirements: BTreeMap<String, Requirement>,
    pub acceptance_criteria: BTreeMap<String, AcceptanceCriterion>,
    pub params: BTreeMap<String, Param>,
    pub outgoing_links: Vec<SpecLink>,
    pub incoming_links: Vec<SpecLink>,
    pub code_bindings: Vec<CodeBinding>,
    pub resolved_bindings: Vec<ResolvedBinding>,
    pub code_anchors: Vec<CodeAnchor>,
    pub pending_ops: Vec<PendingOp>,
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub entity: String,
    pub message: String,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    pub ok: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub entity_kind: String,
    pub entity_id: String,
    pub spec_id: String,
    pub title: String,
    pub snippet: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuietStatus {
    pub spec_id: String,
    pub is_quiet: bool,
    pub seconds_since_activity: Option<u64>,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct CompactOptions {
    pub spec_id: Option<String>,
    pub cooldown_secs: Option<u64>,
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactReport {
    pub run_id: i64,
    pub mode: String,
    pub ops_compacted: usize,
    pub conflicts_found: usize,
    pub ops_deferred_notes: usize,
    pub skipped_specs: Vec<QuietStatus>,
    pub compacted_specs: Vec<String>,
    pub conflict_messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FieldDiff {
    pub field: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecDiff {
    pub spec_id: String,
    pub change_kind: String, // "added" | "removed" | "modified"
    pub field_diffs: Vec<FieldDiff>,
    pub requirement_diffs: Vec<FieldDiff>,
    pub param_diffs: Vec<FieldDiff>,
    pub binding_diffs: Vec<FieldDiff>,
    pub changed_bound_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitDiffReport {
    pub rev_a: String,
    pub rev_b: String,
    pub spec_diffs: Vec<SpecDiff>,
    pub changed_code_files: BTreeMap<String, String>,
}

// --- Milestone 2: AST extraction, anchors, sync, drift & impact ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExtractedSymbol {
    pub file_path: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: String,
    pub literal_value: Option<String>,
    pub line_start: usize,
    pub line_end: usize,
    pub byte_start: usize,
    pub byte_end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodeAnchor {
    pub file_path: String,
    pub spec_id: String,
    pub req_key: Option<String>,
    pub attached_symbol: Option<String>,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncReport {
    pub scanned_files: usize,
    pub indexed_files: usize,
    pub unchanged_files: usize,
    pub removed_files: usize,
    pub total_symbols: usize,
    pub total_anchors: usize,
    #[serde(default)]
    pub total_edges: usize,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParamDriftStatus {
    Matched,
    Mismatch,
    Unbound,
    MissingFile,
    MissingSymbol,
    NonLiteral,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParamDriftItem {
    pub spec_id: String,
    pub param_name: String,
    pub value_type: String,
    pub expected_value: String,
    pub bind_target: Option<String>,
    pub actual_value: Option<String>,
    pub actual_line: Option<usize>,
    pub status: ParamDriftStatus,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BindingDriftItem {
    pub spec_id: String,
    pub req_key: String,
    pub target_path: String,
    pub target_symbol: String,
    pub binding_kind: String,
    pub reason: String,
    pub suggestions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnchorDriftItem {
    pub file_path: String,
    pub line_start: usize,
    pub spec_id: String,
    pub req_key: Option<String>,
    pub attached_symbol: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedBinding {
    pub spec_id: String,
    pub req_key: String,
    pub target_path: String,
    pub target_symbol: String,
    pub binding_kind: String,
    pub line_start: usize,
    pub line_end: usize,
    pub literal_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriftReport {
    pub ok: bool,
    pub param_checks: Vec<ParamDriftItem>,
    pub broken_bindings: Vec<BindingDriftItem>,
    pub orphan_anchors: Vec<AnchorDriftItem>,
    pub resolved_bindings: Vec<ResolvedBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImpactReport {
    pub target: String,
    pub target_kind: String, // "file" | "symbol" | "spec"
    pub direct_specs: Vec<String>,
    pub direct_requirements: Vec<String>,
    pub downstream_specs: Vec<String>,
    pub bound_files: Vec<String>,
    pub bound_tests: Vec<String>,
    pub anchors: Vec<CodeAnchor>,
}

// --- Milestones 3, 4 & 5: Context Pack, Git Log ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextPack {
    pub primary: MergedSpecView,
    pub related: Vec<MergedSpecView>,
    pub drift: Option<DriftReport>,
    #[serde(default)]
    pub principles: Vec<Spec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitCommitSummary {
    pub sha: String,
    pub short_sha: String,
    pub date: String,
    pub subject: String,
}

// --- Track B: Brownfield Code Graph, Coverage & Bootstrap ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtractedEdge {
    pub src_file: String,
    pub src_symbol: String,
    pub dst_file: String,
    pub dst_symbol: String,
    pub relation: String,         // "imports" | "calls" | "extends" | "implements"
    pub confidence: String,       // "EXTRACTED" | "INFERRED" | "AMBIGUOUS"
    pub confidence_score: f64,
    pub line_start: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GraphCommunity {
    pub id: usize,
    pub label: String,
    pub files: Vec<String>,
    pub internal_edges: usize,
    pub external_edges: usize,
    pub cohesion_score: f64,
    pub bound_specs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GodNode {
    pub file_path: String,
    pub in_degree: usize,
    pub out_degree: usize,
    pub betweenness: f64,
    pub score: f64,
    pub community_id: usize,
    pub bound_specs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SurprisingConnection {
    pub src_file: String,
    pub dst_file: String,
    pub relation: String,
    pub src_community: usize,
    pub dst_community: usize,
    pub crosses_spec_boundary: bool,
    pub src_specs: Vec<String>,
    pub dst_specs: Vec<String>,
    pub confidence: String,
    pub confidence_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportCycle {
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GraphPathHop {
    pub src_file: String,
    pub dst_file: String,
    pub relation: String,
    pub dst_symbol: String,
    pub confidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShortestPathReport {
    pub from: String,
    pub to: String,
    pub found: bool,
    pub directed: bool,
    pub hops: Vec<GraphPathHop>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GraphReport {
    pub total_files: usize,
    pub total_resolved_edges: usize,
    pub total_unresolved_edges: usize,
    pub communities: Vec<GraphCommunity>,
    pub god_nodes: Vec<GodNode>,
    pub surprising_connections: Vec<SurprisingConnection>,
    pub import_cycles: Vec<ImportCycle>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnspecdFile {
    pub file_path: String,
    pub community_id: usize,
    pub community_label: String,
    pub in_degree: usize,
    pub out_degree: usize,
    pub top_symbols: Vec<String>,
    pub coupled_specs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnspecdCommunity {
    pub community_id: usize,
    pub label: String,
    pub total_files: usize,
    pub bound_files: usize,
    pub coverage_pct: f64,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecCrossingEdge {
    pub src_file: String,
    pub dst_file: String,
    pub relation: String,
    pub specd_file: String,
    pub unspecd_file: String,
    pub spec_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoverageReport {
    pub total_code_files: usize,
    pub bound_files: usize,
    pub unspecd_file_count: usize,
    pub file_coverage_pct: f64,
    pub unspecd_files: Vec<UnspecdFile>,
    pub unspecd_communities: Vec<UnspecdCommunity>,
    pub spec_crossing_edges: Vec<SpecCrossingEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BootstrapProposal {
    pub proposed_spec_id: String,
    pub title: String,
    pub summary: String,
    pub community_id: usize,
    pub files: Vec<String>,
    pub candidate_bindings: Vec<String>,
    pub coupled_specs: Vec<String>,
    pub confidence: String,
    pub confidence_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BootstrapReport {
    pub diff_only: bool,
    pub applied: bool,
    pub proposals: Vec<BootstrapProposal>,
    pub queued_op_ids: Vec<i64>,
}

// --- Track A: Ideas Graph, Provenance & Epistemic Confidence ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IdeaEdge {
    pub id: i64,
    pub src_op_id: i64,
    pub dst_kind: String, // "spec" | "requirement" | "param" | "idea"
    pub dst_id: String,
    pub relation: String, // "landed_on" | "relates_to" | "supersedes" | "conflicts_with" | "spawned_from"
    pub rev_id: Option<i64>,
    pub confidence: String,
    pub confidence_score: f64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IdeaGraphNode {
    pub op_id: i64,
    pub status: OpStatus,
    pub op_type: OpType,
    pub author: Author,
    pub target_spec_id: Option<String>,
    #[serde(default)]
    pub title: String,
    pub raw_text: String,
    pub confidence: String,
    pub confidence_score: f64,
    pub landed_specs: Vec<String>,
    pub related_specs: Vec<String>,
    pub linked_ideas: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecGraphEdge {
    pub src: String,
    pub dst: String,
    pub kind: String, // "parent" | "link"
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IdeaGraph {
    pub nodes: Vec<IdeaGraphNode>,
    pub edges: Vec<IdeaEdge>,
    pub spec_to_ideas: BTreeMap<String, Vec<i64>>,
    #[serde(default)]
    pub spec_edges: Vec<SpecGraphEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoTitleReport {
    pub updated_count: usize,
    pub skipped_count: usize,
    pub titles: Vec<(i64, String)>,
}

// --- Schema v5: Image Attachments ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentMeta {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: usize,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentData {
    pub meta: AttachmentMeta,
    pub data: Vec<u8>,
}
