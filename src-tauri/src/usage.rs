use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_CODEX_DISABLED_MESSAGE: &str =
    "Codex 연결이 꺼져 있습니다. 실행 파일을 선택하거나 자동 탐지로 다시 연결하세요.";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    Codex,
    ClaudeCode,
    Antigravity,
}

impl ProviderId {
    pub const ALL: [Self; 3] = [Self::Codex, Self::ClaudeCode, Self::Antigravity];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude_code",
            Self::Antigravity => "antigravity",
        }
    }
}

pub fn namespaced_window_id(provider: ProviderId, local_id: &str) -> String {
    format!("{}/{local_id}", provider.as_str())
}

pub fn split_window_id(id: &str) -> Option<(&str, &str)> {
    id.split_once('/')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Disabled,
    Starting,
    Ready,
    Stale,
    NoLimits,
    CliMissing,
    CliUnsupported,
    LoginRequired,
    UnsupportedAuth,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScopeKind {
    Account,
    ModelGroup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageWindowRole {
    Regular,
    FallbackReserve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Freshness {
    Confirmed,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub id: String,
    pub provider: ProviderId,
    pub scope: ScopeKind,
    pub scope_label: Option<String>,
    pub role: UsageWindowRole,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub window_duration_mins: Option<i64>,
    pub resets_at: Option<i64>,
    pub freshness: Freshness,
    pub observed_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageState {
    pub provider: ProviderId,
    pub enabled: bool,
    pub connection: ConnectionState,
    pub windows: Vec<UsageWindow>,
    pub fallback_active: bool,
    pub featured_window_id: Option<String>,
    pub last_successful_at: Option<i64>,
    pub error_message: Option<String>,
}

impl ProviderUsageState {
    pub fn disabled(provider: ProviderId) -> Self {
        Self {
            provider,
            enabled: false,
            connection: ConnectionState::Disabled,
            windows: Vec::new(),
            fallback_active: false,
            featured_window_id: None,
            last_successful_at: None,
            error_message: None,
        }
    }

    pub fn starting(provider: ProviderId) -> Self {
        Self {
            provider,
            enabled: true,
            connection: ConnectionState::Starting,
            windows: Vec::new(),
            fallback_active: false,
            featured_window_id: None,
            last_successful_at: None,
            error_message: None,
        }
    }

    pub fn successful(
        provider: ProviderId,
        windows: Vec<UsageWindow>,
        fallback_active: bool,
        featured_window_id: Option<String>,
        observed_at: i64,
        warning: Option<String>,
    ) -> Self {
        Self {
            provider,
            enabled: true,
            connection: if windows.is_empty() {
                ConnectionState::NoLimits
            } else {
                ConnectionState::Ready
            },
            windows,
            fallback_active,
            featured_window_id,
            last_successful_at: Some(observed_at),
            error_message: warning,
        }
    }

    pub fn failure_from(
        previous: &Self,
        connection: ConnectionState,
        message: impl Into<String>,
    ) -> Self {
        let has_last_value = !previous.windows.is_empty() && previous.last_successful_at.is_some();
        let windows = if has_last_value {
            previous
                .windows
                .iter()
                .cloned()
                .map(|mut window| {
                    window.freshness = Freshness::Stale;
                    window
                })
                .collect()
        } else {
            previous.windows.clone()
        };
        Self {
            provider: previous.provider,
            enabled: previous.enabled,
            connection: if has_last_value {
                ConnectionState::Stale
            } else {
                connection
            },
            windows,
            fallback_active: previous.fallback_active,
            featured_window_id: previous.featured_window_id.clone(),
            last_successful_at: previous.last_successful_at,
            error_message: Some(message.into()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageViewState {
    pub revision: u64,
    pub providers: Vec<ProviderUsageState>,
}

impl UsageViewState {
    pub fn provider(&self, id: ProviderId) -> Option<&ProviderUsageState> {
        self.providers
            .iter()
            .find(|provider| provider.provider == id)
    }

    pub fn to_legacy_codex_view(&self) -> LegacyUsageViewState {
        match self.provider(ProviderId::Codex) {
            Some(codex) => project_codex_provider_to_legacy(codex),
            None => LegacyUsageViewState::starting(),
        }
    }
}

/// Phase 1 frontend compatibility projection matching `src/types.ts`.
/// Remove in Phase 2 once the React UI migrates to multi-provider `UsageViewState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyConnectionState {
    Starting,
    Ready,
    Stale,
    NoLimits,
    CliMissing,
    CliUnsupported,
    LoginRequired,
    UnsupportedAuth,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LegacyUsageWindowKind {
    Regular,
    LunaReserve,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyUsageWindow {
    pub id: String,
    pub bucket_id: String,
    pub bucket_label: Option<String>,
    pub kind: LegacyUsageWindowKind,
    pub used_percent: i32,
    pub remaining_percent: i32,
    pub window_duration_mins: Option<i64>,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyUsageViewState {
    pub connection: LegacyConnectionState,
    pub windows: Vec<LegacyUsageWindow>,
    pub luna_reserve_active: bool,
    pub featured_window_id: Option<String>,
    pub fetched_at: Option<i64>,
    pub last_successful_at: Option<i64>,
    pub error_message: Option<String>,
}

impl LegacyUsageViewState {
    pub fn starting() -> Self {
        Self {
            connection: LegacyConnectionState::Starting,
            windows: Vec::new(),
            luna_reserve_active: false,
            featured_window_id: None,
            fetched_at: None,
            last_successful_at: None,
            error_message: None,
        }
    }
}

pub fn project_codex_provider_to_legacy(codex: &ProviderUsageState) -> LegacyUsageViewState {
    let connection = match codex.connection {
        ConnectionState::Disabled | ConnectionState::CliMissing => {
            LegacyConnectionState::CliMissing
        }
        ConnectionState::Starting => LegacyConnectionState::Starting,
        ConnectionState::Ready => LegacyConnectionState::Ready,
        ConnectionState::Stale => LegacyConnectionState::Stale,
        ConnectionState::NoLimits => LegacyConnectionState::NoLimits,
        ConnectionState::CliUnsupported => LegacyConnectionState::CliUnsupported,
        ConnectionState::LoginRequired => LegacyConnectionState::LoginRequired,
        ConnectionState::UnsupportedAuth => LegacyConnectionState::UnsupportedAuth,
        ConnectionState::Error => LegacyConnectionState::Error,
    };
    let error_message = if codex.connection == ConnectionState::Disabled {
        codex
            .error_message
            .clone()
            .or_else(|| Some(DEFAULT_CODEX_DISABLED_MESSAGE.to_string()))
    } else {
        codex.error_message.clone()
    };

    let windows = codex
        .windows
        .iter()
        .filter_map(|window| {
            let used = window
                .used_percent
                .filter(|percent| percent.is_finite() && (0.0..=100.0).contains(percent))?;
            let remaining = window
                .remaining_percent
                .filter(|percent| percent.is_finite() && (0.0..=100.0).contains(percent))
                .unwrap_or(100.0 - used);
            let used_percent = used.round().clamp(0.0, 100.0) as i32;
            let remaining_percent = remaining.round().clamp(0.0, 100.0) as i32;
            Some(LegacyUsageWindow {
                id: window.id.clone(),
                bucket_id: codex_bucket_id(&window.id),
                bucket_label: window.scope_label.clone(),
                kind: match window.role {
                    UsageWindowRole::Regular => LegacyUsageWindowKind::Regular,
                    UsageWindowRole::FallbackReserve => LegacyUsageWindowKind::LunaReserve,
                },
                used_percent,
                remaining_percent,
                window_duration_mins: window.window_duration_mins,
                resets_at: window.resets_at,
            })
        })
        .collect::<Vec<_>>();

    let featured_window_id = codex
        .featured_window_id
        .as_ref()
        .filter(|id| windows.iter().any(|window| &window.id == *id))
        .cloned()
        .or_else(|| windows.first().map(|window| window.id.clone()));

    LegacyUsageViewState {
        connection,
        windows,
        luna_reserve_active: codex.fallback_active,
        featured_window_id,
        fetched_at: codex.last_successful_at,
        last_successful_at: codex.last_successful_at,
        error_message,
    }
}

fn codex_bucket_id(window_id: &str) -> String {
    let local = split_window_id(window_id)
        .map(|(_, local)| local)
        .unwrap_or(window_id);
    local
        .rsplit_once(':')
        .map(|(bucket, _)| bucket)
        .unwrap_or(local)
        .to_string()
}

pub fn compare_windows(left: &UsageWindow, right: &UsageWindow) -> Ordering {
    let left_remaining = left
        .remaining_percent
        .filter(|value| value.is_finite())
        .unwrap_or(f64::INFINITY);
    let right_remaining = right
        .remaining_percent
        .filter(|value| value.is_finite())
        .unwrap_or(f64::INFINITY);
    left_remaining
        .total_cmp(&right_remaining)
        .then_with(|| {
            left.resets_at
                .unwrap_or(i64::MAX)
                .cmp(&right.resets_at.unwrap_or(i64::MAX))
        })
        .then_with(|| {
            left.window_duration_mins
                .unwrap_or(i64::MAX)
                .cmp(&right.window_duration_mins.unwrap_or(i64::MAX))
        })
        .then_with(|| left.id.cmp(&right.id))
}

pub fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_id_namespace_preserves_provider_local_suffix() {
        let regular_id = namespaced_window_id(ProviderId::Codex, "codex:primary");
        let reserve_id = namespaced_window_id(ProviderId::Codex, "gpt-reserve:primary");
        let nested_id = namespaced_window_id(ProviderId::Codex, "org/team:secondary");

        assert_eq!(regular_id, "codex/codex:primary");
        assert_eq!(reserve_id, "codex/gpt-reserve:primary");
        assert_eq!(
            split_window_id(&regular_id),
            Some(("codex", "codex:primary"))
        );
        assert_eq!(
            split_window_id(&nested_id),
            Some(("codex", "org/team:secondary"))
        );
        assert_eq!(codex_bucket_id(&regular_id), "codex");
        assert_eq!(codex_bucket_id(&reserve_id), "gpt-reserve");
        assert_eq!(codex_bucket_id(&nested_id), "org/team");
    }

    #[test]
    fn failure_from_marks_previous_windows_as_stale_and_preserves_last_success() {
        let regular = UsageWindow {
            id: namespaced_window_id(ProviderId::Codex, "codex:primary"),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(40.0),
            remaining_percent: Some(60.0),
            window_duration_mins: Some(10_080),
            resets_at: Some(2_000_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_700_000_000),
        };
        let ready = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![regular.clone()],
            false,
            Some(regular.id),
            1_700_000_000,
            None,
        );

        let stale = ProviderUsageState::failure_from(&ready, ConnectionState::Error, "연결 끊김");

        assert_eq!(stale.connection, ConnectionState::Stale);
        assert_eq!(stale.last_successful_at, Some(1_700_000_000));
        assert_eq!(stale.windows.len(), 1);
        assert_eq!(stale.windows[0].freshness, Freshness::Stale);
        assert_eq!(stale.error_message.as_deref(), Some("연결 끊김"));
    }

    #[test]
    fn compat_projection_preserves_frontend_contract_for_codex_and_luna_reserve() {
        let regular_id = namespaced_window_id(ProviderId::Codex, "codex:primary");
        let reserve_id = namespaced_window_id(ProviderId::Codex, "gpt-reserve:primary");
        let codex = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![
                UsageWindow {
                    id: regular_id.clone(),
                    provider: ProviderId::Codex,
                    scope: ScopeKind::Account,
                    scope_label: None,
                    role: UsageWindowRole::Regular,
                    used_percent: Some(100.0),
                    remaining_percent: Some(0.0),
                    window_duration_mins: Some(300),
                    resets_at: Some(10_000),
                    freshness: Freshness::Confirmed,
                    observed_at: Some(5_000),
                },
                UsageWindow {
                    id: reserve_id.clone(),
                    provider: ProviderId::Codex,
                    scope: ScopeKind::Account,
                    scope_label: Some("gpt-reserve".to_string()),
                    role: UsageWindowRole::FallbackReserve,
                    used_percent: Some(10.0),
                    remaining_percent: Some(90.0),
                    window_duration_mins: Some(10_080),
                    resets_at: Some(20_000),
                    freshness: Freshness::Confirmed,
                    observed_at: Some(5_000),
                },
            ],
            true,
            Some(regular_id.clone()),
            5_000,
            None,
        );
        let view = UsageViewState {
            revision: 3,
            providers: vec![codex],
        };

        let legacy = view.to_legacy_codex_view();
        assert_eq!(legacy.connection, LegacyConnectionState::Ready);
        assert!(legacy.luna_reserve_active);
        assert_eq!(
            legacy.featured_window_id.as_deref(),
            Some(regular_id.as_str())
        );
        assert_eq!(legacy.fetched_at, Some(5_000));
        assert_eq!(legacy.last_successful_at, Some(5_000));
        assert_eq!(legacy.windows.len(), 2);
        assert_eq!(legacy.windows[0].id, regular_id);
        assert_eq!(legacy.windows[0].bucket_id, "codex");
        assert_eq!(legacy.windows[0].kind, LegacyUsageWindowKind::Regular);
        assert_eq!(legacy.windows[0].used_percent, 100);
        assert_eq!(legacy.windows[0].remaining_percent, 0);
        assert_eq!(legacy.windows[1].id, reserve_id);
        assert_eq!(legacy.windows[1].bucket_id, "gpt-reserve");
        assert_eq!(
            legacy.windows[1].bucket_label.as_deref(),
            Some("gpt-reserve")
        );
        assert_eq!(legacy.windows[1].kind, LegacyUsageWindowKind::LunaReserve);
        assert_eq!(legacy.windows[1].used_percent, 10);
        assert_eq!(legacy.windows[1].remaining_percent, 90);

        let json = serde_json::to_value(&legacy).unwrap();
        assert_eq!(json["connection"], "ready");
        assert_eq!(json["lunaReserveActive"], true);
        assert_eq!(json["featuredWindowId"], "codex/codex:primary");
        assert_eq!(json["windows"][1]["kind"], "lunaReserve");
        assert_eq!(json["windows"][1]["bucketId"], "gpt-reserve");
    }

    #[test]
    fn compat_projection_maps_disabled_codex_to_cli_missing_recovery_state() {
        let view = UsageViewState {
            revision: 1,
            providers: vec![ProviderUsageState::disabled(ProviderId::Codex)],
        };

        let legacy = view.to_legacy_codex_view();
        assert_eq!(legacy.connection, LegacyConnectionState::CliMissing);
        assert!(legacy.windows.is_empty());
        assert!(!legacy.luna_reserve_active);
        assert_eq!(
            legacy.error_message.as_deref(),
            Some(DEFAULT_CODEX_DISABLED_MESSAGE)
        );
    }

    #[test]
    fn compat_projection_omits_windows_without_valid_used_percent() {
        let valid_id = namespaced_window_id(ProviderId::Codex, "codex:secondary");
        let missing_id = namespaced_window_id(ProviderId::Codex, "codex:primary");
        let nan_id = namespaced_window_id(ProviderId::Codex, "codex:nan");
        let out_of_range_id = namespaced_window_id(ProviderId::Codex, "codex:invalid");
        let codex = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![
                UsageWindow {
                    id: missing_id.clone(),
                    provider: ProviderId::Codex,
                    scope: ScopeKind::Account,
                    scope_label: None,
                    role: UsageWindowRole::Regular,
                    used_percent: None,
                    remaining_percent: None,
                    window_duration_mins: Some(300),
                    resets_at: Some(10_000),
                    freshness: Freshness::Confirmed,
                    observed_at: Some(5_000),
                },
                UsageWindow {
                    id: nan_id,
                    provider: ProviderId::Codex,
                    scope: ScopeKind::Account,
                    scope_label: None,
                    role: UsageWindowRole::Regular,
                    used_percent: Some(f64::NAN),
                    remaining_percent: Some(f64::NAN),
                    window_duration_mins: Some(300),
                    resets_at: Some(10_000),
                    freshness: Freshness::Confirmed,
                    observed_at: Some(5_000),
                },
                UsageWindow {
                    id: out_of_range_id,
                    provider: ProviderId::Codex,
                    scope: ScopeKind::Account,
                    scope_label: None,
                    role: UsageWindowRole::Regular,
                    used_percent: Some(150.0),
                    remaining_percent: Some(-50.0),
                    window_duration_mins: Some(300),
                    resets_at: Some(10_000),
                    freshness: Freshness::Confirmed,
                    observed_at: Some(5_000),
                },
                UsageWindow {
                    id: valid_id.clone(),
                    provider: ProviderId::Codex,
                    scope: ScopeKind::Account,
                    scope_label: None,
                    role: UsageWindowRole::Regular,
                    used_percent: Some(35.0),
                    remaining_percent: Some(65.0),
                    window_duration_mins: Some(10_080),
                    resets_at: Some(20_000),
                    freshness: Freshness::Confirmed,
                    observed_at: Some(5_000),
                },
            ],
            false,
            Some(missing_id),
            5_000,
            None,
        );

        let legacy = project_codex_provider_to_legacy(&codex);
        assert_eq!(legacy.windows.len(), 1);
        assert_eq!(legacy.windows[0].id, valid_id);
        assert_eq!(legacy.windows[0].used_percent, 35);
        assert_eq!(legacy.windows[0].remaining_percent, 65);
        assert_eq!(
            legacy.featured_window_id.as_deref(),
            Some(valid_id.as_str())
        );
    }

    #[test]
    fn multi_provider_usage_view_serializes_expected_camel_case_shape() {
        let view = UsageViewState {
            revision: 7,
            providers: vec![
                ProviderUsageState::successful(
                    ProviderId::Codex,
                    vec![UsageWindow {
                        id: "codex/codex:primary".to_string(),
                        provider: ProviderId::Codex,
                        scope: ScopeKind::Account,
                        scope_label: None,
                        role: UsageWindowRole::Regular,
                        used_percent: Some(40.0),
                        remaining_percent: Some(60.0),
                        window_duration_mins: Some(300),
                        resets_at: Some(2_000_000),
                        freshness: Freshness::Confirmed,
                        observed_at: Some(1_000_000),
                    }],
                    false,
                    Some("codex/codex:primary".to_string()),
                    1_000_000,
                    None,
                ),
                ProviderUsageState::successful(
                    ProviderId::Antigravity,
                    vec![UsageWindow {
                        id: "antigravity/gemini-5h".to_string(),
                        provider: ProviderId::Antigravity,
                        scope: ScopeKind::ModelGroup,
                        scope_label: Some("Gemini Models".to_string()),
                        role: UsageWindowRole::Regular,
                        used_percent: Some(22.5),
                        remaining_percent: Some(77.5),
                        window_duration_mins: Some(300),
                        resets_at: Some(2_000_000),
                        freshness: Freshness::Confirmed,
                        observed_at: Some(1_000_000),
                    }],
                    false,
                    Some("antigravity/gemini-5h".to_string()),
                    1_000_000,
                    None,
                ),
            ],
        };

        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["revision"], 7);
        assert_eq!(json["providers"][0]["provider"], "codex");
        assert_eq!(json["providers"][0]["windows"][0]["scope"], "account");
        assert_eq!(json["providers"][1]["provider"], "antigravity");
        assert_eq!(json["providers"][1]["windows"][0]["scope"], "modelGroup");
        assert_eq!(
            json["providers"][1]["windows"][0]["scopeLabel"],
            "Gemini Models"
        );
        assert_eq!(json["providers"][1]["windows"][0]["remainingPercent"], 77.5);
    }
}
