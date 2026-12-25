use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::cache::{rebuild_fts, search};
use crate::compact::{check_quiet_zone, compact_deterministic};
use crate::config::Config;
use crate::error::{Result, S3d3Error};
use crate::merged::build_tree;
use crate::model::{AutoTitleReport, CompactOptions, CompactReport, OpStatus, PendingOp};
use crate::oltp::{list_ops, update_op_status};
use crate::repo::{
    blake3_hex, compute_spec_hash, ensure_no_parent_cycle, get_spec_snapshot, now_epoch_secs,
    record_revision, sync_spec_links,
};

pub const SECRETS_FILE_REL: &str = ".s3d3/secrets.json";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum LlmProvider {
    OpenAi,
    Gemini,
    Claude,
    Bedrock,
    Azure,
}

impl LlmProvider {
    pub const ALL: [LlmProvider; 5] = [
        LlmProvider::OpenAi,
        LlmProvider::Gemini,
        LlmProvider::Claude,
        LlmProvider::Bedrock,
        LlmProvider::Azure,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            LlmProvider::OpenAi => "openai",
            LlmProvider::Gemini => "gemini",
            LlmProvider::Claude => "claude",
            LlmProvider::Bedrock => "bedrock",
            LlmProvider::Azure => "azure",
        }
    }

    pub fn default_model(&self) -> &'static str {
        match self {
            LlmProvider::OpenAi => "gpt-4o-mini",
            LlmProvider::Gemini => "gemini-2.5-flash",
            LlmProvider::Claude => "claude-sonnet-4-20250514",
            LlmProvider::Bedrock => "anthropic.claude-3-5-haiku-20241022-v1:0",
            LlmProvider::Azure => "gpt-4o-mini",
        }
    }

    pub fn default_env_var(&self) -> &'static str {
        match self {
            LlmProvider::OpenAi => "OPENAI_API_KEY",
            LlmProvider::Gemini => "GEMINI_API_KEY",
            LlmProvider::Claude => "ANTHROPIC_API_KEY",
            LlmProvider::Bedrock => "AWS_BEARER_TOKEN_BEDROCK",
            LlmProvider::Azure => "AZURE_OPENAI_API_KEY",
        }
    }

    pub fn default_region(&self) -> &'static str {
        match self {
            LlmProvider::Bedrock => "us-east-1",
            _ => "",
        }
    }

    pub fn default_api_version(&self) -> &'static str {
        match self {
            LlmProvider::Azure => "2024-10-21",
            _ => "",
        }
    }
}

impl std::fmt::Display for LlmProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for LlmProvider {
    type Err = S3d3Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "openai" => Ok(LlmProvider::OpenAi),
            "gemini" | "google" => Ok(LlmProvider::Gemini),
            "claude" | "anthropic" => Ok(LlmProvider::Claude),
            "bedrock" | "aws" => Ok(LlmProvider::Bedrock),
            "azure" | "azure_openai" => Ok(LlmProvider::Azure),
            other => Err(S3d3Error::InvalidInput(format!(
                "unsupported LLM provider '{other}' (expected: openai, gemini, claude, bedrock, azure)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderCredentials {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmSecretsFile {
    #[serde(default = "default_provider")]
    pub active_provider: LlmProvider,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderCredentials>,
}

fn default_provider() -> LlmProvider {
    LlmProvider::OpenAi
}

impl Default for LlmSecretsFile {
    fn default() -> Self {
        Self {
            active_provider: LlmProvider::OpenAi,
            providers: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaskedProviderStatus {
    pub provider: String,
    pub has_key: bool,
    pub key_masked: Option<String>,
    pub key_source: String, // "secrets_file" | "env" | "none"
    pub model: String,
    pub endpoint: String,
    pub region: String,
    pub api_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaskedLlmConfig {
    pub active_provider: String,
    pub providers: Vec<MaskedProviderStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateLlmConfigInput {
    pub active_provider: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_key: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub api_version: Option<String>,
}

pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        let tail: String = chars.iter().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect();
        format!("****{tail}")
    } else {
        let head: String = chars.iter().take(4).collect();
        let tail: String = chars.iter().skip(chars.len() - 4).collect();
        format!("{head}...{tail}")
    }
}

pub fn load_llm_secrets(root: &Path) -> Result<LlmSecretsFile> {
    let path = root.join(SECRETS_FILE_REL);
    if !path.is_file() {
        return Ok(LlmSecretsFile::default());
    }
    let raw = std::fs::read_to_string(&path)?;
    let parsed: LlmSecretsFile = serde_json::from_str(&raw).map_err(|e| {
        S3d3Error::Config(format!("failed to parse {SECRETS_FILE_REL}: {e}"))
    })?;
    Ok(parsed)
}

pub fn save_llm_secrets(root: &Path, secrets: &LlmSecretsFile) -> Result<()> {
    let path = root.join(SECRETS_FILE_REL);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(secrets)?;
    std::fs::write(&path, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(&path, perms)?;
    }
    Ok(())
}

fn resolve_env_key(provider: LlmProvider, cfg: &Config) -> Option<String> {
    if let Ok(v) = std::env::var(provider.default_env_var()) {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    if provider == LlmProvider::OpenAi {
        if let Ok(v) = std::env::var(&cfg.compactor.llm_api_key_env) {
            if !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub fn get_masked_llm_config(root: &Path, cfg: &Config) -> Result<MaskedLlmConfig> {
    let secrets = load_llm_secrets(root)?;
    let providers = LlmProvider::ALL
        .iter()
        .map(|&p| {
            let entry = secrets.providers.get(p.as_str());
            let saved_key = entry
                .and_then(|c| c.api_key.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (has_key, key_masked, key_source) = if let Some(k) = saved_key {
                (true, Some(mask_api_key(k)), "secrets_file".to_string())
            } else if let Some(ek) = resolve_env_key(p, cfg) {
                (true, Some(mask_api_key(&ek)), "env".to_string())
            } else {
                (false, None, "none".to_string())
            };
            let model = entry
                .and_then(|c| c.model.as_deref())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    if p == LlmProvider::OpenAi {
                        cfg.compactor.llm_model.as_deref()
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| p.default_model())
                .to_string();
            let endpoint = entry
                .and_then(|c| c.endpoint.as_deref())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    if p == LlmProvider::OpenAi {
                        cfg.compactor.llm_endpoint.as_deref()
                    } else {
                        None
                    }
                })
                .unwrap_or("")
                .to_string();
            let region = entry
                .and_then(|c| c.region.as_deref())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| p.default_region())
                .to_string();
            let api_version = entry
                .and_then(|c| c.api_version.as_deref())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| p.default_api_version())
                .to_string();
            MaskedProviderStatus {
                provider: p.as_str().to_string(),
                has_key,
                key_masked,
                key_source,
                model,
                endpoint,
                region,
                api_version,
            }
        })
        .collect();
    Ok(MaskedLlmConfig {
        active_provider: secrets.active_provider.as_str().to_string(),
        providers,
    })
}

pub fn update_llm_config(
    root: &Path,
    cfg: &Config,
    input: &UpdateLlmConfigInput,
) -> Result<MaskedLlmConfig> {
    let provider: LlmProvider = input.active_provider.parse()?;
    let mut secrets = load_llm_secrets(root)?;
    secrets.active_provider = provider;

    let entry = secrets
        .providers
        .entry(provider.as_str().to_string())
        .or_default();

    if input.clear_key {
        entry.api_key = None;
    } else if let Some(ref k) = input.api_key {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            entry.api_key = Some(trimmed.to_string());
        }
    }

    if let Some(ref m) = input.model {
        let trimmed = m.trim();
        entry.model = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(ref ep) = input.endpoint {
        let trimmed = ep.trim();
        entry.endpoint = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(ref r) = input.region {
        let trimmed = r.trim();
        entry.region = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(ref av) = input.api_version {
        let trimmed = av.trim();
        entry.api_version = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    save_llm_secrets(root, &secrets)?;
    get_masked_llm_config(root, cfg)
}

#[derive(Debug, Clone)]
pub struct ProviderLlmClient {
    pub provider: LlmProvider,
    pub model: String,
    pub endpoint: Option<String>,
    pub region: String,
    pub api_version: String,
    pub api_key: Option<String>,
}

impl ProviderLlmClient {
    pub fn from_workspace(root: &Path, cfg: &Config) -> Result<Self> {
        let secrets = load_llm_secrets(root)?;
        let provider = secrets.active_provider;
        let entry = secrets.providers.get(provider.as_str());

        let api_key = entry
            .and_then(|c| c.api_key.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| resolve_env_key(provider, cfg));

        let model = entry
            .and_then(|c| c.model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if provider == LlmProvider::OpenAi {
                    cfg.compactor.llm_model.as_deref()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| provider.default_model())
            .to_string();

        let endpoint = entry
            .and_then(|c| c.endpoint.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if provider == LlmProvider::OpenAi {
                    cfg.compactor.llm_endpoint.as_deref()
                } else {
                    None
                }
            })
            .map(str::to_string);

        let region = entry
            .and_then(|c| c.region.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| provider.default_region())
            .to_string();

        let api_version = entry
            .and_then(|c| c.api_version.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| provider.default_api_version())
            .to_string();

        let is_local = endpoint
            .as_deref()
            .map(|e| e.contains("localhost") || e.contains("127.0.0.1"))
            .unwrap_or(false);
        if api_key.is_none() && !is_local {
            return Err(S3d3Error::Config(format!(
                "missing API key for provider '{provider}' — add it in Options (☰) or set env var '{}'",
                provider.default_env_var()
            )));
        }
        if provider == LlmProvider::Azure && endpoint.is_none() {
            return Err(S3d3Error::Config(
                "Azure OpenAI requires an endpoint URL (e.g. https://<resource>.openai.azure.com)"
                    .into(),
            ));
        }

        Ok(Self {
            provider,
            model,
            endpoint,
            region,
            api_version,
            api_key,
        })
    }

    pub fn build_request(
        &self,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<(String, Vec<(String, String)>, serde_json::Value)> {
        let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        match self.provider {
            LlmProvider::OpenAi => {
                let url = self
                    .endpoint
                    .clone()
                    .unwrap_or_else(|| "https://api.openai.com/v1/chat/completions".to_string());
                if let Some(ref key) = self.api_key {
                    headers.push(("Authorization".to_string(), format!("Bearer {key}")));
                }
                let body = serde_json::json!({
                    "model": self.model,
                    "temperature": 0.0,
                    "messages": [
                        { "role": "system", "content": system_prompt },
                        { "role": "user", "content": user_prompt }
                    ]
                });
                Ok((url, headers, body))
            }
            LlmProvider::Gemini => {
                let url = self.endpoint.clone().unwrap_or_else(|| {
                    format!(
                        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
                        self.model
                    )
                });
                if let Some(ref key) = self.api_key {
                    headers.push(("x-goog-api-key".to_string(), key.clone()));
                }
                let body = serde_json::json!({
                    "system_instruction": { "parts": [{ "text": system_prompt }] },
                    "contents": [{ "role": "user", "parts": [{ "text": user_prompt }] }],
                    "generationConfig": { "temperature": 0.0 }
                });
                Ok((url, headers, body))
            }
            LlmProvider::Claude => {
                let url = self
                    .endpoint
                    .clone()
                    .unwrap_or_else(|| "https://api.anthropic.com/v1/messages".to_string());
                if let Some(ref key) = self.api_key {
                    headers.push(("x-api-key".to_string(), key.clone()));
                }
                headers.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
                let body = serde_json::json!({
                    "model": self.model,
                    "max_tokens": 4096,
                    "temperature": 0.0,
                    "system": system_prompt,
                    "messages": [{ "role": "user", "content": user_prompt }]
                });
                Ok((url, headers, body))
            }
            LlmProvider::Bedrock => {
                let region = if self.region.trim().is_empty() {
                    "us-east-1"
                } else {
                    self.region.trim()
                };
                let model_enc = self.model.replace(':', "%3A");
                let url = self.endpoint.clone().unwrap_or_else(|| {
                    format!("https://bedrock-runtime.{region}.amazonaws.com/model/{model_enc}/converse")
                });
                if let Some(ref key) = self.api_key {
                    headers.push(("Authorization".to_string(), format!("Bearer {key}")));
                }
                let body = serde_json::json!({
                    "system": [{ "text": system_prompt }],
                    "messages": [{ "role": "user", "content": [{ "text": user_prompt }] }],
                    "inferenceConfig": { "temperature": 0.0, "maxTokens": 4096 }
                });
                Ok((url, headers, body))
            }
            LlmProvider::Azure => {
                let ep = self
                    .endpoint
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        S3d3Error::Config("Azure OpenAI endpoint URL is required".into())
                    })?;
                let api_ver = if self.api_version.trim().is_empty() {
                    "2024-10-21"
                } else {
                    self.api_version.trim()
                };
                let url = if ep.contains("/chat/completions") {
                    ep.to_string()
                } else {
                    format!(
                        "{}/openai/deployments/{}/chat/completions?api-version={api_ver}",
                        ep.trim_end_matches('/'),
                        self.model
                    )
                };
                if let Some(ref key) = self.api_key {
                    headers.push(("api-key".to_string(), key.clone()));
                }
                let body = serde_json::json!({
                    "temperature": 0.0,
                    "messages": [
                        { "role": "system", "content": system_prompt },
                        { "role": "user", "content": user_prompt }
                    ]
                });
                Ok((url, headers, body))
            }
        }
    }
}

pub fn parse_provider_response(provider: LlmProvider, resp: &serde_json::Value) -> Result<String> {
    let text = match provider {
        LlmProvider::OpenAi | LlmProvider::Azure => resp
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str()),
        LlmProvider::Gemini => resp
            .pointer("/candidates/0/content/parts/0/text")
            .and_then(|v| v.as_str()),
        LlmProvider::Claude => resp
            .get("content")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .and_then(|b| b.get("text").and_then(|t| t.as_str()))
            })
            .or_else(|| resp.pointer("/content/0/text").and_then(|v| v.as_str())),
        LlmProvider::Bedrock => resp
            .pointer("/output/message/content/0/text")
            .and_then(|v| v.as_str()),
    };
    let content = text.ok_or_else(|| {
        S3d3Error::Config(format!(
            "LLM response for provider '{provider}' missing expected text content"
        ))
    })?;
    Ok(strip_json_fences(content).to_string())
}

impl LlmClient for ProviderLlmClient {
    fn complete_json(&self, system_prompt: &str, user_prompt: &str) -> Result<String> {
        let (url, headers, body) = self.build_request(system_prompt, user_prompt)?;
        let mut req = ureq::post(&url);
        for (k, v) in &headers {
            req = req.set(k, v);
        }
        let resp: serde_json::Value = req
            .send_json(body)
            .map_err(|e| S3d3Error::Config(format!("LLM ({}) request failed: {e}", self.provider)))?
            .into_json()
            .map_err(|e| S3d3Error::Config(format!("LLM ({}) invalid JSON response: {e}", self.provider)))?;
        parse_provider_response(self.provider, &resp)
    }
}

pub trait LlmClient {
    fn complete_json(&self, system_prompt: &str, user_prompt: &str) -> Result<String>;
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatClient {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl OpenAiCompatClient {
    pub fn from_config(cfg: &Config) -> Result<Self> {
        let endpoint = cfg
            .compactor
            .llm_endpoint
            .clone()
            .unwrap_or_else(|| "https://api.openai.com/v1/chat/completions".to_string());
        let model = cfg
            .compactor
            .llm_model
            .clone()
            .unwrap_or_else(|| "gpt-4o-mini".to_string());
        let api_key = std::env::var(&cfg.compactor.llm_api_key_env)
            .ok()
            .filter(|s| !s.trim().is_empty());

        let is_local = endpoint.contains("localhost") || endpoint.contains("127.0.0.1");
        if api_key.is_none() && !is_local {
            return Err(S3d3Error::Config(format!(
                "missing LLM API key in env var '{}' (configure a key or use a local endpoint)",
                cfg.compactor.llm_api_key_env
            )));
        }

        Ok(Self {
            endpoint,
            model,
            api_key,
        })
    }
}

impl LlmClient for OpenAiCompatClient {
    fn complete_json(&self, system_prompt: &str, user_prompt: &str) -> Result<String> {
        let body = serde_json::json!({
            "model": self.model,
            "temperature": 0.0,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ]
        });

        let mut req = ureq::post(&self.endpoint).set("Content-Type", "application/json");
        if let Some(ref key) = self.api_key {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }

        let resp: serde_json::Value = req
            .send_json(body)
            .map_err(|e| S3d3Error::Config(format!("LLM request failed: {e}")))?
            .into_json()
            .map_err(|e| S3d3Error::Config(format!("LLM invalid JSON response: {e}")))?;

        let content = resp
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                S3d3Error::Config("LLM response missing choices[0].message.content".into())
            })?;

        Ok(strip_json_fences(content).to_string())
    }
}

fn strip_json_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```json") {
        return rest.trim().strip_suffix("```").unwrap_or(rest).trim();
    }
    if let Some(rest) = trimmed.strip_prefix("```") {
        return rest.trim().strip_suffix("```").unwrap_or(rest).trim();
    }
    trimmed
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmReqPatch {
    pub req_key: String,
    #[serde(default = "default_req_kind")]
    pub kind: String,
    pub text: String,
}

fn default_req_kind() -> String {
    "MUST".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmParamPatch {
    pub name: String,
    pub expected_value: String,
    #[serde(default = "default_param_type")]
    pub value_type: String,
    #[serde(default)]
    pub bind_target: Option<String>,
}

fn default_param_type() -> String {
    "string".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmConsolidationDecision {
    pub action: String, // "merge" | "conflict"
    #[serde(default)]
    pub target_spec_id: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub upsert_requirements: Vec<LlmReqPatch>,
    #[serde(default)]
    pub delete_requirements: Vec<String>,
    #[serde(default)]
    pub upsert_params: Vec<LlmParamPatch>,
    #[serde(default)]
    pub conflict_reason: Option<String>,
}

const SYSTEM_PROMPT: &str = r#"You are the semantic spec consolidator for sssddd.
Given a canonical spec snapshot (possibly null if new) and a list of pending OLTP notes/ops targeting that spec — OR an untargeted idea with the spec tree outline and FTS5 candidate specs — produce a STRICT JSON object matching:
{
  "action": "merge" | "conflict",
  "target_spec_id": string | null,
  "parent_id": string | null,
  "title": string | null,
  "status": string | null,
  "summary": string | null,
  "body": string | null,
  "upsert_requirements": [{"req_key": "R1", "kind": "MUST|SHOULD|MAY", "text": "..."}],
  "delete_requirements": ["R2"],
  "upsert_params": [{"name": "GOLD_CAP", "expected_value": "500", "value_type": "int|float|bool|string|json", "bind_target": "file::SYM" | null}],
  "conflict_reason": string | null
}
Rules:
- For untargeted ideas (target_spec_id is null), pick the best existing spec ID or propose a new "target_spec_id" with optional "parent_id" from the tree outline.
- If the pending ops genuinely contradict each other or the canonical spec, return "action": "conflict" with a clear "conflict_reason" and do NOT guess.
- Otherwise return "action": "merge" with only the clean consolidated updates.
- Preserve existing [[SPEC-ID]] links.
- Return ONLY valid JSON with no extra prose."#;

pub fn compact_with_llm(
    root: &Path,
    cfg: &Config,
    spec_conn: &Connection,
    cache_conn: &Connection,
    opts: &CompactOptions,
    client: &dyn LlmClient,
) -> Result<CompactReport> {
    let started_at = now_epoch_secs();
    let cooldown = opts.cooldown_secs.unwrap_or(cfg.compactor.cooldown_secs);

    // 1. Apply deterministic structured ops first
    let mut report = compact_deterministic(root, spec_conn, cache_conn, cooldown, opts)?;
    report.mode = "llm".to_string();

    // 2. Gather remaining pending ops (targeted + untargeted free-form notes)
    let remaining = list_ops(spec_conn, Some(OpStatus::Pending), opts.spec_id.as_deref())?;
    let mut by_spec: BTreeMap<String, Vec<PendingOp>> = BTreeMap::new();
    let mut untargeted_ops: Vec<PendingOp> = Vec::new();

    for op in remaining {
        match op.target_spec_id {
            Some(ref sid) if !sid.trim().is_empty() => {
                by_spec.entry(sid.clone()).or_default().push(op);
            }
            _ => untargeted_ops.push(op),
        }
    }

    let mut llm_compacted = 0usize;
    let mut llm_conflicts = 0usize;
    let mut deferred_untargeted = 0usize;

    // 2a. Consolidate targeted pending ops per spec
    for (spec_id, ops) in by_spec {
        if !opts.force {
            let quiet =
                check_quiet_zone(root, spec_conn, cache_conn, &spec_id, cooldown, started_at)?;
            if !quiet.is_quiet {
                if !report.skipped_specs.iter().any(|s| s.spec_id == spec_id) {
                    report.skipped_specs.push(quiet);
                }
                continue;
            }
        }

        let before = get_spec_snapshot(spec_conn, &spec_id)?;
        let user_prompt = serde_json::to_string_pretty(&serde_json::json!({
            "spec_id": spec_id,
            "current_snapshot": before,
            "pending_ops": ops,
        }))?;

        let raw = client.complete_json(SYSTEM_PROMPT, &user_prompt)?;
        let decision: LlmConsolidationDecision =
            serde_json::from_str(strip_json_fences(&raw)).map_err(|e| {
                S3d3Error::Config(format!(
                    "failed to parse LLM consolidation JSON for '{spec_id}': {e}"
                ))
            })?;

        apply_llm_decision(
            spec_conn,
            &spec_id,
            &ops,
            before.as_ref(),
            decision,
            &mut report,
            &mut llm_compacted,
            &mut llm_conflicts,
        )?;
    }

    // 2b. Auto-route untargeted ideas using FTS5 candidates + spec tree outline
    if opts.spec_id.is_none() && !untargeted_ops.is_empty() {
        let tree_outline = build_tree(spec_conn)?;
        for op in untargeted_ops {
            let candidates = search(cache_conn, &op.raw_text, 8).unwrap_or_default();
            let user_prompt = serde_json::to_string_pretty(&serde_json::json!({
                "untargeted_op": op,
                "tree_outline": tree_outline,
                "candidate_specs": candidates,
            }))?;

            let raw = client.complete_json(SYSTEM_PROMPT, &user_prompt)?;
            let decision: LlmConsolidationDecision =
                serde_json::from_str(strip_json_fences(&raw)).map_err(|e| {
                    S3d3Error::Config(format!(
                        "failed to parse LLM routing JSON for op#{}: {e}",
                        op.op_id
                    ))
                })?;

            if decision.action.trim().eq_ignore_ascii_case("conflict") {
                let reason = decision
                    .conflict_reason
                    .unwrap_or_else(|| "LLM flagged contradiction for untargeted idea".into());
                update_op_status(spec_conn, op.op_id, OpStatus::Conflict, Some(&reason), None)?;
                llm_conflicts += 1;
                report
                    .conflict_messages
                    .push(format!("op#{}: {reason}", op.op_id));
                continue;
            }

            let Some(dest_id) = decision
                .target_spec_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                deferred_untargeted += 1;
                continue;
            };

            spec_conn.execute(
                "UPDATE pending_ops SET target_spec_id = ?2 WHERE op_id = ?1",
                params![op.op_id, dest_id],
            )?;
            let before = get_spec_snapshot(spec_conn, &dest_id)?;
            apply_llm_decision(
                spec_conn,
                &dest_id,
                &[op],
                before.as_ref(),
                decision,
                &mut report,
                &mut llm_compacted,
                &mut llm_conflicts,
            )?;
        }
    } else {
        deferred_untargeted = untargeted_ops.len();
    }

    let finished_at = now_epoch_secs();
    spec_conn.execute(
        "INSERT INTO consolidation_runs (mode, ops_processed, conflicts_found, started_at, finished_at)
         VALUES ('llm', ?1, ?2, ?3, ?4)",
        params![llm_compacted as i64, llm_conflicts as i64, started_at, finished_at],
    )?;
    report.run_id = spec_conn.last_insert_rowid();
    report.ops_compacted += llm_compacted;
    report.conflicts_found += llm_conflicts;
    report.ops_deferred_notes = deferred_untargeted;

    rebuild_fts(spec_conn, cache_conn)?;
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn apply_llm_decision(
    spec_conn: &Connection,
    spec_id: &str,
    ops: &[PendingOp],
    before: Option<&crate::model::SpecSnapshot>,
    decision: LlmConsolidationDecision,
    report: &mut CompactReport,
    llm_compacted: &mut usize,
    llm_conflicts: &mut usize,
) -> Result<()> {
    match decision.action.trim().to_ascii_lowercase().as_str() {
        "conflict" => {
            let reason = decision
                .conflict_reason
                .unwrap_or_else(|| "LLM flagged contradiction between ops and spec".into());
            for op in ops {
                update_op_status(spec_conn, op.op_id, OpStatus::Conflict, Some(&reason), None)?;
                *llm_conflicts += 1;
                report
                    .conflict_messages
                    .push(format!("spec {spec_id} op#{}: {reason}", op.op_id));
            }
            Ok(())
        }
        "merge" => {
            let now = now_epoch_secs();
            let tx = spec_conn.unchecked_transaction()?;

            if let Some(snap) = before {
                let s = &snap.spec;
                let parent_id = decision
                    .parent_id
                    .as_deref()
                    .or(s.parent_id.as_deref());
                ensure_no_parent_cycle(&tx, spec_id, parent_id)?;
                let title = decision.title.as_deref().unwrap_or(&s.title);
                let status = decision.status.as_deref().unwrap_or(&s.status);
                let summary = decision.summary.as_deref().unwrap_or(&s.summary);
                let body = decision.body.as_deref().unwrap_or(&s.body);
                let hash = compute_spec_hash(
                    spec_id,
                    parent_id,
                    title,
                    status,
                    summary,
                    body,
                    s.sort_order,
                );
                tx.execute(
                    "UPDATE specs SET parent_id = ?2, title = ?3, status = ?4, summary = ?5, body = ?6,
                                      content_hash = ?7, updated_at = ?8
                     WHERE id = ?1",
                    params![spec_id, parent_id, title, status, summary, body, hash, now],
                )?;
            } else {
                let parent_id = decision
                    .parent_id
                    .as_deref()
                    .filter(|p| !p.trim().is_empty());
                ensure_no_parent_cycle(&tx, spec_id, parent_id)?;
                let title = decision.title.as_deref().unwrap_or(spec_id);
                let status = decision.status.as_deref().unwrap_or("draft");
                let summary = decision.summary.as_deref().unwrap_or("");
                let body = decision.body.as_deref().unwrap_or("");
                let hash = compute_spec_hash(spec_id, parent_id, title, status, summary, body, 0);
                tx.execute(
                    "INSERT INTO specs
                        (id, parent_id, title, status, summary, body, sort_order, content_hash, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?8)",
                    params![spec_id, parent_id, title, status, summary, body, hash, now],
                )?;
            }

            for req_key in &decision.delete_requirements {
                tx.execute(
                    "DELETE FROM requirements WHERE spec_id = ?1 AND req_key = ?2",
                    params![spec_id, req_key],
                )?;
            }
            for req in &decision.upsert_requirements {
                let hash = blake3_hex(&format!("{}\n{}\n{}\n[]", req.req_key, req.kind, req.text));
                tx.execute(
                    "INSERT INTO requirements (spec_id, req_key, kind, text, scenarios_json, content_hash)
                     VALUES (?1, ?2, ?3, ?4, '[]', ?5)
                     ON CONFLICT(spec_id, req_key) DO UPDATE SET
                        kind = excluded.kind,
                        text = excluded.text,
                        content_hash = excluded.content_hash",
                    params![spec_id, req.req_key, req.kind, req.text, hash],
                )?;
            }
            for p in &decision.upsert_params {
                tx.execute(
                    "INSERT INTO params (spec_id, name, expected_value, value_type, bind_target)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(spec_id, name) DO UPDATE SET
                        expected_value = excluded.expected_value,
                        value_type = excluded.value_type,
                        bind_target = excluded.bind_target",
                    params![spec_id, p.name, p.expected_value, p.value_type, p.bind_target],
                )?;
            }

            let _ = sync_spec_links(&tx, spec_id);
            let op_ids: Vec<i64> = ops.iter().map(|o| o.op_id).collect();
            for op_id in &op_ids {
                tx.execute(
                    "UPDATE pending_ops SET status = 'compacted', conflict_reason = NULL, compacted_at = ?2 WHERE op_id = ?1",
                    params![op_id, now],
                )?;
            }
            let after = get_spec_snapshot(&tx, spec_id)?;
            let rev_id = record_revision(
                &tx,
                spec_id,
                &op_ids,
                "compactor_llm",
                before,
                after.as_ref(),
                None,
            )?;
            for op_id in &op_ids {
                let _ = crate::ideas_graph::record_idea_landing(
                    &tx,
                    *op_id,
                    spec_id,
                    None,
                    Some(rev_id),
                    "INFERRED",
                    0.85,
                );
                let _ = crate::attachments::propagate_op_attachments_to_spec(&tx, *op_id, spec_id);
            }
            tx.commit()?;

            *llm_compacted += ops.len();
            if !report.compacted_specs.iter().any(|s| s == spec_id) {
                report.compacted_specs.push(spec_id.to_string());
            }
            Ok(())
        }
        other => Err(S3d3Error::Config(format!(
            "LLM returned unexpected action '{other}' (expected 'merge' or 'conflict')"
        ))),
    }
}

const AUTO_TITLE_PROMPT: &str = r#"You summarize software specification ideas into concise titles.
Return strict JSON only:
{"titles": [{"op_id": 1, "title": "Concise 3-7 word summary"}]}
Rules:
- Keep every title under 80 characters, single line, no trailing period.
- Capture the core action or decision."#;

#[derive(Debug, Deserialize)]
struct AutoTitleResponse {
    titles: Vec<AutoTitleEntry>,
}

#[derive(Debug, Deserialize)]
struct AutoTitleEntry {
    op_id: i64,
    title: String,
}

/// Use an LLM client to generate concise titles for untitled ideas in `pending_ops`.
pub fn summarize_idea_titles(
    spec_conn: &Connection,
    cache_conn: &Connection,
    op_ids: Option<&[i64]>,
    client: &dyn LlmClient,
) -> Result<AutoTitleReport> {
    let all_ops = list_ops(spec_conn, None, None)?;
    let filter_set: Option<std::collections::BTreeSet<i64>> = op_ids
        .filter(|ids| !ids.is_empty())
        .map(|ids| ids.iter().copied().collect());

    let mut targets = Vec::new();
    let mut skipped_count = 0usize;
    for op in all_ops {
        if let Some(ref set) = filter_set {
            if !set.contains(&op.op_id) {
                continue;
            }
        }
        if op.title.trim().is_empty() {
            targets.push(op);
        } else {
            skipped_count += 1;
        }
    }

    if targets.is_empty() {
        return Ok(AutoTitleReport {
            updated_count: 0,
            skipped_count,
            titles: Vec::new(),
        });
    }

    let mut updated = Vec::new();
    for chunk in targets.chunks(25) {
        let items: Vec<serde_json::Value> = chunk
            .iter()
            .map(|op| {
                let text = if !op.raw_text.trim().is_empty() {
                    op.raw_text.trim()
                } else {
                    op.payload_json.trim()
                };
                serde_json::json!({
                    "op_id": op.op_id,
                    "op_type": op.op_type.to_string(),
                    "target_spec_id": op.target_spec_id,
                    "content": text,
                })
            })
            .collect();
        let prompt = serde_json::to_string_pretty(&serde_json::json!({ "ideas": items }))?;
        let raw = client.complete_json(AUTO_TITLE_PROMPT, &prompt)?;
        let parsed: AutoTitleResponse =
            serde_json::from_str(strip_json_fences(&raw)).map_err(|e| {
                S3d3Error::Config(format!("failed to parse LLM auto-title JSON: {e}"))
            })?;

        for entry in parsed.titles {
            let single_line = entry.title.split_whitespace().collect::<Vec<_>>().join(" ");
            let clean: String = single_line.trim_end_matches('.').chars().take(80).collect();
            if clean.is_empty() {
                continue;
            }
            let changed = spec_conn.execute(
                "UPDATE pending_ops SET title = ?2 WHERE op_id = ?1",
                params![entry.op_id, clean],
            )?;
            if changed > 0 {
                updated.push((entry.op_id, clean));
            }
        }
    }

    if !updated.is_empty() {
        rebuild_fts(spec_conn, cache_conn)?;
    }

    Ok(AutoTitleReport {
        updated_count: updated.len(),
        skipped_count,
        titles: updated,
    })
}
