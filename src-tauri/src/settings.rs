use crate::usage::ProviderId;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_OVERLAY_OPACITY: u8 = 100;
pub const MIN_OVERLAY_OPACITY: u8 = 40;
pub const SETTINGS_SCHEMA_VERSION: u32 = 2;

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

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceSettings {
    #[serde(default = "default_weekday_weights")]
    pub weekday_weights: [u8; 7],
    #[serde(default)]
    pub os_notifications_enabled: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditableSettings {
    pub pace_settings: PaceSettings,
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
            os_notifications_enabled: false,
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
struct RawAppSettings {
    schema_version: Option<u32>,
    #[serde(default)]
    codex_executable: Option<String>,
    #[serde(default)]
    providers: ProvidersSettings,
    window_position: Option<StoredPosition>,
    #[serde(default)]
    overlay_size: OverlaySize,
    #[serde(default = "default_overlay_opacity")]
    overlay_opacity: u8,
    #[serde(default)]
    large_plan_visualization: LargePlanVisualization,
    #[serde(default)]
    pace: PaceSettings,
    #[serde(default)]
    language: Language,
}

fn parse_and_migrate_settings(contents: &str) -> Result<(AppSettings, bool), serde_json::Error> {
    let raw: RawAppSettings = serde_json::from_str(contents)?;
    let version = raw.schema_version.unwrap_or(1);
    let mut providers = raw.providers;
    let migrated = if version < SETTINGS_SCHEMA_VERSION {
        let legacy_codex_executable = raw
            .codex_executable
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty());
        if let Some(path) = legacy_codex_executable {
            providers.codex = ProviderSettings {
                enabled: true,
                executable_path: Some(path),
                initial_scan_completed: true,
            };
        } else {
            providers.codex = ProviderSettings {
                enabled: false,
                executable_path: None,
                initial_scan_completed: false,
            };
        }
        providers.claude_code = ProviderSettings {
            enabled: false,
            executable_path: None,
            initial_scan_completed: false,
        };
        providers.antigravity = ProviderSettings {
            enabled: false,
            executable_path: None,
            initial_scan_completed: false,
        };
        true
    } else {
        false
    };

    let settings = AppSettings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        providers,
        window_position: raw.window_position,
        overlay_size: raw.overlay_size,
        overlay_opacity: normalize_overlay_opacity(raw.overlay_opacity),
        large_plan_visualization: raw.large_plan_visualization,
        pace: raw.pace,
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

    pub fn codex_executable(&self) -> Option<PathBuf> {
        self.provider_executable(ProviderId::Codex)
    }

    pub fn set_codex_executable(&self, path: Option<PathBuf>) -> Result<(), String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        let mut next = value.clone();
        next.providers.codex.executable_path = path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        // Phase 1 호환 동작: Phase 1 UI에는 provider 켜기 스위치가 없으므로
        // 실행 파일 선택과 자동 탐지 복귀(None) 모두 사용자가 직접 Codex를 켠 동작으로 취급한다.
        next.providers.codex.enabled = true;
        next.providers.codex.initial_scan_completed = true;
        self.save_locked(&next)?;
        *value = next;
        Ok(())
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
        next.providers.get_mut(provider).executable_path = path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        self.save_locked(&next)?;
        *value = next;
        Ok(())
    }

    pub fn enable_provider(&self, provider: ProviderId) -> Result<bool, String> {
        let mut value = self
            .value
            .lock()
            .map_err(|_| "설정을 잠글 수 없습니다.".to_string())?;
        if value.providers.get(provider).enabled {
            return Ok(false);
        }
        let mut next = value.clone();
        let target = next.providers.get_mut(provider);
        target.enabled = true;
        target.initial_scan_completed = true;
        self.save_locked(&next)?;
        *value = next;
        Ok(true)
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
            .map(|value| EditableSettings {
                pace_settings: value.pace.clone(),
                overlay_opacity: value.overlay_opacity,
                language: value.language,
            })
            .unwrap_or_else(|_| EditableSettings {
                pace_settings: PaceSettings::default(),
                overlay_opacity: DEFAULT_OVERLAY_OPACITY,
                language: Language::default(),
            })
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
        self.save_locked(&next)?;
        *value = next;
        Ok(settings)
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
        write_file_atomically, AppSettings, EditableSettings, Language, LargePlanVisualization,
        OverlaySize, PaceSettings, ProviderSettings, ProvidersSettings, SettingsStore,
        StoredPosition, DEFAULT_OVERLAY_OPACITY, MIN_OVERLAY_OPACITY, SETTINGS_SCHEMA_VERSION,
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
        assert_eq!(
            settings.providers.codex.executable_path.as_deref(),
            Some("codex")
        );
        assert!(settings.providers.codex.enabled);
        assert_eq!(settings.pace.weekday_weights, [5; 7]);
        assert_eq!(
            settings.large_plan_visualization,
            LargePlanVisualization::Deviation
        );
        assert!(!settings.pace.os_notifications_enabled);
        assert_eq!(settings.language, Language::Ko);
        let serialized = serde_json::to_string(&settings).unwrap();
        assert!(serialized.contains(r#""weekdayWeights":[5,5,5,5,5,5,5]"#));
        assert!(!serialized.contains("planMode"));
        assert!(!serialized.contains("weekdayAllocations"));
        assert!(!serialized.contains("codexExecutable"));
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
    fn custom_codex_executable_can_return_to_automatic_detection() {
        let path = unique_test_path("codex-executable-clear");
        let store = SettingsStore::load(path.clone());

        store
            .set_codex_executable(Some(PathBuf::from("custom-codex")))
            .unwrap();
        assert_eq!(
            store.codex_executable(),
            Some(PathBuf::from("custom-codex"))
        );
        assert!(store.provider(ProviderId::Codex).enabled);

        store.set_codex_executable(None).unwrap();
        let saved: AppSettings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(store.codex_executable(), None);
        assert_eq!(saved.providers.codex.executable_path, None);
        assert!(saved.providers.codex.enabled);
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
    fn pace_settings_require_valid_weekday_weights() {
        let invalid = PaceSettings {
            weekday_weights: [0; 7],
            os_notifications_enabled: true,
        };
        assert!(invalid.validate().unwrap_err().contains("최소 한 요일"));

        let valid = PaceSettings {
            weekday_weights: [10, 10, 0, 10, 0, 10, 0],
            ..invalid
        };
        assert!(valid.validate().is_ok());

        let out_of_range = PaceSettings {
            weekday_weights: [11, 5, 5, 5, 5, 5, 5],
            ..valid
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
                },
                ..ProvidersSettings::default()
            },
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
                os_notifications_enabled: true,
                ..PaceSettings::default()
            },
            overlay_opacity: 65,
            language: Language::En,
        };

        store.set_editable_settings(editable.clone()).unwrap();
        let saved: AppSettings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(store.editable_settings(), editable);
        assert_eq!(
            saved.providers.codex.executable_path.as_deref(),
            Some("custom-codex")
        );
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
        let changed = EditableSettings {
            pace_settings: PaceSettings {
                os_notifications_enabled: true,
                ..PaceSettings::default()
            },
            overlay_opacity: 65,
            language: Language::En,
        };

        assert!(store.set_editable_settings(changed).is_err());
        assert_eq!(
            store.editable_settings(),
            EditableSettings {
                pace_settings: PaceSettings::default(),
                overlay_opacity: DEFAULT_OVERLAY_OPACITY,
                language: Language::Ko,
            }
        );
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
    fn v1_settings_with_codex_executable_migrate_to_v2_and_preserve_all_fields() {
        let path = unique_test_path("v1-to-v2-with-path");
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
        assert_eq!(persisted_json["providers"]["codex"]["enabled"], true);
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
            persisted_json["providers"]["claude_code"]["initialScanCompleted"],
            false
        );
        assert_eq!(persisted_json["providers"]["antigravity"]["enabled"], false);
        assert_eq!(
            persisted_json["providers"]["antigravity"]["initialScanCompleted"],
            false
        );

        assert_eq!(
            store.codex_executable(),
            Some(PathBuf::from(r"C:\tools\codex.cmd"))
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
        assert!(store.pace_settings().os_notifications_enabled);
        assert_eq!(store.language(), Language::En);

        // Reloading the migrated v2 file must be idempotent and never re-scan Codex.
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
        assert_eq!(
            reloaded.codex_executable(),
            Some(PathBuf::from(r"C:\tools\codex.cmd"))
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v1_settings_without_codex_executable_leave_all_provider_scans_pending() {
        let path = unique_test_path("v1-to-v2-no-path");
        std::fs::write(&path, r#"{"codexExecutable":null,"overlayOpacity":80}"#).unwrap();

        let store = SettingsStore::load(path.clone());
        for provider in ProviderId::ALL {
            let entry = store.provider(provider);
            assert!(!entry.enabled);
            assert_eq!(entry.executable_path, None);
            assert!(!entry.initial_scan_completed);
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
    fn v2_settings_migration_is_idempotent() {
        let v2_json = r#"{
            "schemaVersion": 2,
            "providers": {
                "codex": {
                    "enabled": false,
                    "executablePath": null,
                    "initialScanCompleted": true
                },
                "claude_code": {
                    "enabled": false,
                    "executablePath": null,
                    "initialScanCompleted": false
                },
                "antigravity": {
                    "enabled": false,
                    "executablePath": null,
                    "initialScanCompleted": false
                }
            },
            "overlayOpacity": 90
        }"#;

        let (parsed, migrated) = parse_and_migrate_settings(v2_json).unwrap();
        assert!(!migrated);
        assert_eq!(parsed.schema_version, SETTINGS_SCHEMA_VERSION);
        assert!(!parsed.providers.codex.enabled);
        assert!(parsed.providers.codex.initial_scan_completed);
        assert!(!parsed.providers.claude_code.initial_scan_completed);
        assert!(!parsed.providers.antigravity.initial_scan_completed);
    }

    #[test]
    fn clearing_codex_executable_re_enables_a_disabled_codex_provider() {
        let path = unique_test_path("codex-clear-reenables");
        let store = SettingsStore::load(path.clone());
        assert!(!store
            .ensure_initial_scan(ProviderId::Codex, || false)
            .unwrap());
        assert!(!store.provider(ProviderId::Codex).enabled);

        store.set_codex_executable(None).unwrap();

        let reloaded = SettingsStore::load(path.clone());
        let codex = reloaded.provider(ProviderId::Codex);
        assert!(codex.enabled);
        assert!(codex.initial_scan_completed);
        assert_eq!(codex.executable_path, None);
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
