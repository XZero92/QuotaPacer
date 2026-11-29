pub mod ipc;
pub mod managed;

use managed::{detect_blocked_reason, BlockedReason, ManagedSettingsLocations};
use quotapacer_bridge_protocol::{
    apply_statusline_restore, build_chain_command, build_sink_command, contains_bridge_invocation,
    default_claude_config_dir, default_stable_bridge_path, effective_claude_config_dir,
    format_bridge_path_for_command, load_state_file, normalize_config_dir, parse_bridge_command,
    save_state_file, write_file_atomically, ManagedProfileRecord, StatusLineStateFile,
    BRIDGE_BINARY_STEM, BRIDGE_VERSION,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const PING_PONG_WINDOW_SECONDS: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StatusLineStatus {
    Absent,
    Connected,
    ConnectedStale,
    Nested,
    External,
    Displaced,
    Blocked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusLineProfileView {
    pub profile_id: String,
    pub settings_path: String,
    pub config_dir: String,
    pub status: StatusLineStatus,
    pub blocked_reason: Option<BlockedReason>,
    pub decoded_original_command: Option<String>,
    pub current_command: Option<String>,
    pub ping_pong_detected: bool,
    pub last_received_at: Option<i64>,
}

#[derive(Clone)]
pub struct StatusLineManager {
    app_config_dir: PathBuf,
    stable_bridge_path: PathBuf,
    managed_locations: ManagedSettingsLocations,
    bridge_source_override: Option<PathBuf>,
    profiles_override: Option<Vec<PathBuf>>,
    last_received_by_config_dir: Arc<Mutex<HashMap<String, i64>>>,
    write_lock: Arc<Mutex<()>>,
}

impl StatusLineManager {
    pub fn new(app_config_dir: PathBuf) -> Self {
        let stable_bridge_path = default_stable_bridge_path().unwrap_or_else(|| {
            app_config_dir.join("bin").join(if cfg!(windows) {
                format!("{BRIDGE_BINARY_STEM}.exe")
            } else {
                BRIDGE_BINARY_STEM.to_string()
            })
        });
        Self {
            app_config_dir,
            stable_bridge_path,
            managed_locations: ManagedSettingsLocations::default_for_os(),
            bridge_source_override: None,
            profiles_override: None,
            last_received_by_config_dir: Arc::new(Mutex::new(HashMap::new())),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    #[cfg(test)]
    pub fn for_test(
        app_config_dir: PathBuf,
        stable_bridge_path: PathBuf,
        bridge_source: PathBuf,
        managed_locations: ManagedSettingsLocations,
        profile_settings_paths: Vec<PathBuf>,
    ) -> Self {
        Self {
            app_config_dir,
            stable_bridge_path,
            managed_locations,
            bridge_source_override: Some(bridge_source),
            profiles_override: Some(profile_settings_paths),
            last_received_by_config_dir: Arc::new(Mutex::new(HashMap::new())),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    fn state_file_path(&self) -> PathBuf {
        self.app_config_dir.join("statusline-state.json")
    }

    fn backups_dir(&self) -> PathBuf {
        self.app_config_dir.join("statusline-backups")
    }

    pub fn record_live_received(&self, config_dir: &str, observed_at: i64) {
        let key = normalize_config_dir(config_dir);
        if key.is_empty() {
            return;
        }
        if let Ok(mut map) = self.last_received_by_config_dir.lock() {
            map.entry(key)
                .and_modify(|existing| {
                    if observed_at > *existing {
                        *existing = observed_at;
                    }
                })
                .or_insert(observed_at);
        }
    }

    fn last_received_for_dir(&self, config_dir: &str) -> Option<i64> {
        let key = normalize_config_dir(config_dir);
        self.last_received_by_config_dir
            .lock()
            .ok()
            .and_then(|map| map.get(&key).copied())
    }

    pub fn target_profile_settings_paths(&self) -> Vec<PathBuf> {
        if let Some(override_paths) = &self.profiles_override {
            return override_paths.clone();
        }
        let mut paths = Vec::new();
        let mut seen = Vec::new();
        if let Some(default_dir) = default_claude_config_dir() {
            let norm = normalize_config_dir(&default_dir.to_string_lossy());
            seen.push(norm);
            paths.push(default_dir.join("settings.json"));
        }
        if let Some(effective_dir) = effective_claude_config_dir() {
            let norm = normalize_config_dir(&effective_dir.to_string_lossy());
            if !seen.contains(&norm) {
                paths.push(effective_dir.join("settings.json"));
            }
        }
        paths
    }

    /// Runs on app startup:
    /// 1. Refreshes the user-stable bridge copy if it already exists or is in use by a managed profile.
    /// 2. Auto-repairs `connected-stale` profiles ONLY for files previously consented to in `statusline-state.json`.
    pub fn startup_sync_and_repair(&self) {
        let state = load_state_file(&self.state_file_path());
        if self.stable_bridge_path.exists() || !state.profiles.is_empty() {
            // Best-effort refresh; if the binary is currently running (Windows file lock), defer silently.
            let _ = self.sync_stable_bridge_binary();
        }
        let now = unix_timestamp();
        for record in state.profiles.values() {
            let settings_path = PathBuf::from(&record.profile_path);
            let view = self.diagnose_path_with_state(&settings_path, &state, now);
            if view.status == StatusLineStatus::ConnectedStale {
                let _ = self.connect_profile_internal(&settings_path, now, true);
            }
        }
    }

    pub fn list_profiles(&self) -> Vec<StatusLineProfileView> {
        let state = load_state_file(&self.state_file_path());
        let now = unix_timestamp();
        self.target_profile_settings_paths()
            .into_iter()
            .map(|path| self.diagnose_path_with_state(&path, &state, now))
            .collect()
    }

    pub fn connect_profile(&self, settings_path: &Path) -> Result<StatusLineProfileView, String> {
        self.connect_profile_internal(settings_path, unix_timestamp(), false)
    }

    #[cfg(test)]
    fn connect_profile_at(
        &self,
        settings_path: &Path,
        now: i64,
    ) -> Result<StatusLineProfileView, String> {
        self.connect_profile_internal(settings_path, now, false)
    }

    pub fn disconnect_profile(
        &self,
        settings_path: &Path,
    ) -> Result<StatusLineProfileView, String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "statusLine 잠금을 획득할 수 없습니다.".to_string())?;
        let now = unix_timestamp();
        let profile_id = profile_key(settings_path);
        let mut state = load_state_file(&self.state_file_path());

        for attempt in 0..2 {
            let initial_bytes = fs::read(settings_path).ok();
            let view = self.diagnose_bytes_with_state(
                settings_path,
                initial_bytes.as_deref(),
                &state,
                now,
            );
            match view.status {
                StatusLineStatus::Nested => {
                    return Err(
                        "다른 도구가 QuotaPacer 브리지를 감싸고 있어 설정 파일을 수정하지 않았습니다."
                            .to_string(),
                    );
                }
                StatusLineStatus::External => {
                    return Err(
                        "외부 statusLine 명령이 설정되어 있어 파일을 수정하지 않았습니다."
                            .to_string(),
                    );
                }
                StatusLineStatus::Displaced => {
                    return Err(
                        "다른 도구가 statusLine을 변경했으므로 기존 파일을 덮어쓰지 않았습니다."
                            .to_string(),
                    );
                }
                StatusLineStatus::Blocked => {
                    return Err(
                        "정책 또는 disableAllHooks 설정으로 statusLine이 차단되어 있습니다."
                            .to_string(),
                    );
                }
                StatusLineStatus::Absent => {
                    if state.profiles.remove(&profile_id).is_some() {
                        save_state_file(&self.state_file_path(), &state)?;
                    }
                    return Ok(self.diagnose_path_with_state(settings_path, &state, now));
                }
                StatusLineStatus::Connected | StatusLineStatus::ConnectedStale => {
                    let Some(raw_bytes) = initial_bytes.as_ref() else {
                        state.profiles.remove(&profile_id);
                        save_state_file(&self.state_file_path(), &state)?;
                        return Ok(self.diagnose_path_with_state(settings_path, &state, now));
                    };
                    let mut root: Value = serde_json::from_slice(raw_bytes)
                        .map_err(|error| format!("설정 JSON을 해석할 수 없습니다: {error}"))?;
                    let Some(root_obj) = root.as_object_mut() else {
                        return Err("설정 파일 루트가 JSON 객체가 아닙니다.".to_string());
                    };
                    let current_command = extract_statusline_command(root_obj);
                    let Some(current_command) = current_command else {
                        state.profiles.remove(&profile_id);
                        save_state_file(&self.state_file_path(), &state)?;
                        return Ok(self.diagnose_path_with_state(settings_path, &state, now));
                    };

                    let record = state.profiles.get(&profile_id);
                    let replacement =
                        if record.is_some_and(|rec| rec.installed_command == current_command) {
                            record.and_then(|rec| rec.original_command.clone())
                        } else if let Some(parsed) = parse_bridge_command(&current_command) {
                            parsed.original_command().map(str::to_string)
                        } else {
                            return Err(
                                "현재 statusLine이 QuotaPacer 형태가 아니므로 수정하지 않았습니다."
                                    .to_string(),
                            );
                        };

                    apply_statusline_restore(root_obj, replacement.as_deref());
                    let serialized = serde_json::to_string_pretty(&root)
                        .map_err(|error| format!("설정 JSON을 직렬화할 수 없습니다: {error}"))?;

                    // Re-verify raw file bytes immediately before atomic write.
                    let latest_bytes = fs::read(settings_path).ok();
                    if latest_bytes != initial_bytes {
                        if attempt == 0 {
                            continue;
                        }
                        return Err(
                            "설정 파일이 동시에 변경되어 해제를 중단했습니다. 다시 시도해 주세요."
                                .to_string(),
                        );
                    }

                    write_file_atomically(settings_path, serialized.as_bytes())?;
                    state.profiles.remove(&profile_id);
                    save_state_file(&self.state_file_path(), &state)?;
                    return Ok(self.diagnose_path_with_state(settings_path, &state, now));
                }
            }
        }
        Err("설정 파일이 동시에 변경되어 해제를 완료하지 못했습니다.".to_string())
    }

    fn connect_profile_internal(
        &self,
        settings_path: &Path,
        now: i64,
        repair_only: bool,
    ) -> Result<StatusLineProfileView, String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "statusLine 잠금을 획득할 수 없습니다.".to_string())?;
        self.sync_stable_bridge_binary()?;
        let bridge_cmd_path = format_bridge_path_for_command(&self.stable_bridge_path)?;
        let profile_id = profile_key(settings_path);
        let config_dir = settings_path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut state = load_state_file(&self.state_file_path());

        self.connect_profile_with_hook(
            settings_path,
            &profile_id,
            &config_dir,
            &bridge_cmd_path,
            &mut state,
            now,
            repair_only,
            None::<fn(&Path)>,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn connect_profile_with_hook<F>(
        &self,
        settings_path: &Path,
        profile_id: &str,
        config_dir: &str,
        bridge_cmd_path: &str,
        state: &mut StatusLineStateFile,
        now: i64,
        repair_only: bool,
        mut before_recheck_hook: Option<F>,
    ) -> Result<StatusLineProfileView, String>
    where
        F: FnMut(&Path),
    {
        for attempt in 0..2 {
            let initial_bytes = fs::read(settings_path).ok();
            let view =
                self.diagnose_bytes_with_state(settings_path, initial_bytes.as_deref(), state, now);
            if view.status == StatusLineStatus::Blocked {
                return Err(
                    "정책 또는 disableAllHooks 설정으로 statusLine이 차단되어 있습니다."
                        .to_string(),
                );
            }
            if view.status == StatusLineStatus::Nested {
                return Err(
                    "다른 도구가 QuotaPacer 브리지를 감싸고 있어 설정을 변경하지 않습니다."
                        .to_string(),
                );
            }
            if repair_only && view.status != StatusLineStatus::ConnectedStale {
                return Ok(view);
            }

            let mut root = match initial_bytes.as_deref() {
                Some(bytes) if !bytes.iter().all(u8::is_ascii_whitespace) => {
                    serde_json::from_slice::<Value>(bytes)
                        .map_err(|error| format!("설정 JSON을 해석할 수 없습니다: {error}"))?
                }
                _ => Value::Object(Map::new()),
            };
            let Some(root_obj) = root.as_object_mut() else {
                return Err("설정 파일 루트가 JSON 객체가 아닙니다.".to_string());
            };

            let original_command = match view.status {
                StatusLineStatus::Absent => None,
                StatusLineStatus::External | StatusLineStatus::Displaced => {
                    view.current_command.clone()
                }
                StatusLineStatus::Connected | StatusLineStatus::ConnectedStale => {
                    view.decoded_original_command.clone()
                }
                StatusLineStatus::Nested | StatusLineStatus::Blocked => unreachable!(),
            };

            let installed_command = match &original_command {
                Some(original) => build_chain_command(bridge_cmd_path, original),
                None => build_sink_command(bridge_cmd_path),
            };

            apply_statusline_connect(root_obj, &installed_command);

            // Create backup before the very first write for this profile.
            let existing_record = state.profiles.get(profile_id).cloned();
            let backup_path = if let Some(existing_backup) = existing_record
                .as_ref()
                .and_then(|rec| rec.backup_path.clone())
            {
                Some(existing_backup)
            } else if let Some(bytes) = initial_bytes.as_deref() {
                let backup_file = self.backups_dir().join(format!(
                    "{}.settings.json.bak",
                    sanitize_filename(profile_id)
                ));
                write_file_atomically(&backup_file, bytes)?;
                Some(backup_file.to_string_lossy().into_owned())
            } else {
                None
            };

            let serialized = serde_json::to_string_pretty(&root)
                .map_err(|error| format!("설정 JSON을 직렬화할 수 없습니다: {error}"))?;

            if attempt == 0 {
                if let Some(hook) = before_recheck_hook.as_mut() {
                    hook(settings_path);
                }
            }

            // Re-read raw bytes right before writing; if concurrently modified, re-diagnose once.
            let latest_bytes = fs::read(settings_path).ok();
            if latest_bytes != initial_bytes {
                if attempt == 0 {
                    continue;
                }
                return Err(
                    "설정 파일이 동시에 변경되어 연결을 중단했습니다. 다시 시도해 주세요."
                        .to_string(),
                );
            }

            write_file_atomically(settings_path, serialized.as_bytes())?;

            let last_reconnected_at = if view.status == StatusLineStatus::Displaced {
                Some(now)
            } else {
                existing_record.and_then(|rec| rec.last_reconnected_at)
            };
            state.profiles.insert(
                profile_id.to_string(),
                ManagedProfileRecord {
                    profile_path: settings_path.to_string_lossy().into_owned(),
                    config_dir: config_dir.to_string(),
                    original_command,
                    installed_command,
                    bridge_path: bridge_cmd_path.to_string(),
                    bridge_version: BRIDGE_VERSION.to_string(),
                    connected_at: now,
                    last_reconnected_at,
                    backup_path,
                },
            );
            save_state_file(&self.state_file_path(), state)?;
            return Ok(self.diagnose_path_with_state(settings_path, state, now));
        }

        Err("설정 파일이 동시에 변경되어 연결을 완료하지 못했습니다.".to_string())
    }

    pub fn diagnose_path_with_state(
        &self,
        settings_path: &Path,
        state: &StatusLineStateFile,
        now: i64,
    ) -> StatusLineProfileView {
        let bytes = fs::read(settings_path).ok();
        self.diagnose_bytes_with_state(settings_path, bytes.as_deref(), state, now)
    }

    fn diagnose_bytes_with_state(
        &self,
        settings_path: &Path,
        raw_bytes: Option<&[u8]>,
        state: &StatusLineStateFile,
        now: i64,
    ) -> StatusLineProfileView {
        let profile_id = profile_key(settings_path);
        let config_dir = settings_path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parsed = raw_bytes.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
        let current_command = parsed
            .as_ref()
            .and_then(Value::as_object)
            .and_then(extract_statusline_command);
        let last_received_at = self.last_received_for_dir(&config_dir);
        let record = state.profiles.get(&profile_id);

        if let Some(reason) = detect_blocked_reason(parsed.as_ref(), &self.managed_locations) {
            let decoded = current_command
                .as_deref()
                .and_then(parse_bridge_command)
                .and_then(|kind| kind.original_command().map(str::to_string));
            return StatusLineProfileView {
                profile_id,
                settings_path: settings_path.to_string_lossy().into_owned(),
                config_dir,
                status: StatusLineStatus::Blocked,
                blocked_reason: Some(reason),
                decoded_original_command: decoded,
                current_command,
                ping_pong_detected: false,
                last_received_at,
            };
        }

        let Some(command) = current_command.clone() else {
            return StatusLineProfileView {
                profile_id,
                settings_path: settings_path.to_string_lossy().into_owned(),
                config_dir,
                status: StatusLineStatus::Absent,
                blocked_reason: None,
                decoded_original_command: None,
                current_command: None,
                ping_pong_detected: false,
                last_received_at,
            };
        };

        if let Some(parsed_bridge) = parse_bridge_command(&command) {
            let expected_path = format_bridge_path_for_command(&self.stable_bridge_path).ok();
            let path_matches = expected_path.as_deref() == Some(parsed_bridge.bridge_path());
            let binary_exists = self.stable_bridge_path.is_file();
            let version_matches = record
                .map(|rec| rec.bridge_version == BRIDGE_VERSION)
                .unwrap_or(true);
            let status = if path_matches && binary_exists && version_matches {
                StatusLineStatus::Connected
            } else {
                StatusLineStatus::ConnectedStale
            };
            return StatusLineProfileView {
                profile_id,
                settings_path: settings_path.to_string_lossy().into_owned(),
                config_dir,
                status,
                blocked_reason: None,
                decoded_original_command: parsed_bridge.original_command().map(str::to_string),
                current_command: Some(command),
                ping_pong_detected: false,
                last_received_at,
            };
        }

        if contains_bridge_invocation(&command) {
            return StatusLineProfileView {
                profile_id,
                settings_path: settings_path.to_string_lossy().into_owned(),
                config_dir,
                status: StatusLineStatus::Nested,
                blocked_reason: None,
                decoded_original_command: None,
                current_command: Some(command),
                ping_pong_detected: false,
                last_received_at,
            };
        }

        if let Some(record) = record {
            let ping_pong_detected = record.last_reconnected_at.is_some_and(|reconnected_at| {
                now.saturating_sub(reconnected_at) <= PING_PONG_WINDOW_SECONDS
            });
            return StatusLineProfileView {
                profile_id,
                settings_path: settings_path.to_string_lossy().into_owned(),
                config_dir,
                status: StatusLineStatus::Displaced,
                blocked_reason: None,
                decoded_original_command: record.original_command.clone(),
                current_command: Some(command),
                ping_pong_detected,
                last_received_at,
            };
        }

        StatusLineProfileView {
            profile_id,
            settings_path: settings_path.to_string_lossy().into_owned(),
            config_dir,
            status: StatusLineStatus::External,
            blocked_reason: None,
            decoded_original_command: Some(command.clone()),
            current_command: Some(command),
            ping_pong_detected: false,
            last_received_at,
        }
    }

    pub fn sync_stable_bridge_binary(&self) -> Result<(), String> {
        let source = self
            .locate_bundled_bridge_source()
            .ok_or_else(|| "번들된 quotapacer-bridge 바이너리를 찾을 수 없습니다.".to_string())?;
        let source_bytes = fs::read(&source)
            .map_err(|error| format!("브리지 바이너리를 읽을 수 없습니다: {error}"))?;
        if let Ok(existing_bytes) = fs::read(&self.stable_bridge_path) {
            if existing_bytes == source_bytes {
                return Ok(());
            }
        }
        write_file_atomically(&self.stable_bridge_path, &source_bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&self.stable_bridge_path)
                .map_err(|error| format!("권한을 읽을 수 없습니다: {error}"))?
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&self.stable_bridge_path, perms)
                .map_err(|error| format!("실행 권한을 설정할 수 없습니다: {error}"))?;
        }
        Ok(())
    }

    fn locate_bundled_bridge_source(&self) -> Option<PathBuf> {
        if let Some(override_path) = &self.bridge_source_override {
            return override_path.is_file().then(|| override_path.clone());
        }
        let exe_name = if cfg!(windows) {
            format!("{BRIDGE_BINARY_STEM}.exe")
        } else {
            BRIDGE_BINARY_STEM.to_string()
        };
        if let Ok(current_exe) = env::current_exe() {
            if let Some(dir) = current_exe.parent() {
                let sidecar = dir.join(&exe_name);
                if sidecar.is_file() {
                    return Some(sidecar);
                }
            }
        }
        let manifest_binaries = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("binaries");
        if let Ok(entries) = fs::read_dir(manifest_binaries) {
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if path.is_file()
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(BRIDGE_BINARY_STEM))
                {
                    return Some(path);
                }
            }
        }
        None
    }
}

fn apply_statusline_connect(root_obj: &mut Map<String, Value>, installed_command: &str) {
    if let Some(status_line) = root_obj
        .get_mut("statusLine")
        .and_then(Value::as_object_mut)
    {
        if !status_line.contains_key("type") {
            status_line.insert("type".to_string(), Value::String("command".to_string()));
        }
        status_line.insert(
            "command".to_string(),
            Value::String(installed_command.to_string()),
        );
    } else {
        let mut obj = Map::new();
        obj.insert("type".to_string(), Value::String("command".to_string()));
        obj.insert(
            "command".to_string(),
            Value::String(installed_command.to_string()),
        );
        root_obj.insert("statusLine".to_string(), Value::Object(obj));
    }
}

fn extract_statusline_command(root_obj: &Map<String, Value>) -> Option<String> {
    root_obj
        .get("statusLine")
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("command"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn profile_key(settings_path: &Path) -> String {
    normalize_config_dir(&settings_path.to_string_lossy())
}

fn sanitize_filename(input: &str) -> String {
    input
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-statusline-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setup_test_env(
        label: &str,
    ) -> (
        PathBuf,
        PathBuf,
        PathBuf,
        ManagedSettingsLocations,
        StatusLineManager,
    ) {
        let root = unique_dir(label);
        let app_dir = root.join("app");
        let claude_dir = root.join("claude");
        let managed_dir = root.join("managed");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&claude_dir).unwrap();
        fs::create_dir_all(managed_dir.join("managed-settings.d")).unwrap();

        let source_bridge = root.join(if cfg!(windows) {
            "quotapacer-bridge.exe"
        } else {
            "quotapacer-bridge"
        });
        fs::write(&source_bridge, b"fake-bridge-binary-v1").unwrap();

        let stable_bridge = root.join("stable").join(if cfg!(windows) {
            "quotapacer-bridge.exe"
        } else {
            "quotapacer-bridge"
        });
        let settings_path = claude_dir.join("settings.json");
        let managed = ManagedSettingsLocations {
            file_path: managed_dir.join("managed-settings.json"),
            drop_in_dir: managed_dir.join("managed-settings.d"),
        };
        let manager = StatusLineManager::for_test(
            app_dir,
            stable_bridge.clone(),
            source_bridge,
            managed.clone(),
            vec![settings_path.clone()],
        );
        (root, settings_path, stable_bridge, managed, manager)
    }

    #[test]
    fn diagnoses_all_seven_states_including_managed_and_disable_all_hooks() {
        let (root, settings_path, stable_bridge, managed, manager) = setup_test_env("7-states");
        manager.sync_stable_bridge_binary().unwrap();
        let bridge_cmd = format_bridge_path_for_command(&stable_bridge).unwrap();

        // 1. absent (missing file)
        assert_eq!(manager.list_profiles()[0].status, StatusLineStatus::Absent);

        // 2. external
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"node custom-status.js"}}"#,
        )
        .unwrap();
        assert_eq!(
            manager.list_profiles()[0].status,
            StatusLineStatus::External
        );

        // 3. connected
        let connected = manager.connect_profile(&settings_path).unwrap();
        assert_eq!(connected.status, StatusLineStatus::Connected);
        assert_eq!(
            connected.decoded_original_command.as_deref(),
            Some("node custom-status.js")
        );

        // 4. connected-stale (bridge path moved)
        let moved_cmd =
            build_chain_command("C:/OldPath/quotapacer-bridge.exe", "node custom-status.js");
        fs::write(
            &settings_path,
            format!(r#"{{"statusLine":{{"type":"command","command":"{moved_cmd}"}}}}"#),
        )
        .unwrap();
        assert_eq!(
            manager.list_profiles()[0].status,
            StatusLineStatus::ConnectedStale
        );

        // 5. nested (another tool wrapped our bridge)
        let wrapped = format!("other-wrapper && {bridge_cmd} statusline --sink");
        fs::write(
            &settings_path,
            format!(r#"{{"statusLine":{{"type":"command","command":"{wrapped}"}}}}"#),
        )
        .unwrap();
        assert_eq!(manager.list_profiles()[0].status, StatusLineStatus::Nested);

        // 6. displaced (previously managed, replaced by external command)
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"other-tool-reclaimed"}}"#,
        )
        .unwrap();
        let displaced = manager.list_profiles()[0].clone();
        assert_eq!(displaced.status, StatusLineStatus::Displaced);
        assert!(!displaced.ping_pong_detected);

        // 7a. blocked via user disableAllHooks
        fs::write(
            &settings_path,
            r#"{"disableAllHooks":true,"statusLine":{"type":"command","command":"node a.js"}}"#,
        )
        .unwrap();
        let blocked_user = manager.list_profiles()[0].clone();
        assert_eq!(blocked_user.status, StatusLineStatus::Blocked);
        assert_eq!(
            blocked_user.blocked_reason,
            Some(BlockedReason::DisableAllHooks)
        );

        // 7b. blocked via managed allowManagedHooksOnly
        fs::write(&settings_path, r#"{}"#).unwrap();
        fs::write(&managed.file_path, r#"{"allowManagedHooksOnly":true}"#).unwrap();
        let blocked_managed = manager.list_profiles()[0].clone();
        assert_eq!(blocked_managed.status, StatusLineStatus::Blocked);
        assert_eq!(
            blocked_managed.blocked_reason,
            Some(BlockedReason::AllowManagedHooksOnly)
        );

        // 7c. blocked via managed-settings.d statusLine
        fs::remove_file(&managed.file_path).unwrap();
        fs::write(
            managed.drop_in_dir.join("10-statusline.json"),
            r#"{"statusLine":{"type":"command","command":"corp-statusline"}}"#,
        )
        .unwrap();
        let blocked_dropin = manager.list_profiles()[0].clone();
        assert_eq!(blocked_dropin.status, StatusLineStatus::Blocked);
        assert_eq!(
            blocked_dropin.blocked_reason,
            Some(BlockedReason::ManagedStatusLine)
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn preserves_key_order_extra_fields_creates_backup_and_omits_refresh_interval_on_sink() {
        let (root, settings_path, _stable_bridge, _managed, manager) =
            setup_test_env("preserve-order");
        let original = r#"{
  "zKey": 1,
  "statusLine": {
    "type": "command",
    "command": "node my-status.js --flag",
    "padding": 4,
    "refreshInterval": 5,
    "hideVimModeIndicator": true
  },
  "aKey": "keep-order"
}"#;
        fs::write(&settings_path, original).unwrap();

        let view = manager.connect_profile(&settings_path).unwrap();
        assert_eq!(view.status, StatusLineStatus::Connected);

        let after_str = fs::read_to_string(&settings_path).unwrap();
        let after: Value = serde_json::from_str(&after_str).unwrap();
        let top_keys: Vec<&String> = after.as_object().unwrap().keys().collect();
        assert_eq!(top_keys, vec!["zKey", "statusLine", "aKey"]);
        assert_eq!(after["statusLine"]["padding"], 4);
        assert_eq!(after["statusLine"]["refreshInterval"], 5);
        assert_eq!(after["statusLine"]["hideVimModeIndicator"], true);

        // Backup contains the exact original bytes.
        let state = load_state_file(&manager.state_file_path());
        let record = state.profiles.values().next().unwrap();
        let backup = record.backup_path.as_ref().unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), original);

        // Fresh --sink must NOT inject refreshInterval.
        let sink_path = root.join("claude").join("sink-only.json");
        fs::write(&sink_path, r#"{"first":true,"second":2}"#).unwrap();
        let sink_view = manager.connect_profile(&sink_path).unwrap();
        assert_eq!(sink_view.status, StatusLineStatus::Connected);
        let sink_json: Value =
            serde_json::from_str(&fs::read_to_string(&sink_path).unwrap()).unwrap();
        assert!(sink_json["statusLine"].get("refreshInterval").is_none());
        let sink_keys: Vec<&String> = sink_json.as_object().unwrap().keys().collect();
        assert_eq!(sink_keys, vec!["first", "second", "statusLine"]);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_modification_before_write_triggers_single_rediagnosis() {
        let (root, settings_path, stable_bridge, _managed, manager) =
            setup_test_env("concurrent-modify");
        manager.sync_stable_bridge_binary().unwrap();
        let bridge_cmd = format_bridge_path_for_command(&stable_bridge).unwrap();
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"initial-cmd"}}"#,
        )
        .unwrap();

        let profile_id = profile_key(&settings_path);
        let config_dir = settings_path
            .parent()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mut state = load_state_file(&manager.state_file_path());

        // Simulate concurrent writer changing the external command right before our atomic write.
        let view = manager
            .connect_profile_with_hook(
                &settings_path,
                &profile_id,
                &config_dir,
                &bridge_cmd,
                &mut state,
                1_000,
                false,
                Some(|path: &Path| {
                    fs::write(
                        path,
                        r#"{"statusLine":{"type":"command","command":"concurrently-updated-cmd"}}"#,
                    )
                    .unwrap();
                }),
            )
            .unwrap();
        assert_eq!(view.status, StatusLineStatus::Connected);
        assert_eq!(
            view.decoded_original_command.as_deref(),
            Some("concurrently-updated-cmd")
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ping_pong_detected_within_24h_after_reconnect_without_auto_reclaiming() {
        let (root, settings_path, _stable_bridge, _managed, manager) = setup_test_env("ping-pong");
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"tool-a"}}"#,
        )
        .unwrap();

        // Initial connect at t=1000
        manager.connect_profile_at(&settings_path, 1_000).unwrap();

        // External tool displaces us -> Displaced (not ping-pong yet)
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"tool-a-reclaimed"}}"#,
        )
        .unwrap();
        let state = load_state_file(&manager.state_file_path());
        let first_displaced = manager.diagnose_path_with_state(&settings_path, &state, 2_000);
        assert_eq!(first_displaced.status, StatusLineStatus::Displaced);
        assert!(!first_displaced.ping_pong_detected);

        // Startup repair must NOT auto-reclaim displaced files.
        manager.startup_sync_and_repair();
        assert!(fs::read_to_string(&settings_path)
            .unwrap()
            .contains("tool-a-reclaimed"));

        // User explicitly reconnects at t=3000 -> records last_reconnected_at
        manager.connect_profile_at(&settings_path, 3_000).unwrap();

        // Displaced again 1 hour later (t=6600) -> ping_pong_detected == true!
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"tool-a-reclaimed-again"}}"#,
        )
        .unwrap();
        let state_after = load_state_file(&manager.state_file_path());
        let second_displaced =
            manager.diagnose_path_with_state(&settings_path, &state_after, 6_600);
        assert_eq!(second_displaced.status, StatusLineStatus::Displaced);
        assert!(second_displaced.ping_pong_detected);

        // Startup sync still never auto-reclaims!
        manager.startup_sync_and_repair();
        assert!(fs::read_to_string(&settings_path)
            .unwrap()
            .contains("tool-a-reclaimed-again"));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn disconnect_restores_exact_peels_modified_inner_and_refuses_unowned() {
        let (root, settings_path, stable_bridge, _managed, manager) = setup_test_env("disconnect");
        fs::write(
            &settings_path,
            r#"{"keep":1,"statusLine":{"type":"command","command":"orig-cmd","padding":1}}"#,
        )
        .unwrap();

        // 1. Exact restore
        manager.connect_profile(&settings_path).unwrap();
        let disconnected = manager.disconnect_profile(&settings_path).unwrap();
        assert_eq!(disconnected.status, StatusLineStatus::External);
        let restored: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(restored["statusLine"]["command"], "orig-cmd");
        assert_eq!(restored["statusLine"]["padding"], 1);

        // 2. Inner command changed inside our bridge form -> peel only our layer
        manager.connect_profile(&settings_path).unwrap();
        let bridge_cmd = format_bridge_path_for_command(&stable_bridge).unwrap();
        let modified_inner = build_chain_command(&bridge_cmd, "updated-inner-cmd");
        fs::write(
            &settings_path,
            format!(
                r#"{{"keep":1,"statusLine":{{"type":"command","command":"{modified_inner}"}}}}"#
            ),
        )
        .unwrap();
        manager.disconnect_profile(&settings_path).unwrap();
        let peeled: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(peeled["statusLine"]["command"], "updated-inner-cmd");

        // 3. Refuses nested/external/displaced without touching file
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"untouched-external"}}"#,
        )
        .unwrap();
        assert!(manager.disconnect_profile(&settings_path).is_err());
        assert!(fs::read_to_string(&settings_path)
            .unwrap()
            .contains("untouched-external"));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn startup_auto_repairs_connected_stale_only_for_consented_files() {
        let (root, settings_path, stable_bridge, _managed, manager) =
            setup_test_env("startup-repair");
        fs::write(
            &settings_path,
            r#"{"statusLine":{"type":"command","command":"my-cmd"}}"#,
        )
        .unwrap();
        manager.connect_profile(&settings_path).unwrap();

        // Simulate stale path after moving installation
        let stale_cmd = build_chain_command("C:/MovedOld/quotapacer-bridge.exe", "my-cmd");
        fs::write(
            &settings_path,
            format!(r#"{{"statusLine":{{"type":"command","command":"{stale_cmd}"}}}}"#),
        )
        .unwrap();
        assert_eq!(
            manager.list_profiles()[0].status,
            StatusLineStatus::ConnectedStale
        );

        manager.startup_sync_and_repair();
        let after = manager.list_profiles()[0].clone();
        assert_eq!(after.status, StatusLineStatus::Connected);
        assert_eq!(after.decoded_original_command.as_deref(), Some("my-cmd"));
        let expected_bridge = format_bridge_path_for_command(&stable_bridge).unwrap();
        assert!(after.current_command.unwrap().starts_with(&expected_bridge));

        let _ = fs::remove_dir_all(root);
    }
}
