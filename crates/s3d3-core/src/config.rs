use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, S3d3Error};

pub const CONFIG_FILE_NAME: &str = "s3d3.toml";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_spec_db")]
    pub spec_db: String,
    #[serde(default = "default_cache_db")]
    pub cache_db: String,
    #[serde(default)]
    pub paths: PathsConfig,
    #[serde(default)]
    pub compactor: CompactorConfig,
    #[serde(default)]
    pub conventions: ConventionsConfig,
    #[serde(default)]
    pub attachments: AttachmentsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentsConfig {
    #[serde(default = "default_max_image_size_mb")]
    pub max_image_size_mb: u64,
}

fn default_max_image_size_mb() -> u64 {
    2
}

impl Default for AttachmentsConfig {
    fn default() -> Self {
        Self {
            max_image_size_mb: default_max_image_size_mb(),
        }
    }
}

impl AttachmentsConfig {
    pub fn max_image_bytes(&self) -> usize {
        (self.max_image_size_mb.clamp(1, 50) as usize) * 1024 * 1024
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathsConfig {
    #[serde(default = "default_code_roots")]
    pub code_roots: Vec<String>,
    #[serde(default = "default_test_roots")]
    pub test_roots: Vec<String>,
    #[serde(default = "default_skip_dirs")]
    pub skip_dirs: Vec<String>,
    #[serde(default = "default_code_extensions")]
    pub code_extensions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactorConfig {
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default)]
    pub llm_enabled: bool,
    #[serde(default)]
    pub llm_endpoint: Option<String>,
    #[serde(default)]
    pub llm_model: Option<String>,
    #[serde(default = "default_llm_api_key_env")]
    pub llm_api_key_env: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConventionsConfig {
    #[serde(default = "default_statuses")]
    pub statuses: Vec<String>,
}

fn default_version() -> u32 {
    1
}

fn default_spec_db() -> String {
    "s3d3.db".to_string()
}

fn default_cache_db() -> String {
    ".s3d3/cache.db".to_string()
}

fn default_code_roots() -> Vec<String> {
    vec!["src", "scripts", "tools"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn default_test_roots() -> Vec<String> {
    vec!["tests", "debug"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn default_skip_dirs() -> Vec<String> {
    vec![".git", ".s3d3", "target", "addons", ".godot", "node_modules"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn default_code_extensions() -> Vec<String> {
    vec!["rs", "py", "ts", "tsx", "js", "gd", "json", "toml", "tres"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn default_cooldown_secs() -> u64 {
    300
}

fn default_llm_api_key_env() -> String {
    "S3D3_LLM_API_KEY".to_string()
}

fn default_statuses() -> Vec<String> {
    vec![
        "brainstorm",
        "draft",
        "agreed",
        "implemented",
        "needs-update",
        "standing",
        "superseded",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

impl Default for PathsConfig {
    fn default() -> Self {
        Self {
            code_roots: default_code_roots(),
            test_roots: default_test_roots(),
            skip_dirs: default_skip_dirs(),
            code_extensions: default_code_extensions(),
        }
    }
}

impl Default for CompactorConfig {
    fn default() -> Self {
        Self {
            cooldown_secs: default_cooldown_secs(),
            llm_enabled: false,
            llm_endpoint: None,
            llm_model: None,
            llm_api_key_env: default_llm_api_key_env(),
        }
    }
}

impl Default for ConventionsConfig {
    fn default() -> Self {
        Self {
            statuses: default_statuses(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: default_version(),
            spec_db: default_spec_db(),
            cache_db: default_cache_db(),
            paths: PathsConfig::default(),
            compactor: CompactorConfig::default(),
            conventions: ConventionsConfig::default(),
            attachments: AttachmentsConfig::default(),
        }
    }
}

impl Config {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(CONFIG_FILE_NAME);
        if !path.exists() {
            return Err(S3d3Error::Config(format!(
                "missing config file {}; run `s3d3 init` first",
                path.display()
            )));
        }
        let raw = fs::read_to_string(&path)?;
        let cfg: Config = toml::from_str(&raw)?;
        if cfg.version != 1 {
            return Err(S3d3Error::Config(format!(
                "unsupported s3d3.toml version {} (expected 1)",
                cfg.version
            )));
        }
        Ok(cfg)
    }

    pub fn save(&self, root: &Path) -> Result<PathBuf> {
        let path = root.join(CONFIG_FILE_NAME);
        let content = toml::to_string_pretty(self)?;
        fs::write(&path, content)?;
        Ok(path)
    }

    pub fn spec_db_path(&self, root: &Path) -> PathBuf {
        root.join(&self.spec_db)
    }

    pub fn cache_db_path(&self, root: &Path) -> PathBuf {
        root.join(&self.cache_db)
    }
}

/// Walk upward from `start` to locate the nearest directory containing `s3d3.toml`.
pub fn find_project_root(start: &Path) -> Result<PathBuf> {
    let mut current = if start.is_file() {
        start
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| S3d3Error::Config("invalid start path".to_string()))?
    } else {
        start.to_path_buf()
    };

    loop {
        if current.join(CONFIG_FILE_NAME).is_file() {
            return Ok(current);
        }
        if !current.pop() {
            break;
        }
    }

    Err(S3d3Error::Config(format!(
        "could not find {CONFIG_FILE_NAME} in {} or any parent directory",
        start.display()
    )))
}
