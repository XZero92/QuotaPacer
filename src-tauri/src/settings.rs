use crate::usage::ProviderId;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_OVERLAY_OPACITY: u8 = 100;
pub const MIN_OVERLAY_OPACITY: u8 = 40;
pub const SETTINGS_SCHEMA_VERSION: u32 = 4;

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
#[serde(rename_all = "camelCase")]
pub enum LargePlanVisualization {
    #[default]
    Deviation,
    WeeklyAllocation,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OverlaySize {
    Small,
    #[default]
    Middle,
    Large,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LargeProviderFilter {
    #[default]
    All,
    Codex,
    ClaudeCode,
    Antigravity,
}

impl LargeProviderFilter {
    pub const fn provider(self) -> Option<ProviderId> {
        match self {
            Self::All => None,
            Self::Codex => Some(ProviderId::Codex),
            Self::ClaudeCode => Some(ProviderId::ClaudeCode),
            Self::Antigravity => Some(ProviderId::Antigravity),
        }
    }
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
    pub large_plan_visualization: LargePlanVisualization,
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

impl OverlaySize {
    pub fn base_dimensions(self) -> (f64, f64) {
        match self {
            Self::Small => (152.0, 56.0),
            Self::Middle => (280.0, 72.0),
            Self::Large => (360.0, 240.0),
        }
    }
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
    #[serde(default = "default_display_provider")]
    pub display_provider: ProviderId,
    #[serde(default)]
    pub large_provider_filter: LargeProviderFilter,
    pub window_position: Option<StoredPosition>,
    #[serde(default)]
    pub overlay_size: OverlaySize,
    #[serde(default = "default_overlay_opacity")]
    pub overlay_opacity: u8,
    #[serde(default)]
    pub large_plan_visualization: LargePlanVisualization,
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
            display_provider: default_display_provider(),
            large_provider_filter: LargeProviderFilter::default(),
            window_position: None,
            overlay_size: OverlaySize::default(),
            overlay_opacity: DEFAULT_OVERLAY_OPACITY,
            large_plan_visualization: LargePlanVisualization::default(),
            pace: PaceSettings::default(),
            language: Language::default(),
        }
    }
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
    display_provider: Option<ProviderId>,
    large_provider_filter: Option<LargeProviderFilter>,
    window_position: Option<StoredPosition>,
    #[serde(default)]
    overlay_size: OverlaySize,
    #[serde(default = "default_overlay_opacity")]
    overlay_opacity: u8,
    #[serde(default)]
    large_plan_visualization: LargePlanVisualization,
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
            };
        } else {
            providers.codex = ProviderSettings {
                enabled: false,
                executable_path: None,
                initial_scan_completed: false,
                notifications_enabled: raw.pace.os_notifications_enabled,
                oauth_consent: false,
            };
        }
        providers.claude_code = ProviderSettings {
            enabled: false,
            executable_path: None,
            initial_scan_completed: false,
            notifications_enabled: false,
            oauth_consent: false,
        };
        providers.antigravity = ProviderSettings {
            enabled: false,
            executable_path: None,
            initial_scan_completed: false,
            notifications_enabled: false,
            oauth_consent: false,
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
    } else if version < SETTINGS_SCHEMA_VERSION {
        // v3 -> v4: `oauth_consent` defaults to false via serde without altering existing fields.
        true
    } else {
        false
    };

    let settings = AppSettings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        providers,
        display_provider: raw
            .display_provider
            .unwrap_or_else(default_display_provider),
        large_provider_filter: raw.large_provider_filter.unwrap_or_default(),
        window_position: raw.window_position,
        overlay_size: raw.overlay_size,
        overlay_opacity: normalize_overlay_opacity(raw.overlay_opacity),
        large_plan_visualization: raw.large_plan_visualization,
        pace: PaceSettings {
            weekday_weights: raw.pace.weekday_weights,
        },
        language: raw.language,
    };
    Ok((settings, migrated))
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
        let target = next.providers.get_mut(provider);
        target.enabled = enabled;
        target.initial_scan_completed = true;
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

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

    pub fn display_provider(&self) -> ProviderId {
        self.value
            .lock()
            .map(|value| value.display_provider)
            .unwrap_or_else(|_| default_display_provider())
    }

    pub fn set_display_provider(&self, provider: ProviderId) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.display_provider = provider;
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    pub fn large_provider_filter(&self) -> LargeProviderFilter {
        self.value
            .lock()
            .map(|value| value.large_provider_filter)
            .unwrap_or_default()
    }

    pub fn set_large_provider_filter(&self, filter: LargeProviderFilter) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.large_provider_filter = filter;
        self.save_locked(&next)?;
        *value = next;
        Ok(())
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
                large_plan_visualization: value.large_plan_visualization,
            })
            .unwrap_or(OverlayAppearanceSettings {
                overlay_opacity: DEFAULT_OVERLAY_OPACITY,
                large_plan_visualization: LargePlanVisualization::default(),
            })
    }

    pub fn set_large_plan_visualization(
        &self,
        large_plan_visualization: LargePlanVisualization,
    ) -> Result<OverlayAppearanceSettings, String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.large_plan_visualization = large_plan_visualization;
        self.save_locked(&next)?;
        *value = next;
        Ok(OverlayAppearanceSettings {
            overlay_opacity: value.overlay_opacity,
            large_plan_visualization: value.large_plan_visualization,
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
            if target.enabled != provider_draft.enabled {
                target.enabled = provider_draft.enabled;
                target.initial_scan_completed = true;
            }
            target.executable_path =
                normalize_executable_path(provider_draft.executable_path.clone());
            target.notifications_enabled = provider_draft.notifications_enabled;
            target.oauth_consent = provider_draft.oauth_consent;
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
                }
            })
            .collect(),
        overlay_opacity: app.overlay_opacity,
        language: app.language,
    }
}

fn normalize_executable_path(path: Option<String>) -> Option<String> {
    path.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

const fn default_display_provider() -> ProviderId {
    ProviderId::Codex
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
        normalize_overlay_opacity, parse_and_migrate_settings, validate_overlay_opacity,
        write_file_atomically, AppSettings, EditableProviderSettings, EditableSettings, Language,
        LargePlanVisualization, LargeProviderFilter, OverlaySize, PaceSettings, ProviderSettings,
        ProvidersSettings, SettingsStore, StoredPosition, DEFAULT_OVERLAY_OPACITY,
        MIN_OVERLAY_OPACITY, SETTINGS_SCHEMA_VERSION,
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
        assert_eq!(settings.display_provider, ProviderId::Codex);
        assert_eq!(settings.large_provider_filter, LargeProviderFilter::All);
        assert_eq!(
            settings.providers.codex.executable_path.as_deref(),
            Some("codex")
        );
        assert!(settings.providers.codex.enabled);
        assert!(!settings.providers.codex.notifications_enabled);
        assert_eq!(settings.pace.weekday_weights, [5; 7]);
        assert_eq!(
            settings.large_plan_visualization,
            LargePlanVisualization::Deviation
        );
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
        assert_eq!(settings.overlay_size.base_dimensions(), (360.0, 240.0));
        assert!(serde_json::to_string(&settings)
            .unwrap()
            .contains(r#""overlaySize":"large""#));
    }

    #[test]
    fn large_plan_visualization_uses_stable_camel_case_values() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"largePlanVisualization":"weeklyAllocation"}"#).unwrap();

        assert_eq!(
            settings.large_plan_visualization,
            LargePlanVisualization::WeeklyAllocation
        );
        assert!(serde_json::to_string(&settings)
            .unwrap()
            .contains(r#""largePlanVisualization":"weeklyAllocation""#));
    }

    #[test]
    fn display_provider_and_large_filter_persist_independently() {
        let path = unique_test_path("display-provider-and-filter");
        let store = SettingsStore::load(path.clone());

        assert_eq!(store.display_provider(), ProviderId::Codex);
        assert_eq!(store.large_provider_filter(), LargeProviderFilter::All);

        store.set_display_provider(ProviderId::Antigravity).unwrap();
        store
            .set_large_provider_filter(LargeProviderFilter::Antigravity)
            .unwrap();

        let reloaded = SettingsStore::load(path.clone());
        assert_eq!(reloaded.display_provider(), ProviderId::Antigravity);
        assert_eq!(
            reloaded.large_provider_filter(),
            LargeProviderFilter::Antigravity
        );
        assert_eq!(
            reloaded.large_provider_filter().provider(),
            Some(ProviderId::Antigravity)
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
                },
                ..ProvidersSettings::default()
            },
            display_provider: ProviderId::Antigravity,
            large_provider_filter: LargeProviderFilter::Codex,
            window_position: Some(StoredPosition { x: 42, y: 84 }),
            overlay_size: OverlaySize::Large,
            large_plan_visualization: LargePlanVisualization::WeeklyAllocation,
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
                },
                EditableProviderSettings {
                    provider: ProviderId::ClaudeCode,
                    enabled: true,
                    executable_path: Some("custom-claude".to_string()),
                    notifications_enabled: false,
                    oauth_consent: true,
                },
                EditableProviderSettings {
                    provider: ProviderId::Antigravity,
                    enabled: true,
                    executable_path: Some("custom-agy".to_string()),
                    notifications_enabled: true,
                    oauth_consent: false,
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
        assert_eq!(saved.display_provider, ProviderId::Antigravity);
        assert_eq!(saved.large_provider_filter, LargeProviderFilter::Codex);
        assert_eq!(saved.window_position.unwrap().x, 42);
        assert_eq!(saved.overlay_size, OverlaySize::Large);
        assert_eq!(saved.language, Language::En);
        assert_eq!(
            saved.large_plan_visualization,
            LargePlanVisualization::WeeklyAllocation
        );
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
                },
                EditableProviderSettings {
                    provider: ProviderId::ClaudeCode,
                    enabled: true,
                    executable_path: None,
                    notifications_enabled: false,
                    oauth_consent: true,
                },
                EditableProviderSettings {
                    provider: ProviderId::Antigravity,
                    enabled: true,
                    executable_path: None,
                    notifications_enabled: false,
                    oauth_consent: false,
                },
            ],
            overlay_opacity: 65,
            language: Language::En,
        };

        assert!(store.set_editable_settings(changed).is_err());
        assert_eq!(store.editable_settings(), baseline);
    }

    #[test]
    fn large_plan_visualization_saves_without_touching_other_settings() {
        let path = unique_test_path("large-plan-visualization");
        let store = SettingsStore::load(path.clone());

        let appearance = store
            .set_large_plan_visualization(LargePlanVisualization::WeeklyAllocation)
            .unwrap();
        let saved: AppSettings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(appearance.overlay_opacity, DEFAULT_OVERLAY_OPACITY);
        assert_eq!(
            appearance.large_plan_visualization,
            LargePlanVisualization::WeeklyAllocation
        );
        assert_eq!(
            saved.large_plan_visualization,
            LargePlanVisualization::WeeklyAllocation
        );
        assert_eq!(saved.overlay_opacity, DEFAULT_OVERLAY_OPACITY);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn failed_large_plan_visualization_save_keeps_the_in_memory_value() {
        let store = SettingsStore {
            path: std::env::temp_dir(),
            value: Arc::new(Mutex::new(AppSettings::default())),
        };

        assert!(store
            .set_large_plan_visualization(LargePlanVisualization::WeeklyAllocation)
            .is_err());
        assert_eq!(
            store.overlay_appearance().large_plan_visualization,
            LargePlanVisualization::Deviation
        );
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
        assert_eq!(persisted_json["displayProvider"], "codex");
        assert_eq!(persisted_json["largeProviderFilter"], "all");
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
        assert_eq!(
            store.overlay_appearance().large_plan_visualization,
            LargePlanVisualization::WeeklyAllocation
        );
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
        assert_eq!(reparsed.display_provider, ProviderId::Codex);
        assert_eq!(reparsed.large_provider_filter, LargeProviderFilter::All);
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
        assert_eq!(parsed.display_provider, ProviderId::Antigravity);
        assert_eq!(
            parsed.large_provider_filter,
            LargeProviderFilter::Antigravity
        );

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
