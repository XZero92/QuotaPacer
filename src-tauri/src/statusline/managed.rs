use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BlockedReason {
    AllowManagedHooksOnly,
    ManagedStatusLine,
    DisableAllHooks,
}

#[derive(Clone, Debug)]
pub struct ManagedSettingsLocations {
    pub file_path: PathBuf,
    pub drop_in_dir: PathBuf,
}

impl ManagedSettingsLocations {
    pub fn default_for_os() -> Self {
        #[cfg(windows)]
        {
            Self {
                file_path: PathBuf::from(r"C:\Program Files\ClaudeCode\managed-settings.json"),
                drop_in_dir: PathBuf::from(r"C:\Program Files\ClaudeCode\managed-settings.d"),
            }
        }
        #[cfg(target_os = "macos")]
        {
            Self {
                file_path: PathBuf::from(
                    "/Library/Application Support/ClaudeCode/managed-settings.json",
                ),
                drop_in_dir: PathBuf::from(
                    "/Library/Application Support/ClaudeCode/managed-settings.d",
                ),
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            Self {
                file_path: PathBuf::from("/etc/claude-code/managed-settings.json"),
                drop_in_dir: PathBuf::from("/etc/claude-code/managed-settings.d"),
            }
        }
    }

    pub fn read_managed_documents(&self) -> Vec<Value> {
        let mut docs = Vec::new();
        if let Some(doc) = read_json_file(&self.file_path) {
            docs.push(doc);
        }
        if let Ok(entries) = fs::read_dir(&self.drop_in_dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                })
                .collect();
            paths.sort();
            for path in paths {
                if let Some(doc) = read_json_file(&path) {
                    docs.push(doc);
                }
            }
        }
        docs
    }
}

fn read_json_file(path: &PathBuf) -> Option<Value> {
    let contents = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&contents).ok()
}

/// Checks §2.2.4 `blocked` conditions across managed settings (`managed-settings.json` and
/// `managed-settings.d/*.json`) and the user's `settings.json`.
pub fn detect_blocked_reason(
    user_settings: Option<&Value>,
    managed: &ManagedSettingsLocations,
) -> Option<BlockedReason> {
    for doc in managed.read_managed_documents() {
        if doc
            .get("allowManagedHooksOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Some(BlockedReason::AllowManagedHooksOnly);
        }
        if doc
            .get("disableAllHooks")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Some(BlockedReason::DisableAllHooks);
        }
        if doc.get("statusLine").is_some_and(|value| !value.is_null()) {
            return Some(BlockedReason::ManagedStatusLine);
        }
    }

    if user_settings
        .and_then(|doc| doc.get("disableAllHooks"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Some(BlockedReason::DisableAllHooks);
    }

    None
}
