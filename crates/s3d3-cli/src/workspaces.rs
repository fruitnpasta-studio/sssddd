use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 55500;
const REGISTRY_FILE: &str = "workspaces.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceEntry {
    pub path: String,
    pub name: String,
    pub last_opened_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceRegistry {
    #[serde(default)]
    pub default_repo: Option<String>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirEntryItem {
    pub name: String,
    pub path: String,
    pub has_s3d3: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirListing {
    pub current_dir: String,
    pub parent_dir: Option<String>,
    pub entries: Vec<DirEntryItem>,
}

/// Cross-platform user config directory (`S3D3_HOME` override, else `~/.s3d3` / `%USERPROFILE%\.s3d3`).
pub fn s3d3_home_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("S3D3_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".s3d3");
        }
    }
    PathBuf::from(".s3d3")
}

pub fn user_home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn registry_path() -> PathBuf {
    s3d3_home_dir().join(REGISTRY_FILE)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn load_registry() -> WorkspaceRegistry {
    let path = registry_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return WorkspaceRegistry::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_registry(reg: &WorkspaceRegistry) -> anyhow::Result<()> {
    let path = registry_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(reg)?;
    fs::write(path, json)?;
    Ok(())
}

pub fn register_workspace(path: &Path) -> anyhow::Result<WorkspaceRegistry> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path_str = canon.to_string_lossy().to_string();
    let name = canon
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path_str.clone());

    let mut reg = load_registry();
    reg.workspaces.retain(|w| w.path != path_str);
    reg.workspaces.insert(
        0,
        WorkspaceEntry {
            path: path_str.clone(),
            name,
            last_opened_at: now_secs(),
        },
    );
    reg.workspaces.truncate(50);
    reg.default_repo = Some(path_str);
    save_registry(&reg)?;
    Ok(reg)
}

/// Cross-platform folder browser listing for the WebUI Workspace Switcher modal.
pub fn list_dir_entries(dir: Option<&str>) -> anyhow::Result<DirListing> {
    let trimmed = dir.map(str::trim).unwrap_or("");

    #[cfg(target_os = "windows")]
    if trimmed == "__DRIVES__" {
        let mut entries = Vec::new();
        for ch in b'A'..=b'Z' {
            let root = format!("{}:\\", ch as char);
            if Path::new(&root).is_dir() {
                entries.push(DirEntryItem {
                    name: root.clone(),
                    path: root.clone(),
                    has_s3d3: Path::new(&root).join("s3d3.toml").is_file(),
                });
            }
        }
        return Ok(DirListing {
            current_dir: "__DRIVES__".to_string(),
            parent_dir: None,
            entries,
        });
    }

    let target = if trimmed.is_empty() {
        user_home_dir()
    } else {
        PathBuf::from(trimmed)
    };
    let canon = target.canonicalize().unwrap_or(target);
    if !canon.is_dir() {
        anyhow::bail!("directory not found: {}", canon.display());
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(&canon)?.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let has_s3d3 = p.join("s3d3.toml").is_file();
        entries.push(DirEntryItem {
            name,
            path: p.to_string_lossy().to_string(),
            has_s3d3,
        });
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let parent_dir = match canon.parent() {
        Some(p) => Some(p.to_string_lossy().to_string()),
        None => {
            #[cfg(target_os = "windows")]
            {
                Some("__DRIVES__".to_string())
            }
            #[cfg(not(target_os = "windows"))]
            {
                None
            }
        }
    };

    Ok(DirListing {
        current_dir: canon.to_string_lossy().to_string(),
        parent_dir,
        entries,
    })
}
