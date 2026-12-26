use crate::usage::ProviderId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_OVERLAY_OPACITY: u8 = 100;
pub const MIN_OVERLAY_OPACITY: u8 = 40;
pub const SETTINGS_SCHEMA_VERSION: u32 = 5;

static ATOMIC_WRITE_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn write_file_atomically(path: &Path, contents: &[u8]) -> Result<(), String> {
    if path.is_dir() {
        return Err(format!("대상 경로가 디렉터리입니다: {}", path.display()));
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| format!("폴더를 만들 수 없습니다: {error}"))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let nonce = ATOMIC_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = path.with_file_name(format!(".{file_name}.{}.{nonce}.tmp", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("임시 파일을 쓸 수 없습니다: {error}"));
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("파일을 저장할 수 없습니다: {error}"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Ko,
    En,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OverlaySize {
    Small,
    #[default]
    Middle,
    Large,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceSettings {
    #[serde(default = "default_weekday_weights")]
    pub weekday_weights: [u8; 7],
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditableProviderSettings {
    pub provider: ProviderId,
    pub enabled: bool,
    pub executable_path: Option<String>,
    pub notifications_enabled: bool,
    #[serde(default)]
    pub oauth_consent: bool,
    #[serde(default)]
    pub hidden_scopes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditableSettings {
    pub pace_settings: PaceSettings,
    pub providers: Vec<EditableProviderSettings>,
    pub overlay_opacity: u8,
    pub language: Language,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayAppearanceSettings {
    pub overlay_opacity: u8,
}

impl EditableSettings {
    pub fn validate(&self) -> Result<(), String> {
        self.pace_settings.validate()?;
        validate_overlay_opacity(self.overlay_opacity)
    }
}

impl Default for PaceSettings {
    fn default() -> Self {
        Self {
            weekday_weights: default_weekday_weights(),
        }
    }
}

impl PaceSettings {
    pub fn validate(&self) -> Result<(), String> {
        if self.weekday_weights.iter().any(|weight| *weight > 10) {
            return Err("요일별 사용 강도는 0~10 사이여야 합니다.".to_string());
        }
        if self.weekday_weights.iter().all(|weight| *weight == 0) {
            return Err("최소 한 요일의 사용 강도는 1 이상이어야 합니다.".to_string());
        }
        Ok(())
    }
}

fn default_weekday_weights() -> [u8; 7] {
    [5; 7]
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub executable_path: Option<String>,
    #[serde(default)]
    pub initial_scan_completed: bool,
    #[serde(default)]
    pub notifications_enabled: bool,
    #[serde(default)]
    pub oauth_consent: bool,
    #[serde(default)]
    pub hidden_scopes: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProvidersSettings {
    #[serde(default)]
    pub codex: ProviderSettings,
    #[serde(default, alias = "claudeCode")]
    pub claude_code: ProviderSettings,
    #[serde(default)]
    pub antigravity: ProviderSettings,
}

impl ProvidersSettings {
    pub fn get(&self, provider: ProviderId) -> &ProviderSettings {
        match provider {
            ProviderId::Codex => &self.codex,
            ProviderId::ClaudeCode => &self.claude_code,
            ProviderId::Antigravity => &self.antigravity,
        }
    }

    pub fn get_mut(&mut self, provider: ProviderId) -> &mut ProviderSettings {
        match provider {
            ProviderId::Codex => &mut self.codex,
            ProviderId::ClaudeCode => &mut self.claude_code,
            ProviderId::Antigravity => &mut self.antigravity,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub providers: ProvidersSettings,
    /// Providers the user wants on the overlay, in the fixed registry order.
    /// Disabled providers may stay in this list so they reappear once enabled.
    #[serde(default = "default_display_providers")]
    pub display_providers: Vec<ProviderId>,
    pub window_position: Option<StoredPosition>,
    #[serde(default)]
    pub overlay_size: OverlaySize,
    #[serde(default = "default_overlay_opacity")]
    pub overlay_opacity: u8,
    #[serde(default)]
    pub pace: PaceSettings,
    #[serde(default)]
    pub language: Language,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            providers: ProvidersSettings::default(),
            display_providers: default_display_providers(),
            window_position: None,
            overlay_size: OverlaySize::default(),
            overlay_opacity: DEFAULT_OVERLAY_OPACITY,
            pace: PaceSettings::default(),
            language: Language::default(),
        }
    }
}

impl AppSettings {
    fn enabled_providers(&self) -> Vec<ProviderId> {
        ProviderId::REGISTERED
            .into_iter()
            .filter(|&provider| self.providers.get(provider).enabled)
            .collect()
    }
}

/// Returns `providers` in the fixed registry order (Codex → Claude Code → Antigravity)
/// without duplicates.
pub fn normalize_display_providers(providers: &[ProviderId]) -> Vec<ProviderId> {
    ProviderId::REGISTERED
        .into_iter()
        .filter(|provider| providers.contains(provider))
        .collect()
}

/// The providers actually drawn on the overlay: the saved set limited to enabled
/// providers. When nothing overlaps but some provider is enabled, every enabled
/// provider is shown while the saved value stays untouched.
pub fn effective_display_providers(
    saved: &[ProviderId],
    enabled: &[ProviderId],
) -> Vec<ProviderId> {
    let enabled = normalize_display_providers(enabled);
    let intersection = enabled
        .iter()
        .copied()
        .filter(|provider| saved.contains(provider))
        .collect::<Vec<_>>();
    if intersection.is_empty() {
        enabled
    } else {
        intersection
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayToggleError {
    LastVisibleProvider,
    ProviderDisabled,
}

impl DisplayToggleError {
    pub fn message(self) -> &'static str {
        match self {
            Self::LastVisibleProvider => "마지막으로 표시 중인 서비스는 숨길 수 없습니다.",
            Self::ProviderDisabled => "꺼진 서비스는 표시 대상으로 선택할 수 없습니다.",
        }
    }
}

/// Computes the saved display set after showing or hiding `provider`.
///
/// The toggle always operates on what the user currently sees. When the saved set is
/// only a fallback (no overlap with enabled providers) the visible set is materialized
/// first so hiding one provider does not snap back to "everything". Saved entries for
/// disabled providers are preserved so they reappear when enabled again.
pub fn next_display_providers(
    saved: &[ProviderId],
    enabled: &[ProviderId],
    provider: ProviderId,
    visible: bool,
) -> Result<Vec<ProviderId>, DisplayToggleError> {
    let effective = effective_display_providers(saved, enabled);
    if !enabled.contains(&provider) {
        return if visible {
            Err(DisplayToggleError::ProviderDisabled)
        } else {
            Ok(normalize_display_providers(saved))
        };
    }
    let mut base = effective.clone();
    base.extend(
        saved
            .iter()
            .copied()
            .filter(|saved_provider| !enabled.contains(saved_provider)),
    );
    if visible {
        base.push(provider);
    } else {
        if effective == [provider] {
            return Err(DisplayToggleError::LastVisibleProvider);
        }
        base.retain(|candidate| *candidate != provider);
    }
    Ok(normalize_display_providers(&base))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPaceSettings {
    #[serde(default = "default_weekday_weights")]
    weekday_weights: [u8; 7],
    #[serde(default)]
    os_notifications_enabled: bool,
}

impl Default for RawPaceSettings {
    fn default() -> Self {
        Self {
            weekday_weights: default_weekday_weights(),
            os_notifications_enabled: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAppSettings {
    schema_version: Option<u32>,
    #[serde(default)]
    codex_executable: Option<String>,
    #[serde(default)]
    providers: ProvidersSettings,
    /// v5+. Unknown entries are skipped so a newer file never breaks an older build.
    #[serde(default)]
    display_providers: Option<Vec<serde_json::Value>>,
    // v4 fields (`displayProvider`, `largeProviderFilter`, `largePlanVisualization`) are
    // accepted and dropped: serde ignores unknown keys, so they need no declaration.
    window_position: Option<StoredPosition>,
    #[serde(default)]
    overlay_size: OverlaySize,
    #[serde(default = "default_overlay_opacity")]
    overlay_opacity: u8,
    #[serde(default)]
    pace: RawPaceSettings,
    #[serde(default)]
    language: Language,
}

fn parse_and_migrate_settings(contents: &str) -> Result<(AppSettings, bool), serde_json::Error> {
    let raw: RawAppSettings = serde_json::from_str(contents)?;
    let version = raw.schema_version.unwrap_or(1);
    let mut providers = raw.providers;
    let migrated = if version < 2 {
        let legacy_codex_executable = normalize_executable_path(raw.codex_executable);
        if let Some(path) = legacy_codex_executable {
            providers.codex = ProviderSettings {
                enabled: true,
                executable_path: Some(path),
                initial_scan_completed: true,
                notifications_enabled: raw.pace.os_notifications_enabled,
                oauth_consent: false,
                hidden_scopes: Vec::new(),
            };
        } else {
            providers.codex = ProviderSettings {
                enabled: false,
                executable_path: None,
                initial_scan_completed: false,
                notifications_enabled: raw.pace.os_notifications_enabled,
                oauth_consent: false,
                hidden_scopes: Vec::new(),
            };
        }
        providers.claude_code = ProviderSettings {
            enabled: false,
            executable_path: None,
            initial_scan_completed: false,
            notifications_enabled: false,
            oauth_consent: false,
            hidden_scopes: Vec::new(),
        };
        providers.antigravity = ProviderSettings {
            enabled: false,
            executable_path: None,
            initial_scan_completed: false,
            notifications_enabled: false,
            oauth_consent: false,
            hidden_scopes: Vec::new(),
        };
        true
    } else if version < 3 {
        providers.codex.notifications_enabled = raw.pace.os_notifications_enabled;
        providers.claude_code.notifications_enabled = false;
        providers.antigravity.notifications_enabled = false;
        providers.codex.oauth_consent = false;
        providers.claude_code.oauth_consent = false;
        providers.antigravity.oauth_consent = false;
        true
    } else {
        // v3 -> v4: `oauth_consent` defaults to false via serde without altering existing fields.
        // v4 -> v5: handled below (display set replaces displayProvider/largeProviderFilter).
        version < SETTINGS_SCHEMA_VERSION
    };

    for provider in ProviderId::REGISTERED {
        let entry = providers.get_mut(provider);
        entry.hidden_scopes = normalize_hidden_scopes(&entry.hidden_scopes);
    }

    let parsed_display_providers = raw.display_providers.map(|values| {
        values
            .into_iter()
            .filter_map(|value| serde_json::from_value::<ProviderId>(value).ok())
            .collect::<Vec<_>>()
    });
    let mut settings = AppSettings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        providers,
        display_providers: Vec::new(),
        window_position: raw.window_position,
        overlay_size: raw.overlay_size,
        overlay_opacity: normalize_overlay_opacity(raw.overlay_opacity),
        pace: PaceSettings {
            weekday_weights: raw.pace.weekday_weights,
        },
        language: raw.language,
    };
    let display_migrated = match parsed_display_providers {
        Some(saved) if version >= 5 => {
            let normalized = normalize_display_providers(&saved);
            if normalized.is_empty() {
                settings.display_providers = default_display_providers();
                true
            } else {
                let changed = normalized != saved;
                settings.display_providers = normalized;
                changed
            }
        }
        _ => {
            // v4 -> v5: start from every enabled provider so multi-provider users see all
            // of them; with nothing enabled keep the full registry so a provider shows up
            // as soon as it is turned on.
            let enabled = settings.enabled_providers();
            settings.display_providers = if enabled.is_empty() {
                default_display_providers()
            } else {
                enabled
            };
            true
        }
    };
    Ok((settings, migrated || display_migrated))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone)]
pub struct SettingsStore {
    path: PathBuf,
    value: Arc<Mutex<AppSettings>>,
}

impl SettingsStore {
    pub fn load(path: PathBuf) -> Self {
        let (value, migrated) = fs::read_to_string(&path)
            .ok()
            .and_then(|contents| parse_and_migrate_settings(&contents).ok())
            .unwrap_or_else(|| (AppSettings::default(), false));
        let store = Self {
            path,
            value: Arc::new(Mutex::new(value.clone())),
        };
        if migrated {
            let _ = store.save_locked(&value);
        }
        store
    }

    pub fn provider(&self, provider: ProviderId) -> ProviderSettings {
        self.value
            .lock()
            .map(|value| value.providers.get(provider).clone())
            .unwrap_or_default()
    }

    pub fn hidden_scopes_map(&self) -> HashMap<ProviderId, Vec<String>> {
        self.value
            .lock()
            .map(|value| {
                ProviderId::REGISTERED
                    .into_iter()
                    .map(|provider| {
                        (
                            provider,
                            normalize_hidden_scopes(&value.providers.get(provider).hidden_scopes),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn provider_executable(&self, provider: ProviderId) -> Option<PathBuf> {
        self.value.lock().ok().and_then(|value| {
            value
                .providers
                .get(provider)
                .executable_path
                .as_ref()
                .map(PathBuf::from)
        })
    }

    pub fn set_provider_enabled(&self, provider: ProviderId, enabled: bool) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        let was_enabled = next.providers.get(provider).enabled;
        let target = next.providers.get_mut(provider);
        target.enabled = enabled;
        target.initial_scan_completed = true;
        if enabled && !was_enabled {
            include_display_provider(&mut next, provider);
        }
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    #[cfg(test)]
    pub fn set_provider_oauth_consent(
        &self,
        provider: ProviderId,
        consented: bool,
    ) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        let target = next.providers.get_mut(provider);
        target.oauth_consent = consented;
        target.initial_scan_completed = true;
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    pub fn set_provider_executable(
        &self,
        provider: ProviderId,
        path: Option<PathBuf>,
    ) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.providers.get_mut(provider).executable_path = normalize_executable_path(
            path.as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
        );
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    pub fn display_providers(&self) -> Vec<ProviderId> {
        self.value
            .lock()
            .map(|value| value.display_providers.clone())
            .unwrap_or_else(|_| default_display_providers())
    }

    /// Shows or hides one provider on the overlay. The last visible provider is
    /// protected so the overlay never ends up empty while services are enabled.
    pub fn set_display_provider_visible(
        &self,
        provider: ProviderId,
        visible: bool,
    ) -> Result<Vec<ProviderId>, String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let enabled = value.enabled_providers();
        let saved = next_display_providers(&value.display_providers, &enabled, provider, visible)
            .map_err(|error| error.message().to_string())?;
        if saved == value.display_providers {
            return Ok(saved);
        }
        let mut next = value.clone();
        next.display_providers = saved.clone();
        self.save_locked(&next)?;
        *value = next;
        Ok(saved)
    }

    pub fn ensure_initial_scan<F>(&self, provider: ProviderId, scan: F) -> Result<bool, String>
    where
        F: FnOnce() -> bool,
    {
        {
            let value = self
                .value
                .lock()
                .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
            let current = value.providers.get(provider);
            if current.initial_scan_completed {
                return Ok(current.enabled);
            }
        }

        let detected = scan();
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        if value.providers.get(provider).initial_scan_completed {
            return Ok(value.providers.get(provider).enabled);
        }
        let mut next = value.clone();
        let target = next.providers.get_mut(provider);
        target.enabled = detected;
        target.initial_scan_completed = true;
        if detected {
            include_display_provider(&mut next, provider);
        }
        self.save_locked(&next)?;
        *value = next;
        Ok(detected)
    }

    pub fn window_position(&self) -> Option<StoredPosition> {
        self.value
            .lock()
            .ok()
            .and_then(|value| value.window_position)
    }

    pub fn set_window_position(&self, position: StoredPosition) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.window_position = Some(position);
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    pub fn overlay_size(&self) -> OverlaySize {
        self.value
            .lock()
            .map(|value| value.overlay_size)
            .unwrap_or_default()
    }

    pub fn set_overlay_size(&self, size: OverlaySize) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.overlay_size = size;
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    pub fn editable_settings(&self) -> EditableSettings {
        self.value
            .lock()
            .map(|value| editable_from_app(&value))
            .unwrap_or_else(|_| editable_from_app(&AppSettings::default()))
    }

    pub fn overlay_appearance(&self) -> OverlayAppearanceSettings {
        self.value
            .lock()
            .map(|value| OverlayAppearanceSettings {
                overlay_opacity: value.overlay_opacity,
            })
            .unwrap_or(OverlayAppearanceSettings {
                overlay_opacity: DEFAULT_OVERLAY_OPACITY,
            })
    }

    pub fn set_editable_settings(
        &self,
        settings: EditableSettings,
    ) -> Result<EditableSettings, String> {
        settings.validate()?;
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.pace = settings.pace_settings.clone();
        next.overlay_opacity = settings.overlay_opacity;
        next.language = settings.language;
        for provider_draft in &settings.providers {
            let target = next.providers.get_mut(provider_draft.provider);
            let newly_enabled = provider_draft.enabled && !target.enabled;
            if target.enabled != provider_draft.enabled {
                target.enabled = provider_draft.enabled;
                target.initial_scan_completed = true;
            }
            if newly_enabled {
                include_display_provider(&mut next, provider_draft.provider);
            }
            let target = next.providers.get_mut(provider_draft.provider);
            target.executable_path =
                normalize_executable_path(provider_draft.executable_path.clone());
            target.notifications_enabled = provider_draft.notifications_enabled;
            target.oauth_consent = provider_draft.oauth_consent;
            target.hidden_scopes = normalize_hidden_scopes(&provider_draft.hidden_scopes);
        }
        self.save_locked(&next)?;
        let saved = editable_from_app(&next);
        *value = next;
        Ok(saved)
    }

    pub fn pace_settings(&self) -> PaceSettings {
        self.value
            .lock()
            .map(|value| value.pace.clone())
            .unwrap_or_default()
    }

    pub fn language(&self) -> Language {
        self.value
            .lock()
            .map(|value| value.language)
            .unwrap_or_default()
    }

    fn save_locked(&self, value: &AppSettings) -> Result<(), String> {
        let contents = serde_json::to_string_pretty(value)
            .map_err(|error| format!("설정을 직렬화할 수 없습니다: {error}"))?;
        write_file_atomically(&self.path, contents.as_bytes())
            .map_err(|error| format!("설정을 저장할 수 없습니다: {error}"))
    }
}

fn editable_from_app(app: &AppSettings) -> EditableSettings {
    EditableSettings {
        pace_settings: app.pace.clone(),
        providers: ProviderId::REGISTERED
            .into_iter()
            .map(|provider| {
                let entry = app.providers.get(provider);
                EditableProviderSettings {
                    provider,
                    enabled: entry.enabled,
                    executable_path: entry.executable_path.clone(),
                    notifications_enabled: entry.notifications_enabled,
                    oauth_consent: entry.oauth_consent,
                    hidden_scopes: normalize_hidden_scopes(&entry.hidden_scopes),
                }
            })
            .collect(),
        overlay_opacity: app.overlay_opacity,
        language: app.language,
    }
}

pub fn normalize_hidden_scopes(scopes: &[String]) -> Vec<String> {
    let mut normalized = scopes
        .iter()
        .map(|scope| scope.trim())
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    normalized.sort_by(|left, right| {
        left.to_ascii_lowercase()
            .cmp(&right.to_ascii_lowercase())
            .then_with(|| left.cmp(right))
    });
    normalized.dedup();
    normalized
}

fn normalize_executable_path(path: Option<String>) -> Option<String> {
    path.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn default_display_providers() -> Vec<ProviderId> {
    ProviderId::REGISTERED.to_vec()
}

/// A provider the user just turned on is shown right away; hiding it again is one click.
fn include_display_provider(settings: &mut AppSettings, provider: ProviderId) {
    if !settings.display_providers.contains(&provider) {
        let mut next = settings.display_providers.clone();
        next.push(provider);
        settings.display_providers = normalize_display_providers(&next);
    }
}

const fn default_schema_version() -> u32 {
    SETTINGS_SCHEMA_VERSION
}

const fn default_overlay_opacity() -> u8 {
    DEFAULT_OVERLAY_OPACITY
}

fn normalize_overlay_opacity(opacity: u8) -> u8 {
    opacity.clamp(MIN_OVERLAY_OPACITY, 100)
}

pub fn validate_overlay_opacity(opacity: u8) -> Result<(), String> {
    if (MIN_OVERLAY_OPACITY..=100).contains(&opacity) {
        Ok(())
    } else {
        Err(format!(
            "오버레이 투명도는 {MIN_OVERLAY_OPACITY}~100% 사이여야 합니다."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        effective_display_providers, next_display_providers, normalize_display_providers,
        normalize_overlay_opacity, parse_and_migrate_settings, validate_overlay_opacity,
        write_file_atomically, AppSettings, DisplayToggleError, EditableProviderSettings,
        EditableSettings, Language, OverlaySize, PaceSettings, ProviderSettings, ProvidersSettings,
        SettingsStore, StoredPosition, DEFAULT_OVERLAY_OPACITY, MIN_OVERLAY_OPACITY,
        SETTINGS_SCHEMA_VERSION,
    };
    use crate::usage::ProviderId;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[test]
    fn existing_settings_default_to_middle_overlay() {
        let raw = r#"{"codexExecutable":"codex","windowPosition":{"x":10,"y":20}}"#;
        let (settings, migrated) = parse_and_migrate_settings(raw).unwrap();

        assert!(migrated);
        assert_eq!(settings.schema_version, SETTINGS_SCHEMA_VERSION);
        assert_eq!(settings.overlay_size, OverlaySize::Middle);
        assert_eq!(settings.overlay_opacity, DEFAULT_OVERLAY_OPACITY);
        assert_eq!(settings.display_providers, vec![ProviderId::Codex]);
        assert_eq!(
            settings.providers.codex.executable_path.as_deref(),
            Some("codex")
        );
        assert!(settings.providers.codex.enabled);
        assert!(!settings.providers.codex.notifications_enabled);
        assert_eq!(settings.pace.weekday_weights, [5; 7]);
        assert_eq!(settings.language, Language::Ko);
        let serialized = serde_json::to_string(&settings).unwrap();
        assert!(serialized.contains(r#""weekdayWeights":[5,5,5,5,5,5,5]"#));
        assert!(!serialized.contains("planMode"));
        assert!(!serialized.contains("weekdayAllocations"));
        assert!(!serialized.contains("codexExecutable"));
        assert!(!serialized.contains("osNotificationsEnabled"));
    }

    #[test]
    fn old_plan_fields_are_ignored_without_migration() {
        let (settings, _) = parse_and_migrate_settings(
            r#"{"pace":{"planMode":"weekday","weekdayAllocations":[10,10,20,10,20,20,10]}}"#,
        )
        .unwrap();

        assert_eq!(settings.pace.weekday_weights, [5; 7]);
    }

    #[test]
    fn custom_provider_executable_can_return_to_automatic_detection_without_changing_enabled() {
        let path = unique_test_path("provider-executable-clear");
        let store = SettingsStore::load(path.clone());
        store
            .set_provider_enabled(ProviderId::Codex, false)
            .unwrap();

        store
            .set_provider_executable(ProviderId::Codex, Some(PathBuf::from("custom-codex")))
            .unwrap();
        assert_eq!(
            store.provider_executable(ProviderId::Codex),
            Some(PathBuf::from("custom-codex"))
        );
        assert!(!store.provider(ProviderId::Codex).enabled);

        store
            .set_provider_executable(ProviderId::Codex, None)
            .unwrap();
        let saved: AppSettings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(store.provider_executable(ProviderId::Codex), None);
        assert_eq!(saved.providers.codex.executable_path, None);
        assert!(!saved.providers.codex.enabled);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn overlay_opacity_uses_a_readable_percentage_range() {
        let settings: AppSettings = serde_json::from_str(r#"{"overlayOpacity":65}"#).unwrap();

        assert_eq!(settings.overlay_opacity, 65);
        assert_eq!(MIN_OVERLAY_OPACITY, 40);
        assert_eq!(normalize_overlay_opacity(0), MIN_OVERLAY_OPACITY);
        assert_eq!(normalize_overlay_opacity(255), 100);
        assert!(validate_overlay_opacity(40).is_ok());
        assert!(validate_overlay_opacity(100).is_ok());
        assert!(validate_overlay_opacity(39).is_err());
        assert!(validate_overlay_opacity(101).is_err());
        assert!(serde_json::to_string(&settings)
            .unwrap()
            .contains(r#""overlayOpacity":65"#));
    }

    #[test]
    fn overlay_size_uses_stable_lowercase_values() {
        let settings: AppSettings = serde_json::from_str(r#"{"overlaySize":"large"}"#).unwrap();

        assert_eq!(settings.overlay_size, OverlaySize::Large);
        assert!(serde_json::to_string(&settings)
            .unwrap()
            .contains(r#""overlaySize":"large""#));
    }

    #[test]
    fn display_set_is_ordered_deduplicated_and_falls_back_to_enabled_providers() {
        use ProviderId::{Antigravity, ClaudeCode, Codex};
        assert_eq!(
            normalize_display_providers(&[Antigravity, Codex, Antigravity, ClaudeCode]),
            vec![Codex, ClaudeCode, Antigravity]
        );
        assert_eq!(
            effective_display_providers(&[Codex, Antigravity], &[Codex, ClaudeCode, Antigravity]),
            vec![Codex, Antigravity]
        );
        // No overlap: show every enabled provider without touching the saved set.
        assert_eq!(
            effective_display_providers(&[Antigravity], &[ClaudeCode, Codex]),
            vec![Codex, ClaudeCode]
        );
        assert!(effective_display_providers(&[Codex], &[]).is_empty());
    }

    #[test]
    fn display_toggle_protects_the_last_visible_provider_and_keeps_disabled_entries() {
        use ProviderId::{Antigravity, ClaudeCode, Codex};
        let enabled = [Codex, ClaudeCode];
        assert_eq!(
            next_display_providers(
                &[Codex, ClaudeCode, Antigravity],
                &enabled,
                ClaudeCode,
                false
            ),
            Ok(vec![Codex, Antigravity])
        );
        assert_eq!(
            next_display_providers(&[Codex, Antigravity], &enabled, Codex, false),
            Err(DisplayToggleError::LastVisibleProvider)
        );
        assert_eq!(
            next_display_providers(&[Codex], &enabled, ClaudeCode, true),
            Ok(vec![Codex, ClaudeCode])
        );
        assert_eq!(
            next_display_providers(&[Codex], &enabled, Antigravity, true),
            Err(DisplayToggleError::ProviderDisabled)
        );
        // A fallback view (saved set disjoint from enabled) is materialized before hiding.
        assert_eq!(
            next_display_providers(&[Antigravity], &enabled, ClaudeCode, false),
            Ok(vec![Codex, Antigravity])
        );
    }

    #[test]
    fn display_toggle_persists_and_newly_enabled_providers_join_the_display_set() {
        let path = unique_test_path("display-providers");
        let store = SettingsStore::load(path.clone());
        store.set_provider_enabled(ProviderId::Codex, true).unwrap();
        store
            .set_provider_enabled(ProviderId::Antigravity, true)
            .unwrap();
        assert_eq!(store.display_providers(), ProviderId::REGISTERED.to_vec());

        let saved = store
            .set_display_provider_visible(ProviderId::Codex, false)
            .unwrap();
        assert_eq!(saved, vec![ProviderId::ClaudeCode, ProviderId::Antigravity]);
        assert!(store
            .set_display_provider_visible(ProviderId::Antigravity, false)
            .unwrap_err()
            .contains("마지막"));

        let reloaded = SettingsStore::load(path.clone());
        assert_eq!(
            reloaded.display_providers(),
            vec![ProviderId::ClaudeCode, ProviderId::Antigravity]
        );
        reloaded
            .set_provider_enabled(ProviderId::Codex, false)
            .unwrap();
        reloaded
            .set_provider_enabled(ProviderId::Codex, true)
            .unwrap();
        assert_eq!(
            reloaded.display_providers(),
            ProviderId::REGISTERED.to_vec()
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn pace_settings_require_valid_weekday_weights() {
        let invalid = PaceSettings {
            weekday_weights: [0; 7],
        };
        assert!(invalid.validate().unwrap_err().contains("최소 한 요일"));

        let valid = PaceSettings {
            weekday_weights: [10, 10, 0, 10, 0, 10, 0],
        };
        assert!(valid.validate().is_ok());

        let out_of_range = PaceSettings {
            weekday_weights: [11, 5, 5, 5, 5, 5, 5],
        };
        assert!(out_of_range.validate().unwrap_err().contains("0~10"));
    }

    #[test]
    fn editable_settings_merge_without_overwriting_external_fields() {
        let path = unique_test_path("editable-merge");
        let original = AppSettings {
            providers: ProvidersSettings {
                codex: ProviderSettings {
                    enabled: true,
                    executable_path: Some("custom-codex".to_string()),
                    initial_scan_completed: true,
                    notifications_enabled: false,
                    oauth_consent: false,
                    hidden_scopes: Vec::new(),
                },
                ..ProvidersSettings::default()
            },
            display_providers: vec![ProviderId::Codex],
            window_position: Some(StoredPosition { x: 42, y: 84 }),
            overlay_size: OverlaySize::Large,
            ..AppSettings::default()
        };
        let store = SettingsStore {
            path: path.clone(),
            value: Arc::new(Mutex::new(original)),
        };
        let editable = EditableSettings {
            pace_settings: PaceSettings {
                weekday_weights: [8, 8, 8, 8, 8, 2, 2],
            },
            providers: vec![
                EditableProviderSettings {
                    provider: ProviderId::Codex,
                    enabled: true,
                    executable_path: Some("custom-codex".to_string()),
                    notifications_enabled: true,
                    oauth_consent: false,
                    hidden_scopes: Vec::new(),
                },
                EditableProviderSettings {
                    provider: ProviderId::ClaudeCode,
                    enabled: true,
                    executable_path: Some("custom-claude".to_string()),
                    notifications_enabled: false,
                    oauth_consent: true,
                    hidden_scopes: Vec::new(),
                },
                EditableProviderSettings {
                    provider: ProviderId::Antigravity,
                    enabled: true,
                    executable_path: Some("custom-agy".to_string()),
                    notifications_enabled: true,
                    oauth_consent: false,
                    hidden_scopes: vec!["Claude and GPT models".to_string()],
                },
            ],
            overlay_opacity: 65,
            language: Language::En,
        };

        let saved_editable = store.set_editable_settings(editable.clone()).unwrap();
        let saved: AppSettings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(saved_editable, editable);
        assert_eq!(store.editable_settings(), editable);
        assert_eq!(
            saved.providers.codex.executable_path.as_deref(),
            Some("custom-codex")
        );
        assert!(saved.providers.codex.notifications_enabled);
        assert!(saved.providers.claude_code.enabled);
        assert!(saved.providers.claude_code.initial_scan_completed);
        assert!(saved.providers.claude_code.oauth_consent);
        assert_eq!(
            saved.providers.claude_code.executable_path.as_deref(),
            Some("custom-claude")
        );
        assert!(saved.providers.antigravity.enabled);
        assert!(saved.providers.antigravity.initial_scan_completed);
        assert!(saved.providers.antigravity.notifications_enabled);
        assert_eq!(
            saved.providers.antigravity.executable_path.as_deref(),
            Some("custom-agy")
        );
        // Claude Code and Antigravity were turned on in this save, so they join the
        // display set; Codex was already enabled and stays as saved.
        assert_eq!(
            saved.display_providers,
            vec![
                ProviderId::Codex,
                ProviderId::ClaudeCode,
                ProviderId::Antigravity
            ]
        );
        assert_eq!(saved.window_position.unwrap().x, 42);
        assert_eq!(saved.overlay_size, OverlaySize::Large);
        assert_eq!(saved.language, Language::En);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn failed_editable_save_keeps_the_in_memory_settings() {
        let original = AppSettings::default();
        let store = SettingsStore {
            path: std::env::temp_dir(),
            value: Arc::new(Mutex::new(original)),
        };
        let baseline = store.editable_settings();
        let changed = EditableSettings {
            pace_settings: PaceSettings {
                weekday_weights: [9, 9, 9, 9, 9, 1, 1],
            },
            providers: vec![
                EditableProviderSettings {
                    provider: ProviderId::Codex,
                    enabled: true,
                    executable_path: Some("bad-codex".to_string()),
                    notifications_enabled: true,
                    oauth_consent: false,
                    hidden_scopes: Vec::new(),
                },
                EditableProviderSettings {
                    provider: ProviderId::ClaudeCode,
                    enabled: true,
                    executable_path: None,
                    notifications_enabled: false,
                    oauth_consent: true,
                    hidden_scopes: Vec::new(),
                },
                EditableProviderSettings {
                    provider: ProviderId::Antigravity,
                    enabled: true,
                    executable_path: None,
                    notifications_enabled: false,
                    oauth_consent: false,
                    hidden_scopes: Vec::new(),
                },
            ],
            overlay_opacity: 65,
            language: Language::En,
        };

        assert!(store.set_editable_settings(changed).is_err());
        assert_eq!(store.editable_settings(), baseline);
    }

    #[test]
    fn v1_settings_with_codex_executable_migrate_to_v3_and_preserve_all_fields() {
        let path = unique_test_path("v1-to-v3-with-path");
        let v1_json = r#"{
            "codexExecutable": "C:\\tools\\codex.cmd",
            "windowPosition": { "x": 120, "y": 240 },
            "overlaySize": "large",
            "overlayOpacity": 75,
            "largePlanVisualization": "weeklyAllocation",
            "pace": {
                "weekdayWeights": [8, 8, 8, 8, 8, 5, 5],
                "osNotificationsEnabled": true
            },
            "language": "en"
        }"#;
        std::fs::write(&path, v1_json).unwrap();

        let store = SettingsStore::load(path.clone());
        let persisted_raw = std::fs::read_to_string(&path).unwrap();
        let persisted_json: serde_json::Value = serde_json::from_str(&persisted_raw).unwrap();

        assert_eq!(persisted_json["schemaVersion"], SETTINGS_SCHEMA_VERSION);
        assert!(persisted_json.get("codexExecutable").is_none());
        assert!(persisted_json["pace"]
            .get("osNotificationsEnabled")
            .is_none());
        assert_eq!(
            persisted_json["displayProviders"],
            serde_json::json!(["codex"])
        );
        assert!(persisted_json.get("displayProvider").is_none());
        assert!(persisted_json.get("largeProviderFilter").is_none());
        assert!(persisted_json.get("largePlanVisualization").is_none());
        assert_eq!(persisted_json["providers"]["codex"]["enabled"], true);
        assert_eq!(
            persisted_json["providers"]["codex"]["notificationsEnabled"],
            true
        );
        assert_eq!(
            persisted_json["providers"]["codex"]["executablePath"],
            "C:\\tools\\codex.cmd"
        );
        assert_eq!(
            persisted_json["providers"]["codex"]["initialScanCompleted"],
            true
        );
        assert_eq!(persisted_json["providers"]["claude_code"]["enabled"], false);
        assert_eq!(
            persisted_json["providers"]["claude_code"]["notificationsEnabled"],
            false
        );
        assert_eq!(
            persisted_json["providers"]["claude_code"]["initialScanCompleted"],
            false
        );
        assert_eq!(persisted_json["providers"]["antigravity"]["enabled"], false);
        assert_eq!(
            persisted_json["providers"]["antigravity"]["notificationsEnabled"],
            false
        );
        assert_eq!(
            persisted_json["providers"]["antigravity"]["initialScanCompleted"],
            false
        );

        assert_eq!(
            store.provider_executable(ProviderId::Codex),
            Some(PathBuf::from(r"C:\tools\codex.cmd"))
        );
        assert!(store.provider(ProviderId::Codex).notifications_enabled);
        assert!(
            !store
                .provider(ProviderId::Antigravity)
                .notifications_enabled
        );
        assert_eq!(
            store.window_position(),
            Some(StoredPosition { x: 120, y: 240 })
        );
        assert_eq!(store.overlay_size(), OverlaySize::Large);
        assert_eq!(store.overlay_appearance().overlay_opacity, 75);
        assert_eq!(store.pace_settings().weekday_weights, [8, 8, 8, 8, 8, 5, 5]);
        assert_eq!(store.language(), Language::En);

        // Reloading the migrated v3 file must be idempotent and never re-scan Codex.
        let reloaded = SettingsStore::load(path.clone());
        let mut scanned = false;
        let enabled = reloaded
            .ensure_initial_scan(ProviderId::Codex, || {
                scanned = true;
                false
            })
            .unwrap();
        assert!(!scanned);
        assert!(enabled);
        assert!(reloaded.provider(ProviderId::Codex).notifications_enabled);
        assert_eq!(
            reloaded.provider_executable(ProviderId::Codex),
            Some(PathBuf::from(r"C:\tools\codex.cmd"))
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v1_settings_without_codex_executable_leave_all_provider_scans_pending() {
        let path = unique_test_path("v1-to-v3-no-path");
        std::fs::write(&path, r#"{"codexExecutable":null,"overlayOpacity":80}"#).unwrap();

        let store = SettingsStore::load(path.clone());
        for provider in ProviderId::ALL {
            let entry = store.provider(provider);
            assert!(!entry.enabled);
            assert_eq!(entry.executable_path, None);
            assert!(!entry.initial_scan_completed);
            assert!(!entry.notifications_enabled);
        }
        assert_eq!(store.overlay_appearance().overlay_opacity, 80);

        let mut scan_calls = 0;
        let codex_enabled = store
            .ensure_initial_scan(ProviderId::Codex, || {
                scan_calls += 1;
                true
            })
            .unwrap();
        assert!(codex_enabled);
        assert_eq!(scan_calls, 1);

        // Second call does not re-scan Codex.
        let codex_enabled_again = store
            .ensure_initial_scan(ProviderId::Codex, || {
                scan_calls += 1;
                false
            })
            .unwrap();
        assert!(codex_enabled_again);
        assert_eq!(scan_calls, 1);

        // Claude and Antigravity remain disabled with pending initial scan.
        assert!(!store.provider(ProviderId::ClaudeCode).enabled);
        assert!(
            !store
                .provider(ProviderId::ClaudeCode)
                .initial_scan_completed
        );
        assert!(!store.provider(ProviderId::Antigravity).enabled);
        assert!(
            !store
                .provider(ProviderId::Antigravity)
                .initial_scan_completed
        );

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v2_settings_migrate_to_v3_moving_notifications_to_codex_and_preserving_providers() {
        let path = unique_test_path("v2-to-v3");
        let v2_json = r#"{
            "schemaVersion": 2,
            "providers": {
                "codex": {
                    "enabled": true,
                    "executablePath": "C:\\tools\\codex.cmd",
                    "initialScanCompleted": true
                },
                "claude_code": {
                    "enabled": false,
                    "executablePath": null,
                    "initialScanCompleted": false
                },
                "antigravity": {
                    "enabled": true,
                    "executablePath": "C:\\tools\\agy.exe",
                    "initialScanCompleted": true
                }
            },
            "pace": {
                "weekdayWeights": [7, 7, 7, 7, 7, 3, 3],
                "osNotificationsEnabled": true
            },
            "overlayOpacity": 90
        }"#;
        std::fs::write(&path, v2_json).unwrap();

        let store = SettingsStore::load(path.clone());
        let persisted_raw = std::fs::read_to_string(&path).unwrap();
        let (reparsed, migrated_again) = parse_and_migrate_settings(&persisted_raw).unwrap();

        assert!(!migrated_again);
        assert_eq!(reparsed.schema_version, SETTINGS_SCHEMA_VERSION);
        assert!(reparsed.providers.codex.enabled);
        assert!(reparsed.providers.codex.notifications_enabled);
        assert_eq!(
            reparsed.providers.codex.executable_path.as_deref(),
            Some(r"C:\tools\codex.cmd")
        );
        assert!(reparsed.providers.antigravity.enabled);
        assert!(!reparsed.providers.antigravity.notifications_enabled);
        assert_eq!(
            reparsed.providers.antigravity.executable_path.as_deref(),
            Some(r"C:\tools\agy.exe")
        );
        assert!(!reparsed.providers.claude_code.notifications_enabled);
        assert_eq!(
            reparsed.display_providers,
            vec![ProviderId::Codex, ProviderId::Antigravity]
        );
        assert_eq!(store.pace_settings().weekday_weights, [7, 7, 7, 7, 7, 3, 3]);
        assert!(!persisted_raw.contains("osNotificationsEnabled"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v3_settings_migrate_to_v4_preserving_fields_and_v4_is_idempotent() {
        let path = unique_test_path("v3-to-v4");
        let v3_json = r#"{
            "schemaVersion": 3,
            "providers": {
                "codex": {
                    "enabled": false,
                    "executablePath": null,
                    "initialScanCompleted": true,
                    "notificationsEnabled": false
                },
                "claude_code": {
                    "enabled": false,
                    "executablePath": null,
                    "initialScanCompleted": false,
                    "notificationsEnabled": false
                },
                "antigravity": {
                    "enabled": true,
                    "executablePath": null,
                    "initialScanCompleted": true,
                    "notificationsEnabled": true
                }
            },
            "displayProvider": "antigravity",
            "largeProviderFilter": "antigravity",
            "overlayOpacity": 90
        }"#;
        std::fs::write(&path, v3_json).unwrap();

        let (parsed, migrated) = parse_and_migrate_settings(v3_json).unwrap();
        assert!(migrated);
        assert_eq!(parsed.schema_version, SETTINGS_SCHEMA_VERSION);
        assert!(!parsed.providers.codex.enabled);
        assert!(parsed.providers.codex.initial_scan_completed);
        assert!(!parsed.providers.codex.notifications_enabled);
        assert!(!parsed.providers.claude_code.oauth_consent);
        assert!(parsed.providers.antigravity.enabled);
        assert!(parsed.providers.antigravity.notifications_enabled);
        assert_eq!(parsed.display_providers, vec![ProviderId::Antigravity]);

        // Loading migrates atomically to v4; reloading must be idempotent.
        let _store = SettingsStore::load(path.clone());
        let persisted_raw = std::fs::read_to_string(&path).unwrap();
        let (reparsed, migrated_again) = parse_and_migrate_settings(&persisted_raw).unwrap();
        assert!(!migrated_again);
        assert_eq!(reparsed.schema_version, SETTINGS_SCHEMA_VERSION);
        assert!(!reparsed.providers.claude_code.oauth_consent);
        assert!(reparsed.providers.antigravity.notifications_enabled);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v4_settings_migrate_to_a_v5_display_set_and_drop_legacy_fields() {
        let v4_with_two_enabled = r#"{
            "schemaVersion": 4,
            "providers": {
                "codex": { "enabled": true, "initialScanCompleted": true },
                "claude_code": { "enabled": true, "initialScanCompleted": true, "oauthConsent": true },
                "antigravity": { "enabled": false, "initialScanCompleted": true }
            },
            "displayProvider": "claude_code",
            "largeProviderFilter": "codex",
            "largePlanVisualization": "weeklyAllocation",
            "overlaySize": "large"
        }"#;
        let (parsed, migrated) = parse_and_migrate_settings(v4_with_two_enabled).unwrap();
        assert!(migrated);
        assert_eq!(parsed.schema_version, 5);
        assert_eq!(
            parsed.display_providers,
            vec![ProviderId::Codex, ProviderId::ClaudeCode]
        );
        assert_eq!(parsed.overlay_size, OverlaySize::Large);
        assert!(parsed.providers.claude_code.oauth_consent);
        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized.contains("\"displayProvider\""));
        assert!(!serialized.contains("largeProviderFilter"));
        assert!(!serialized.contains("largePlanVisualization"));
        let (reparsed, migrated_again) = parse_and_migrate_settings(&serialized).unwrap();
        assert!(!migrated_again);
        assert_eq!(reparsed.display_providers, parsed.display_providers);

        // Nothing enabled: keep the full registry so a provider appears once it is on.
        let (none_enabled, _) =
            parse_and_migrate_settings(r#"{"schemaVersion":4,"displayProvider":"codex"}"#).unwrap();
        assert_eq!(
            none_enabled.display_providers,
            ProviderId::REGISTERED.to_vec()
        );

        // v5 files tolerate unknown or duplicated entries.
        let (lenient, cleaned) = parse_and_migrate_settings(
            r#"{"schemaVersion":5,"displayProviders":["antigravity","future_tool","codex","codex"]}"#,
        )
        .unwrap();
        assert!(cleaned);
        assert_eq!(
            lenient.display_providers,
            vec![ProviderId::Codex, ProviderId::Antigravity]
        );
    }

    #[test]
    fn provider_oauth_consent_persists_independently_of_enabled_flag() {
        let path = unique_test_path("oauth-consent");
        let store = SettingsStore::load(path.clone());
        store
            .set_provider_enabled(ProviderId::ClaudeCode, true)
            .unwrap();
        assert!(!store.provider(ProviderId::ClaudeCode).oauth_consent);

        store
            .set_provider_oauth_consent(ProviderId::ClaudeCode, true)
            .unwrap();
        let reloaded = SettingsStore::load(path.clone());
        assert!(reloaded.provider(ProviderId::ClaudeCode).enabled);
        assert!(reloaded.provider(ProviderId::ClaudeCode).oauth_consent);

        reloaded
            .set_provider_oauth_consent(ProviderId::ClaudeCode, false)
            .unwrap();
        let reloaded_again = SettingsStore::load(path.clone());
        assert!(reloaded_again.provider(ProviderId::ClaudeCode).enabled);
        assert!(
            !reloaded_again
                .provider(ProviderId::ClaudeCode)
                .oauth_consent
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn hidden_scopes_normalize_persist_and_default_cleanly_on_v5_load() {
        let (parsed, migrated) = parse_and_migrate_settings(
            r#"{
                "schemaVersion": 5,
                "providers": {
                    "antigravity": {
                        "enabled": true,
                        "hiddenScopes": [" Claude and GPT models ", "", "claude and gpt models", "Claude and GPT models"]
                    }
                },
                "displayProviders": ["antigravity"]
            }"#,
        )
        .unwrap();
        assert!(!migrated);
        assert!(parsed.providers.codex.hidden_scopes.is_empty());
        assert_eq!(
            parsed.providers.antigravity.hidden_scopes,
            vec![
                "Claude and GPT models".to_string(),
                "claude and gpt models".to_string()
            ]
        );

        let path = unique_test_path("hidden-scopes");
        let store = SettingsStore::load(path.clone());
        let mut editable = store.editable_settings();
        editable
            .providers
            .iter_mut()
            .find(|entry| entry.provider == ProviderId::Antigravity)
            .unwrap()
            .hidden_scopes = vec![
            "  Claude and GPT models ".to_string(),
            "Claude and GPT models".to_string(),
            "".to_string(),
        ];
        let saved = store.set_editable_settings(editable).unwrap();
        let agy = saved
            .providers
            .iter()
            .find(|entry| entry.provider == ProviderId::Antigravity)
            .unwrap();
        assert_eq!(agy.hidden_scopes, vec!["Claude and GPT models".to_string()]);

        let reloaded = SettingsStore::load(path.clone());
        assert_eq!(
            reloaded.hidden_scopes_map()[&ProviderId::Antigravity],
            vec!["Claude and GPT models".to_string()]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn atomic_write_replaces_existing_file_cleanly() {
        let path = unique_test_path("atomic-write");
        write_file_atomically(&path, b"first").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");

        write_file_atomically(&path, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");

        let _ = std::fs::remove_file(path);
    }

    fn unique_test_path(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "quota-pacer-{label}-{}-{}.json",
            std::process::id(),
            nonce
        ))
    }
}
