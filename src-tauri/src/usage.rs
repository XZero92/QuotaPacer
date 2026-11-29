use crate::settings::LargeProviderFilter;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

pub const LARGE_OVERLAY_WIDTH: f64 = 360.0;
pub const LARGE_EMPTY_GUIDE_HEIGHT: f64 = 240.0;
pub const LARGE_OUTER_PADDING_HEIGHT: f64 = 16.0;
pub const LARGE_HEADER_HEIGHT: f64 = 48.0;
pub const LARGE_FILTER_BAR_HEIGHT: f64 = 32.0;
pub const LARGE_SECTION_HEADER_HEIGHT: f64 = 28.0;
pub const LARGE_MAX_HEIGHT: f64 = 520.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    Codex,
    ClaudeCode,
    Antigravity,
}

impl ProviderId {
    #[cfg(test)]
    pub const ALL: [Self; 3] = [Self::Codex, Self::ClaudeCode, Self::Antigravity];
    pub const REGISTERED: [Self; 3] = [Self::Codex, Self::ClaudeCode, Self::Antigravity];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude_code",
            Self::Antigravity => "antigravity",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
        }
    }
}

pub fn namespaced_window_id(provider: ProviderId, local_id: &str) -> String {
    format!("{}/{local_id}", provider.as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Disabled,
    ConsentRequired,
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
pub enum UsageIssueCode {
    CliNotFound,
    CliExecutableNotFound,
    CliUnsupportedVersion,
    CliAppServerUnsupported,
    CliUsageUnsupported,
    OAuthConsentRequired,
    LoginRequired,
    ApiKeyAuthUnsupported,
    AuthUnsupported,
    TokenRefreshOnNextRun,
    InsufficientScope,
    RateLimited,
    ProcessExited,
    Timeout,
    ParseError,
    QueryFailed,
    RecommendedVersionWarning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScopeKind {
    Account,
    ModelGroup,
    Model,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtraUsageStatus {
    Active,
    LimitReached,
    SpendManaged,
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
    SessionReported,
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
    pub extra_usage: Option<ExtraUsageStatus>,
    pub featured_window_id: Option<String>,
    pub last_successful_at: Option<i64>,
    pub issue_code: Option<UsageIssueCode>,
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
            extra_usage: None,
            featured_window_id: None,
            last_successful_at: None,
            issue_code: None,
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
            extra_usage: None,
            featured_window_id: None,
            last_successful_at: None,
            issue_code: None,
            error_message: None,
        }
    }

    pub fn consent_required(provider: ProviderId) -> Self {
        Self {
            provider,
            enabled: true,
            connection: ConnectionState::ConsentRequired,
            windows: Vec::new(),
            fallback_active: false,
            extra_usage: None,
            featured_window_id: None,
            last_successful_at: None,
            issue_code: Some(UsageIssueCode::OAuthConsentRequired),
            error_message: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn successful(
        provider: ProviderId,
        windows: Vec<UsageWindow>,
        fallback_active: bool,
        extra_usage: Option<ExtraUsageStatus>,
        featured_window_id: Option<String>,
        observed_at: i64,
        warning_code: Option<UsageIssueCode>,
        warning: Option<String>,
    ) -> Self {
        let connection = if windows.is_empty() {
            if extra_usage == Some(ExtraUsageStatus::SpendManaged) {
                ConnectionState::Ready
            } else {
                ConnectionState::NoLimits
            }
        } else {
            ConnectionState::Ready
        };
        Self {
            provider,
            enabled: true,
            connection,
            windows,
            fallback_active,
            extra_usage,
            featured_window_id,
            last_successful_at: Some(observed_at),
            issue_code: warning_code,
            error_message: warning,
        }
    }

    pub fn failure_from(
        previous: &Self,
        connection: ConnectionState,
        issue_code: UsageIssueCode,
        message: impl Into<String>,
    ) -> Self {
        let has_last_value = (!previous.windows.is_empty()
            || previous.extra_usage == Some(ExtraUsageStatus::SpendManaged))
            && previous.last_successful_at.is_some();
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
            extra_usage: if has_last_value {
                previous.extra_usage
            } else {
                None
            },
            featured_window_id: previous.featured_window_id.clone(),
            last_successful_at: previous.last_successful_at,
            issue_code: Some(issue_code),
            error_message: Some(message.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LargeRowKind {
    Short,
    Detail,
    DisplayOnly,
    ReserveWaiting,
    ReserveAvailable,
    ReserveExhausted,
    RegularExhausted,
    StatusBanner,
}

impl LargeRowKind {
    pub const fn height(self) -> f64 {
        match self {
            Self::Short => 80.0,
            Self::Detail => 176.0,
            Self::DisplayOnly => 56.0,
            Self::ReserveWaiting => 48.0,
            Self::ReserveAvailable | Self::ReserveExhausted => 56.0,
            Self::RegularExhausted => 44.0,
            Self::StatusBanner => 52.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeLayoutRow {
    pub kind: LargeRowKind,
    pub window_id: Option<String>,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeLayoutSection {
    pub provider: ProviderId,
    pub show_header: bool,
    pub rows: Vec<LargeLayoutRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeLayoutProjection {
    pub is_empty_guide: bool,
    pub show_filter_bar: bool,
    pub active_filter: LargeProviderFilter,
    pub sections: Vec<LargeLayoutSection>,
    pub width: f64,
    pub height: f64,
}

impl Default for LargeLayoutProjection {
    fn default() -> Self {
        Self {
            is_empty_guide: true,
            show_filter_bar: false,
            active_filter: LargeProviderFilter::All,
            sections: Vec::new(),
            width: LARGE_OVERLAY_WIDTH,
            height: LARGE_EMPTY_GUIDE_HEIGHT,
        }
    }
}

pub fn project_large_layout(
    providers: &[ProviderUsageState],
    requested_filter: LargeProviderFilter,
) -> LargeLayoutProjection {
    let enabled_providers = providers
        .iter()
        .filter(|provider| provider.enabled)
        .collect::<Vec<_>>();
    if enabled_providers.is_empty() {
        return LargeLayoutProjection::default();
    }

    let show_filter_bar = enabled_providers.len() >= 2;
    let active_filter = if !show_filter_bar {
        LargeProviderFilter::All
    } else if let Some(target_provider) = requested_filter.provider() {
        if enabled_providers
            .iter()
            .any(|provider| provider.provider == target_provider)
        {
            requested_filter
        } else {
            LargeProviderFilter::All
        }
    } else {
        LargeProviderFilter::All
    };

    let visible_providers = match active_filter.provider() {
        Some(target) => enabled_providers
            .into_iter()
            .filter(|provider| provider.provider == target)
            .collect::<Vec<_>>(),
        None => enabled_providers,
    };

    let show_section_headers = visible_providers.len() >= 2;
    let mut sections = Vec::with_capacity(visible_providers.len());

    for provider in visible_providers {
        let rows = project_provider_large_rows(provider);
        sections.push(LargeLayoutSection {
            provider: provider.provider,
            show_header: show_section_headers,
            rows,
        });
    }

    let filter_height = if show_filter_bar {
        LARGE_FILTER_BAR_HEIGHT
    } else {
        0.0
    };
    let section_headers_height = sections
        .iter()
        .filter(|section| section.show_header)
        .count() as f64
        * LARGE_SECTION_HEADER_HEIGHT;
    let rows_height: f64 = sections
        .iter()
        .flat_map(|section| section.rows.iter())
        .map(|row| row.height)
        .sum();
    let height = (LARGE_OUTER_PADDING_HEIGHT
        + LARGE_HEADER_HEIGHT
        + filter_height
        + section_headers_height
        + rows_height)
        .min(LARGE_MAX_HEIGHT);

    LargeLayoutProjection {
        is_empty_guide: false,
        show_filter_bar,
        active_filter,
        sections,
        width: LARGE_OVERLAY_WIDTH,
        height,
    }
}

fn project_provider_large_rows(provider: &ProviderUsageState) -> Vec<LargeLayoutRow> {
    if !matches!(
        provider.connection,
        ConnectionState::Ready | ConnectionState::Stale
    ) || provider.windows.is_empty()
    {
        return vec![LargeLayoutRow {
            kind: LargeRowKind::StatusBanner,
            window_id: None,
            height: LargeRowKind::StatusBanner.height(),
        }];
    }

    let mut regular = provider
        .windows
        .iter()
        .filter(|window| window.role == UsageWindowRole::Regular)
        .collect::<Vec<_>>();
    regular.sort_by(|left, right| compare_large_regular_windows(left, right));

    let mut reserves = provider
        .windows
        .iter()
        .filter(|window| window.role == UsageWindowRole::FallbackReserve)
        .collect::<Vec<_>>();
    reserves.sort_by(|left, right| compare_windows(left, right));

    let mut rows = Vec::new();
    for window in regular.into_iter().chain(reserves) {
        let Some(remaining) = valid_percent(window.remaining_percent) else {
            continue;
        };
        if valid_percent(window.used_percent).is_none() {
            continue;
        }
        let kind = if window.role == UsageWindowRole::FallbackReserve {
            if provider.fallback_active {
                if remaining > 0.0 {
                    LargeRowKind::ReserveAvailable
                } else {
                    LargeRowKind::ReserveExhausted
                }
            } else {
                LargeRowKind::ReserveWaiting
            }
        } else if provider.fallback_active {
            if remaining <= 0.0 {
                LargeRowKind::RegularExhausted
            } else {
                continue;
            }
        } else if window.resets_at.is_none() {
            LargeRowKind::DisplayOnly
        } else if window
            .window_duration_mins
            .and_then(|minutes| minutes.checked_mul(60))
            .is_some_and(|seconds| seconds > 0 && seconds < 24 * 60 * 60)
        {
            LargeRowKind::Short
        } else {
            LargeRowKind::Detail
        };

        rows.push(LargeLayoutRow {
            kind,
            window_id: Some(window.id.clone()),
            height: kind.height(),
        });
    }

    if rows.is_empty() {
        rows.push(LargeLayoutRow {
            kind: LargeRowKind::StatusBanner,
            window_id: None,
            height: LargeRowKind::StatusBanner.height(),
        });
    }

    rows
}

fn valid_percent(value: Option<f64>) -> Option<f64> {
    value.filter(|percent| percent.is_finite() && (0.0..=100.0).contains(percent))
}

fn compare_large_regular_windows(left: &UsageWindow, right: &UsageWindow) -> Ordering {
    left.window_duration_mins
        .unwrap_or(i64::MAX)
        .cmp(&right.window_duration_mins.unwrap_or(i64::MAX))
        .then_with(|| compare_windows(left, right))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageViewState {
    pub revision: u64,
    pub providers: Vec<ProviderUsageState>,
    pub large_layout: LargeLayoutProjection,
}

impl UsageViewState {
    pub fn provider(&self, id: ProviderId) -> Option<&ProviderUsageState> {
        self.providers
            .iter()
            .find(|provider| provider.provider == id)
    }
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

    fn regular_window(
        provider: ProviderId,
        id: &str,
        duration_mins: Option<i64>,
        remaining_percent: f64,
        resets_at: Option<i64>,
    ) -> UsageWindow {
        UsageWindow {
            id: namespaced_window_id(provider, id),
            provider,
            scope: if provider == ProviderId::Antigravity {
                ScopeKind::ModelGroup
            } else {
                ScopeKind::Account
            },
            scope_label: (provider == ProviderId::Antigravity).then(|| "Gemini Models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(100.0 - remaining_percent),
            remaining_percent: Some(remaining_percent),
            window_duration_mins: duration_mins,
            resets_at,
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        }
    }

    fn reserve_window(id: &str, remaining_percent: f64) -> UsageWindow {
        UsageWindow {
            id: namespaced_window_id(ProviderId::Codex, id),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: Some("gpt-reserve".to_string()),
            role: UsageWindowRole::FallbackReserve,
            used_percent: Some(100.0 - remaining_percent),
            remaining_percent: Some(remaining_percent),
            window_duration_mins: Some(10_080),
            resets_at: Some(2_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        }
    }

    #[test]
    fn window_id_namespace_preserves_provider_local_suffix() {
        assert_eq!(
            namespaced_window_id(ProviderId::Codex, "codex:primary"),
            "codex/codex:primary"
        );
        assert_eq!(
            namespaced_window_id(ProviderId::Codex, "gpt-reserve:primary"),
            "codex/gpt-reserve:primary"
        );
        assert_eq!(
            namespaced_window_id(ProviderId::Antigravity, "gemini-5h"),
            "antigravity/gemini-5h"
        );
    }

    #[test]
    fn failure_from_marks_previous_windows_as_stale_and_preserves_last_success() {
        let regular = regular_window(
            ProviderId::Codex,
            "codex:primary",
            Some(10_080),
            60.0,
            Some(2_000_000_000),
        );
        let ready = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![regular.clone()],
            false,
            None,
            Some(regular.id),
            1_700_000_000,
            None,
            None,
        );

        let stale = ProviderUsageState::failure_from(
            &ready,
            ConnectionState::Error,
            UsageIssueCode::ProcessExited,
            "연결 끊김",
        );

        assert_eq!(stale.connection, ConnectionState::Stale);
        assert_eq!(stale.last_successful_at, Some(1_700_000_000));
        assert_eq!(stale.windows.len(), 1);
        assert_eq!(stale.windows[0].freshness, Freshness::Stale);
        assert_eq!(stale.issue_code, Some(UsageIssueCode::ProcessExited));
        assert_eq!(stale.error_message.as_deref(), Some("연결 끊김"));
    }

    #[test]
    fn large_layout_projection_handles_single_codex_reserve_and_cap() {
        let short = regular_window(
            ProviderId::Codex,
            "five-hours",
            Some(300),
            80.0,
            Some(2_000_000),
        );
        let weekly = regular_window(
            ProviderId::Codex,
            "weekly",
            Some(10_080),
            60.0,
            Some(2_000_000),
        );
        let reserve = reserve_window("gpt-reserve:primary", 90.0);

        let single = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![short.clone(), weekly.clone()],
            false,
            None,
            Some(short.id.clone()),
            1_000_000,
            None,
            None,
        );
        let projected = project_large_layout(&[single], LargeProviderFilter::All);
        assert!(!projected.is_empty_guide);
        assert!(!projected.show_filter_bar);
        assert_eq!(projected.sections.len(), 1);
        assert!(!projected.sections[0].show_header);
        assert_eq!(projected.height, 16.0 + 48.0 + 80.0 + 176.0);

        // Inactive reserve sits below regular windows at 48px.
        let with_waiting_reserve = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![weekly.clone(), reserve.clone()],
            false,
            None,
            Some(weekly.id.clone()),
            1_000_000,
            None,
            None,
        );
        let waiting = project_large_layout(&[with_waiting_reserve], LargeProviderFilter::All);
        assert_eq!(waiting.height, 16.0 + 48.0 + 176.0 + 48.0);
        assert_eq!(
            waiting.sections[0].rows[1].kind,
            LargeRowKind::ReserveWaiting
        );

        // Active reserve hides remaining regular windows and shows exhausted regular (44px) + reserve (56px).
        let exhausted = regular_window(
            ProviderId::Codex,
            "exhausted",
            Some(300),
            0.0,
            Some(2_000_000),
        );
        let with_active_reserve = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![exhausted, weekly, reserve],
            true,
            None,
            None,
            1_000_000,
            None,
            None,
        );
        let active = project_large_layout(&[with_active_reserve], LargeProviderFilter::All);
        assert_eq!(active.height, 16.0 + 48.0 + 44.0 + 56.0);
        assert_eq!(active.sections[0].rows.len(), 2);
        assert_eq!(
            active.sections[0].rows[0].kind,
            LargeRowKind::RegularExhausted
        );
        assert_eq!(
            active.sections[0].rows[1].kind,
            LargeRowKind::ReserveAvailable
        );

        // Height caps at 520px.
        let many_short = ProviderUsageState::successful(
            ProviderId::Codex,
            (0..8)
                .map(|index| {
                    regular_window(
                        ProviderId::Codex,
                        &format!("w{index}"),
                        Some(300),
                        50.0,
                        Some(2_000_000),
                    )
                })
                .collect(),
            false,
            None,
            None,
            1_000_000,
            None,
            None,
        );
        let capped = project_large_layout(&[many_short], LargeProviderFilter::All);
        assert_eq!(capped.height, 520.0);
    }

    #[test]
    fn large_layout_projection_handles_multi_provider_sections_status_banner_and_display_only() {
        let codex = ProviderUsageState::failure_from(
            &ProviderUsageState::starting(ProviderId::Codex),
            ConnectionState::LoginRequired,
            UsageIssueCode::LoginRequired,
            "login required",
        );
        let agy_5h = regular_window(
            ProviderId::Antigravity,
            "gemini-5h",
            Some(300),
            78.0,
            Some(2_000_000),
        );
        let agy_unused = regular_window(
            ProviderId::Antigravity,
            "3p-weekly",
            Some(10_080),
            100.0,
            None,
        );
        let agy = ProviderUsageState::successful(
            ProviderId::Antigravity,
            vec![agy_5h, agy_unused],
            false,
            None,
            None,
            1_000_000,
            None,
            None,
        );

        let all_view =
            project_large_layout(&[codex.clone(), agy.clone()], LargeProviderFilter::All);
        assert!(!all_view.is_empty_guide);
        assert!(all_view.show_filter_bar);
        assert_eq!(all_view.sections.len(), 2);
        assert!(all_view.sections[0].show_header);
        assert!(all_view.sections[1].show_header);
        assert_eq!(
            all_view.sections[0].rows[0].kind,
            LargeRowKind::StatusBanner
        );
        assert_eq!(all_view.sections[1].rows[0].kind, LargeRowKind::Short);
        assert_eq!(all_view.sections[1].rows[1].kind, LargeRowKind::DisplayOnly);
        // 16 + 48 + 32 (filter) + 28*2 (2 headers) + 52 + 80 + 56 = 340
        assert_eq!(all_view.height, 340.0);

        // Filtering to Antigravity keeps the filter bar (since 2 providers enabled)
        // and omits section headers for single-provider density.
        let filtered = project_large_layout(&[codex, agy], LargeProviderFilter::Antigravity);
        assert!(filtered.show_filter_bar);
        assert_eq!(filtered.active_filter, LargeProviderFilter::Antigravity);
        assert_eq!(filtered.sections.len(), 1);
        assert!(!filtered.sections[0].show_header);
        // 16 + 48 + 32 + 80 + 56 = 232
        assert_eq!(filtered.height, 232.0);

        // Zero enabled providers yields the 240px empty guide.
        let empty = project_large_layout(
            &[
                ProviderUsageState::disabled(ProviderId::Codex),
                ProviderUsageState::disabled(ProviderId::Antigravity),
            ],
            LargeProviderFilter::All,
        );
        assert!(empty.is_empty_guide);
        assert_eq!(empty.height, 240.0);
    }

    #[test]
    fn multi_provider_usage_view_serializes_expected_camel_case_shape() {
        let providers = vec![
            ProviderUsageState::successful(
                ProviderId::Codex,
                vec![regular_window(
                    ProviderId::Codex,
                    "codex:primary",
                    Some(300),
                    60.0,
                    Some(2_000_000),
                )],
                false,
                None,
                Some("codex/codex:primary".to_string()),
                1_000_000,
                None,
                None,
            ),
            ProviderUsageState::successful(
                ProviderId::Antigravity,
                vec![regular_window(
                    ProviderId::Antigravity,
                    "gemini-5h",
                    Some(300),
                    77.5,
                    Some(2_000_000),
                )],
                false,
                None,
                Some("antigravity/gemini-5h".to_string()),
                1_000_000,
                None,
                None,
            ),
        ];
        let large_layout = project_large_layout(&providers, LargeProviderFilter::All);
        let view = UsageViewState {
            revision: 7,
            providers,
            large_layout,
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
        assert_eq!(json["largeLayout"]["showFilterBar"], true);
        assert_eq!(
            json["largeLayout"]["sections"][0]["rows"][0]["kind"],
            "short"
        );
    }
}
