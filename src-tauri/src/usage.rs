use crate::settings::{effective_display_providers, normalize_hidden_scopes};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

/// Small uses one ring-cell grammar for every N ≥ 1:
/// width = SMALL_PADDING + SMALL_CELL_WIDTH · N + SMALL_MENU_GUTTER (98 / 170 / 242).
/// Only the empty guide (no enabled provider) keeps a wider text capsule.
pub const SMALL_EMPTY_WIDTH: f64 = 152.0;
pub const SMALL_HEIGHT: f64 = 56.0;
pub const SMALL_CELL_WIDTH: f64 = 72.0;
pub const SMALL_PADDING: f64 = 12.0;
pub const SMALL_MENU_GUTTER: f64 = 14.0;
pub const MIDDLE_WIDTH: f64 = 300.0;
pub const MIDDLE_SINGLE_HEIGHT: f64 = 72.0;
pub const MIDDLE_LANE_HEIGHT: f64 = 36.0;
pub const MIDDLE_MULTI_PADDING: f64 = 12.0;
pub const LARGE_OVERLAY_WIDTH: f64 = 360.0;
pub const LARGE_EMPTY_GUIDE_HEIGHT: f64 = 240.0;
pub const LARGE_HEADER_HEIGHT: f64 = 40.0;
pub const LARGE_BLOCK_HEADER_HEIGHT: f64 = 22.0;
pub const LARGE_BLOCK_GAP: f64 = 6.0;
pub const LARGE_BOTTOM_PADDING: f64 = 8.0;
pub const LARGE_LANE_HEIGHT: f64 = 44.0;
pub const LARGE_FOOTNOTE_HEIGHT: f64 = 20.0;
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
#[cfg_attr(test, derive(Deserialize))]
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
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum UsageIssueCode {
    CliNotFound,
    CliExecutableNotFound,
    CliUnsupportedVersion,
    CliAppServerUnsupported,
    CliUsageUnsupported,
    #[serde(rename = "oauthConsentRequired")]
    OAuthConsentRequired,
    WaitingForSession,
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
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum ScopeKind {
    Account,
    ModelGroup,
    Model,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum ExtraUsageStatus {
    Active,
    LimitReached,
    SpendManaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum UsageWindowRole {
    Regular,
    FallbackReserve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum Freshness {
    Confirmed,
    SessionReported,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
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
#[cfg_attr(test, derive(Deserialize))]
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
    /// Window lane for a sub-day limit (e.g. 5 hours).
    Short,
    /// Window lane for a limit of a day or longer (e.g. weekly).
    Detail,
    /// Window lane for a limit without a reset time (no pace forecast).
    DisplayOnly,
    /// Window lane for an active fallback reserve that still has capacity.
    ReserveAvailable,
    /// Window lane for an active fallback reserve that has run out.
    ReserveExhausted,
    /// Lane that explains a provider connection problem or consent step.
    StatusBanner,
    /// Footnote: an inactive fallback reserve waiting behind the regular limits.
    ReserveWaiting,
    /// Footnote: a regular window that hit 0% while the reserve carries the load.
    RegularExhausted,
    /// Footnote: a model group whose every window is untouched (100%, no reset time).
    UnusedGroup,
}

impl LargeRowKind {
    pub const fn height(self) -> f64 {
        match self {
            Self::Short
            | Self::Detail
            | Self::DisplayOnly
            | Self::ReserveAvailable
            | Self::ReserveExhausted
            | Self::StatusBanner => LARGE_LANE_HEIGHT,
            Self::ReserveWaiting | Self::RegularExhausted | Self::UnusedGroup => {
                LARGE_FOOTNOTE_HEIGHT
            }
        }
    }

    const fn is_footnote(self) -> bool {
        matches!(
            self,
            Self::ReserveWaiting | Self::RegularExhausted | Self::UnusedGroup
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeLayoutRow {
    pub kind: LargeRowKind,
    pub window_id: Option<String>,
    /// Every window folded into this row (only `UnusedGroup` folds more than one).
    pub window_ids: Vec<String>,
    /// Model group label for `UnusedGroup` rows.
    pub group_label: Option<String>,
    pub height: f64,
}

impl LargeLayoutRow {
    fn window(kind: LargeRowKind, window: &UsageWindow) -> Self {
        Self {
            kind,
            window_id: Some(window.id.clone()),
            window_ids: vec![window.id.clone()],
            group_label: None,
            height: kind.height(),
        }
    }

    fn status_banner() -> Self {
        Self {
            kind: LargeRowKind::StatusBanner,
            window_id: None,
            window_ids: Vec::new(),
            group_label: None,
            height: LargeRowKind::StatusBanner.height(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeLayoutSection {
    pub provider: ProviderId,
    pub show_header: bool,
    pub rows: Vec<LargeLayoutRow>,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeLayoutProjection {
    pub is_empty_guide: bool,
    pub show_provider_chips: bool,
    pub sections: Vec<LargeLayoutSection>,
    pub width: f64,
    /// Window height: the content height capped at `LARGE_MAX_HEIGHT`.
    pub height: f64,
    /// Full content height; larger than `height` when the board scrolls.
    pub content_height: f64,
}

impl Default for LargeLayoutProjection {
    fn default() -> Self {
        Self {
            is_empty_guide: true,
            show_provider_chips: false,
            sections: Vec::new(),
            width: LARGE_OVERLAY_WIDTH,
            height: LARGE_EMPTY_GUIDE_HEIGHT,
            content_height: LARGE_EMPTY_GUIDE_HEIGHT,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactLayoutProjection {
    pub width: f64,
    pub height: f64,
    /// Height of one provider lane/cell inside the capsule.
    pub lane_height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayLayoutProjection {
    /// Enabled providers in registry order.
    pub enabled_providers: Vec<ProviderId>,
    /// Providers drawn on the overlay (saved display set ∩ enabled, with fallback).
    pub display_providers: Vec<ProviderId>,
    pub small: CompactLayoutProjection,
    pub middle: CompactLayoutProjection,
    pub large: LargeLayoutProjection,
}

impl Default for OverlayLayoutProjection {
    fn default() -> Self {
        project_overlay_layout(&[], &ProviderId::REGISTERED)
    }
}

/// Single source of truth for every overlay size. React renders exactly these
/// providers, cells, lanes and rows, and Rust sizes the window from the same numbers.
pub fn project_overlay_layout(
    providers: &[ProviderUsageState],
    saved_display_providers: &[ProviderId],
) -> OverlayLayoutProjection {
    let enabled_providers = ProviderId::REGISTERED
        .into_iter()
        .filter(|id| {
            providers
                .iter()
                .any(|provider| provider.provider == *id && provider.enabled)
        })
        .collect::<Vec<_>>();
    let display_providers =
        effective_display_providers(saved_display_providers, &enabled_providers);
    let count = display_providers.len().max(1) as f64;

    let small = CompactLayoutProjection {
        width: if display_providers.is_empty() {
            SMALL_EMPTY_WIDTH
        } else {
            SMALL_PADDING + SMALL_CELL_WIDTH * count + SMALL_MENU_GUTTER
        },
        height: SMALL_HEIGHT,
        lane_height: SMALL_HEIGHT,
    };
    let middle = if display_providers.len() >= 2 {
        CompactLayoutProjection {
            width: MIDDLE_WIDTH,
            height: MIDDLE_MULTI_PADDING + MIDDLE_LANE_HEIGHT * count,
            lane_height: MIDDLE_LANE_HEIGHT,
        }
    } else {
        CompactLayoutProjection {
            width: MIDDLE_WIDTH,
            height: MIDDLE_SINGLE_HEIGHT,
            lane_height: MIDDLE_SINGLE_HEIGHT,
        }
    };

    let large = if display_providers.is_empty() {
        LargeLayoutProjection::default()
    } else {
        let show_section_headers = display_providers.len() >= 2;
        let sections = display_providers
            .iter()
            .filter_map(|id| providers.iter().find(|provider| provider.provider == *id))
            .map(|provider| {
                let rows = project_provider_large_rows(provider);
                let rows_height: f64 = rows.iter().map(|row| row.height).sum();
                let header_height = if show_section_headers {
                    LARGE_BLOCK_HEADER_HEIGHT
                } else {
                    0.0
                };
                LargeLayoutSection {
                    provider: provider.provider,
                    show_header: show_section_headers,
                    rows,
                    height: header_height + rows_height,
                }
            })
            .collect::<Vec<_>>();
        let gaps = sections.len().saturating_sub(1) as f64 * LARGE_BLOCK_GAP;
        let content_height = LARGE_HEADER_HEIGHT
            + sections.iter().map(|section| section.height).sum::<f64>()
            + gaps
            + LARGE_BOTTOM_PADDING;
        LargeLayoutProjection {
            is_empty_guide: false,
            show_provider_chips: enabled_providers.len() >= 2,
            sections,
            width: LARGE_OVERLAY_WIDTH,
            height: content_height.min(LARGE_MAX_HEIGHT),
            content_height,
        }
    };

    OverlayLayoutProjection {
        enabled_providers,
        display_providers,
        small,
        middle,
        large,
    }
}

fn project_provider_large_rows(provider: &ProviderUsageState) -> Vec<LargeLayoutRow> {
    if !matches!(
        provider.connection,
        ConnectionState::Ready | ConnectionState::Stale
    ) || provider.windows.is_empty()
    {
        return vec![LargeLayoutRow::status_banner()];
    }

    let valid = |window: &&UsageWindow| {
        valid_percent(window.remaining_percent).is_some()
            && valid_percent(window.used_percent).is_some()
    };
    let group_order = model_group_order(provider);
    let mut regular = provider
        .windows
        .iter()
        .filter(|window| window.role == UsageWindowRole::Regular)
        .filter(valid)
        .collect::<Vec<_>>();
    regular.sort_by(|left, right| {
        group_rank(&group_order, left)
            .cmp(&group_rank(&group_order, right))
            .then_with(|| compare_large_regular_windows(left, right))
    });
    let mut reserves = provider
        .windows
        .iter()
        .filter(|window| window.role == UsageWindowRole::FallbackReserve)
        .filter(valid)
        .collect::<Vec<_>>();
    reserves.sort_by(|left, right| compare_windows(left, right));

    let unused_groups = group_order
        .iter()
        .filter(|label| {
            let members = regular
                .iter()
                .filter(|window| window_group(window) == Some(label.as_str()))
                .collect::<Vec<_>>();
            !members.is_empty() && members.iter().all(|window| is_untouched_window(window))
        })
        .cloned()
        .collect::<Vec<_>>();

    let mut lanes = Vec::new();
    let mut footnotes = Vec::new();
    for label in &unused_groups {
        let window_ids = regular
            .iter()
            .filter(|window| window_group(window) == Some(label.as_str()))
            .map(|window| window.id.clone())
            .collect::<Vec<_>>();
        footnotes.push(LargeLayoutRow {
            kind: LargeRowKind::UnusedGroup,
            window_id: window_ids.first().cloned(),
            window_ids,
            group_label: Some(label.clone()),
            height: LargeRowKind::UnusedGroup.height(),
        });
    }

    for window in regular {
        if window_group(window).is_some_and(|label| unused_groups.iter().any(|u| u == label)) {
            continue;
        }
        let remaining = window.remaining_percent.unwrap_or(0.0);
        let kind = if provider.fallback_active {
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
        let row = LargeLayoutRow::window(kind, window);
        if kind.is_footnote() {
            footnotes.push(row);
        } else {
            lanes.push(row);
        }
    }

    for window in reserves {
        let remaining = window.remaining_percent.unwrap_or(0.0);
        let kind = if provider.fallback_active {
            if remaining > 0.0 {
                LargeRowKind::ReserveAvailable
            } else {
                LargeRowKind::ReserveExhausted
            }
        } else {
            LargeRowKind::ReserveWaiting
        };
        let row = LargeLayoutRow::window(kind, window);
        if kind.is_footnote() {
            footnotes.push(row);
        } else {
            // The active reserve is what the user is spending now: lead with it.
            lanes.insert(0, row);
        }
    }

    // Footnotes always trail the lanes: exhausted regular limits first, then the
    // waiting reserve, then folded model groups.
    footnotes.sort_by_key(|row| match row.kind {
        LargeRowKind::RegularExhausted => 0,
        LargeRowKind::ReserveWaiting => 1,
        _ => 2,
    });
    lanes.extend(footnotes);
    if lanes.is_empty() {
        lanes.push(LargeLayoutRow::status_banner());
    }
    lanes
}

fn window_group(window: &UsageWindow) -> Option<&str> {
    (window.scope == ScopeKind::ModelGroup)
        .then_some(window.scope_label.as_deref())
        .flatten()
}

fn model_group_order(provider: &ProviderUsageState) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for window in &provider.windows {
        if window.role != UsageWindowRole::Regular {
            continue;
        }
        if let Some(label) = window_group(window) {
            if !order.iter().any(|existing| existing == label) {
                order.push(label.to_string());
            }
        }
    }
    order
}

fn group_rank(order: &[String], window: &UsageWindow) -> usize {
    window_group(window)
        .and_then(|label| order.iter().position(|existing| existing == label))
        .unwrap_or(0)
}

/// Antigravity reports untouched buckets with no reset time and a full quota.
fn is_untouched_window(window: &UsageWindow) -> bool {
    window.resets_at.is_none()
        && window
            .remaining_percent
            .is_some_and(|remaining| remaining >= 100.0 - f64::EPSILON)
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderScopeInfo {
    pub available_scopes: Vec<String>,
    pub has_base_windows: bool,
}

/// Returns the user-hideable scope label for a regular window, if any.
/// Fallback reserve windows and unlabeled base account windows are never hideable.
pub fn hideable_scope_label(window: &UsageWindow) -> Option<&str> {
    if window.role != UsageWindowRole::Regular {
        return None;
    }
    window
        .scope_label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty())
}

pub fn collect_provider_scope_info(windows: &[UsageWindow]) -> ProviderScopeInfo {
    let mut available_scopes = Vec::new();
    let mut has_base_windows = false;
    for window in windows {
        if window.role != UsageWindowRole::Regular {
            continue;
        }
        if let Some(label) = hideable_scope_label(window) {
            available_scopes.push(label.to_string());
        } else {
            has_base_windows = true;
        }
    }
    ProviderScopeInfo {
        available_scopes: normalize_hidden_scopes(&available_scopes),
        has_base_windows,
    }
}

/// Filters hidden model/category scopes out of `raw`.
/// If hiding would remove every regular window when at least one regular window exists,
/// falls back to keeping the raw state intact (mirroring `effective_display_providers`).
pub fn filter_provider_state(
    raw: &ProviderUsageState,
    hidden_scopes: &[String],
) -> ProviderUsageState {
    if hidden_scopes.is_empty() || raw.windows.is_empty() {
        return raw.clone();
    }
    let had_regular = raw
        .windows
        .iter()
        .any(|window| window.role == UsageWindowRole::Regular);
    let filtered_windows = raw
        .windows
        .iter()
        .filter(|window| {
            !hideable_scope_label(window)
                .is_some_and(|label| hidden_scopes.iter().any(|hidden| hidden.trim() == label))
        })
        .cloned()
        .collect::<Vec<_>>();
    let has_regular = filtered_windows
        .iter()
        .any(|window| window.role == UsageWindowRole::Regular);
    if had_regular && !has_regular {
        return raw.clone();
    }

    let fallback_active = if raw.fallback_active {
        filtered_windows.iter().any(|window| {
            window.role == UsageWindowRole::FallbackReserve
                && window
                    .remaining_percent
                    .is_some_and(|percent| percent > 0.0)
        }) && filtered_windows.iter().any(|window| {
            window.role == UsageWindowRole::Regular
                && window
                    .remaining_percent
                    .is_some_and(|percent| percent <= 0.0)
        })
    } else {
        false
    };
    let featured_window_id = raw
        .featured_window_id
        .as_ref()
        .filter(|id| filtered_windows.iter().any(|window| &window.id == *id))
        .cloned()
        .or_else(|| filtered_windows.first().map(|window| window.id.clone()));

    let mut filtered = raw.clone();
    filtered.windows = filtered_windows;
    filtered.fallback_active = fallback_active;
    filtered.featured_window_id = featured_window_id;
    filtered
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageViewState {
    pub revision: u64,
    pub providers: Vec<ProviderUsageState>,
    pub layout: OverlayLayoutProjection,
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

    fn ready(
        provider: ProviderId,
        windows: Vec<UsageWindow>,
        fallback_active: bool,
    ) -> ProviderUsageState {
        ProviderUsageState::successful(
            provider,
            windows,
            fallback_active,
            None,
            None,
            1_000_000,
            None,
            None,
        )
    }

    fn kinds(section: &LargeLayoutSection) -> Vec<LargeRowKind> {
        section.rows.iter().map(|row| row.kind).collect()
    }

    #[test]
    fn single_provider_layout_omits_block_headers_and_uses_uniform_lanes() {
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
        let layout = project_overlay_layout(
            &[ready(ProviderId::Codex, vec![weekly, short], false)],
            &ProviderId::REGISTERED,
        );
        assert_eq!(layout.display_providers, vec![ProviderId::Codex]);
        assert_eq!((layout.small.width, layout.small.height), (98.0, 56.0));
        assert_eq!((layout.middle.width, layout.middle.height), (300.0, 72.0));
        let large = &layout.large;
        assert!(!large.is_empty_guide);
        assert!(!large.show_provider_chips);
        assert!(!large.sections[0].show_header);
        assert_eq!(
            kinds(&large.sections[0]),
            vec![LargeRowKind::Short, LargeRowKind::Detail]
        );
        // header 40 + two 44px lanes + bottom 8
        assert_eq!(large.height, 40.0 + 44.0 * 2.0 + 8.0);
        assert_eq!(large.content_height, large.height);
    }

    #[test]
    fn reserve_rows_lead_when_active_and_fold_into_footnotes_otherwise() {
        let weekly = regular_window(
            ProviderId::Codex,
            "weekly",
            Some(10_080),
            60.0,
            Some(2_000_000),
        );
        let reserve = reserve_window("gpt-reserve:primary", 90.0);
        let waiting = project_overlay_layout(
            &[ready(
                ProviderId::Codex,
                vec![reserve.clone(), weekly.clone()],
                false,
            )],
            &[ProviderId::Codex],
        );
        assert_eq!(
            kinds(&waiting.large.sections[0]),
            vec![LargeRowKind::Detail, LargeRowKind::ReserveWaiting]
        );
        assert_eq!(waiting.large.height, 40.0 + 44.0 + 20.0 + 8.0);

        let exhausted = regular_window(
            ProviderId::Codex,
            "five-hours",
            Some(300),
            0.0,
            Some(2_000_000),
        );
        let active = project_overlay_layout(
            &[ready(
                ProviderId::Codex,
                vec![exhausted, weekly, reserve],
                true,
            )],
            &[ProviderId::Codex],
        );
        // Active reserve first, non-exhausted regular windows hidden, 0% regular as footnote.
        assert_eq!(
            kinds(&active.large.sections[0]),
            vec![
                LargeRowKind::ReserveAvailable,
                LargeRowKind::RegularExhausted
            ]
        );
        assert_eq!(active.large.height, 40.0 + 44.0 + 20.0 + 8.0);
    }

    #[test]
    fn untouched_model_groups_collapse_into_one_footnote() {
        let mut gemini_5h = regular_window(
            ProviderId::Antigravity,
            "gemini-5h",
            Some(300),
            78.0,
            Some(2_000_000),
        );
        gemini_5h.scope_label = Some("Gemini Models".to_string());
        let mut third_party_5h =
            regular_window(ProviderId::Antigravity, "3p-5h", Some(300), 100.0, None);
        third_party_5h.scope_label = Some("Claude and GPT models".to_string());
        let mut third_party_weekly = regular_window(
            ProviderId::Antigravity,
            "3p-weekly",
            Some(10_080),
            100.0,
            None,
        );
        third_party_weekly.scope_label = Some("Claude and GPT models".to_string());
        let mut gemini_weekly = regular_window(
            ProviderId::Antigravity,
            "gemini-weekly",
            Some(10_080),
            40.0,
            Some(2_000_000),
        );
        gemini_weekly.scope_label = Some("Gemini Models".to_string());

        let layout = project_overlay_layout(
            &[ready(
                ProviderId::Antigravity,
                vec![third_party_weekly, gemini_weekly, third_party_5h, gemini_5h],
                false,
            )],
            &ProviderId::REGISTERED,
        );
        let section = &layout.large.sections[0];
        assert_eq!(
            kinds(section),
            vec![
                LargeRowKind::Short,
                LargeRowKind::Detail,
                LargeRowKind::UnusedGroup
            ]
        );
        let folded = &section.rows[2];
        assert_eq!(folded.group_label.as_deref(), Some("Claude and GPT models"));
        assert_eq!(folded.window_ids.len(), 2);
        assert_eq!(section.height, 44.0 * 2.0 + 20.0);
    }

    #[test]
    fn multi_provider_layout_follows_the_display_set_and_caps_large_height() {
        let codex = ProviderUsageState::failure_from(
            &ProviderUsageState::starting(ProviderId::Codex),
            ConnectionState::LoginRequired,
            UsageIssueCode::LoginRequired,
            "login required",
        );
        let claude = ready(
            ProviderId::ClaudeCode,
            vec![
                regular_window(
                    ProviderId::ClaudeCode,
                    "five_hour",
                    Some(300),
                    70.0,
                    Some(2_000_000),
                ),
                regular_window(
                    ProviderId::ClaudeCode,
                    "seven_day",
                    Some(10_080),
                    41.0,
                    Some(2_000_000),
                ),
            ],
            false,
        );
        let agy = ready(
            ProviderId::Antigravity,
            vec![regular_window(
                ProviderId::Antigravity,
                "gemini-5h",
                Some(300),
                78.0,
                Some(2_000_000),
            )],
            false,
        );
        let providers = vec![codex, claude, agy];

        let all = project_overlay_layout(&providers, &ProviderId::REGISTERED);
        assert_eq!(all.display_providers, ProviderId::REGISTERED.to_vec());
        assert_eq!(
            (all.small.width, all.small.height),
            (12.0 + 72.0 * 3.0 + 14.0, 56.0)
        );
        assert_eq!(
            (all.middle.width, all.middle.height),
            (300.0, 12.0 + 36.0 * 3.0)
        );
        assert!(all.large.show_provider_chips);
        assert!(all.large.sections.iter().all(|section| section.show_header));
        assert_eq!(
            kinds(&all.large.sections[0]),
            vec![LargeRowKind::StatusBanner]
        );
        // 40 + (22+44) + (22+88) + (22+44) + 2 gaps*6 + 8
        assert_eq!(
            all.large.content_height,
            40.0 + 66.0 + 110.0 + 66.0 + 12.0 + 8.0
        );

        let two = project_overlay_layout(
            &providers,
            &[ProviderId::ClaudeCode, ProviderId::Antigravity],
        );
        assert_eq!(
            two.display_providers,
            vec![ProviderId::ClaudeCode, ProviderId::Antigravity]
        );
        assert_eq!(two.small.width, 12.0 + 72.0 * 2.0 + 14.0);
        assert_eq!(two.middle.height, 12.0 + 36.0 * 2.0);
        assert!(two.large.show_provider_chips);

        // A saved set without enabled overlap falls back to every enabled provider.
        let fallback = project_overlay_layout(&providers[1..], &[ProviderId::Codex]);
        assert_eq!(
            fallback.display_providers,
            vec![ProviderId::ClaudeCode, ProviderId::Antigravity]
        );

        let many = ready(
            ProviderId::Codex,
            (0..12)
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
        );
        let capped = project_overlay_layout(&[many], &[ProviderId::Codex]);
        assert_eq!(capped.large.height, 520.0);
        assert!(capped.large.content_height > 520.0);

        let empty = project_overlay_layout(
            &[
                ProviderUsageState::disabled(ProviderId::Codex),
                ProviderUsageState::disabled(ProviderId::Antigravity),
            ],
            &ProviderId::REGISTERED,
        );
        assert!(empty.large.is_empty_guide);
        assert!(empty.display_providers.is_empty());
        assert_eq!(empty.large.height, 240.0);
        assert_eq!((empty.small.width, empty.middle.height), (152.0, 72.0));
    }

    #[test]
    fn multi_provider_usage_view_serializes_expected_camel_case_shape() {
        let providers = vec![
            ready(
                ProviderId::Codex,
                vec![regular_window(
                    ProviderId::Codex,
                    "codex:primary",
                    Some(300),
                    60.0,
                    Some(2_000_000),
                )],
                false,
            ),
            ready(
                ProviderId::Antigravity,
                vec![regular_window(
                    ProviderId::Antigravity,
                    "gemini-5h",
                    Some(300),
                    77.5,
                    Some(2_000_000),
                )],
                false,
            ),
        ];
        let layout = project_overlay_layout(&providers, &ProviderId::REGISTERED);
        let view = UsageViewState {
            revision: 7,
            providers,
            layout,
        };

        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["revision"], 7);
        assert_eq!(json["providers"][0]["provider"], "codex");
        assert_eq!(json["providers"][1]["windows"][0]["scope"], "modelGroup");
        assert_eq!(json["providers"][1]["windows"][0]["remainingPercent"], 77.5);
        assert_eq!(
            json["layout"]["displayProviders"],
            serde_json::json!(["codex", "antigravity"])
        );
        assert_eq!(json["layout"]["small"]["width"], 170.0);
        assert_eq!(json["layout"]["middle"]["laneHeight"], 36.0);
        assert_eq!(json["layout"]["large"]["showProviderChips"], true);
        assert_eq!(
            json["layout"]["large"]["sections"][0]["rows"][0]["kind"],
            "short"
        );
        assert_eq!(
            json["layout"]["large"]["sections"][0]["rows"][0]["windowIds"],
            serde_json::json!(["codex/codex:primary"])
        );
    }

    #[test]
    fn filter_provider_state_hides_selected_antigravity_group_and_falls_back_when_all_hidden() {
        let gemini_5h = regular_window(
            ProviderId::Antigravity,
            "gemini-5h",
            Some(300),
            78.0,
            Some(2_000_000),
        );
        let mut tp_5h = regular_window(ProviderId::Antigravity, "3p-5h", Some(300), 100.0, None);
        tp_5h.scope_label = Some("Claude and GPT models".to_string());
        let mut tp_weekly = regular_window(
            ProviderId::Antigravity,
            "3p-weekly",
            Some(10_080),
            100.0,
            None,
        );
        tp_weekly.scope_label = Some("Claude and GPT models".to_string());

        let raw = ProviderUsageState::successful(
            ProviderId::Antigravity,
            vec![gemini_5h.clone(), tp_5h.clone(), tp_weekly.clone()],
            false,
            None,
            Some(tp_5h.id.clone()),
            1_000_000,
            None,
            None,
        );

        let scope_info = collect_provider_scope_info(&raw.windows);
        assert!(!scope_info.has_base_windows);
        assert_eq!(
            scope_info.available_scopes,
            vec![
                "Claude and GPT models".to_string(),
                "Gemini Models".to_string()
            ]
        );

        let filtered = filter_provider_state(&raw, &["Claude and GPT models".to_string()]);
        assert_eq!(filtered.windows.len(), 1);
        assert_eq!(filtered.windows[0].id, gemini_5h.id);
        assert_eq!(
            filtered.featured_window_id.as_deref(),
            Some(gemini_5h.id.as_str())
        );

        // Layout projection reflects filtered windows: no unusedGroup footnote remains.
        let layout = project_overlay_layout(&[filtered], &ProviderId::REGISTERED);
        assert_eq!(layout.large.sections[0].rows.len(), 1);
        assert_eq!(layout.large.sections[0].rows[0].kind, LargeRowKind::Short);

        // Hiding every observed group falls back to keeping all windows.
        let fallback = filter_provider_state(
            &raw,
            &[
                "Claude and GPT models".to_string(),
                "Gemini Models".to_string(),
            ],
        );
        assert_eq!(fallback.windows.len(), 3);
    }

    #[test]
    fn filter_provider_state_supports_claude_models_and_codex_labeled_buckets_but_keeps_reserve() {
        let claude_5h = regular_window(
            ProviderId::ClaudeCode,
            "five_hour",
            Some(300),
            70.0,
            Some(2_000_000),
        );
        let mut claude_sonnet = regular_window(
            ProviderId::ClaudeCode,
            "weekly:sonnet",
            Some(10_080),
            40.0,
            Some(2_500_000),
        );
        claude_sonnet.scope = ScopeKind::Model;
        claude_sonnet.scope_label = Some("Sonnet".to_string());
        let claude_raw = ProviderUsageState::successful(
            ProviderId::ClaudeCode,
            vec![claude_sonnet.clone(), claude_5h.clone()],
            false,
            None,
            Some(claude_5h.id.clone()),
            1_000_000,
            None,
            None,
        );
        let claude_info = collect_provider_scope_info(&claude_raw.windows);
        assert!(claude_info.has_base_windows);
        assert_eq!(claude_info.available_scopes, vec!["Sonnet".to_string()]);

        let claude_filtered = filter_provider_state(&claude_raw, &["Sonnet".to_string()]);
        assert_eq!(claude_filtered.windows.len(), 1);
        assert_eq!(claude_filtered.windows[0].id, claude_5h.id);

        let codex_base = regular_window(
            ProviderId::Codex,
            "codex:primary",
            Some(300),
            80.0,
            Some(2_000_000),
        );
        let mut codex_spark = regular_window(
            ProviderId::Codex,
            "spark:primary",
            Some(300),
            0.0,
            Some(2_000_000),
        );
        codex_spark.scope_label = Some("Spark".to_string());
        let codex_reserve = reserve_window("gpt-reserve:primary", 50.0);
        let codex_raw = ProviderUsageState::successful(
            ProviderId::Codex,
            vec![
                codex_spark.clone(),
                codex_base.clone(),
                codex_reserve.clone(),
            ],
            true,
            None,
            Some(codex_spark.id.clone()),
            1_000_000,
            None,
            None,
        );
        let codex_info = collect_provider_scope_info(&codex_raw.windows);
        assert!(codex_info.has_base_windows);
        // Reserve ("gpt-reserve") is not exposed as a hideable model scope.
        assert_eq!(codex_info.available_scopes, vec!["Spark".to_string()]);

        // Hiding Spark removes it, keeps Reserve even if "gpt-reserve" is passed,
        // and clears fallback_active because the remaining regular window still has capacity.
        let codex_filtered = filter_provider_state(
            &codex_raw,
            &["Spark".to_string(), "gpt-reserve".to_string()],
        );
        assert_eq!(codex_filtered.windows.len(), 2);
        assert!(codex_filtered
            .windows
            .iter()
            .any(|window| window.id == codex_base.id));
        assert!(codex_filtered
            .windows
            .iter()
            .any(|window| window.id == codex_reserve.id));
        assert!(!codex_filtered.fallback_active);
    }

    #[test]
    fn usage_issue_code_serializes_to_typescript_contract_names() {
        let cases = [
            (UsageIssueCode::CliNotFound, "cliNotFound"),
            (
                UsageIssueCode::CliExecutableNotFound,
                "cliExecutableNotFound",
            ),
            (
                UsageIssueCode::CliUnsupportedVersion,
                "cliUnsupportedVersion",
            ),
            (
                UsageIssueCode::CliAppServerUnsupported,
                "cliAppServerUnsupported",
            ),
            (UsageIssueCode::CliUsageUnsupported, "cliUsageUnsupported"),
            (UsageIssueCode::WaitingForSession, "waitingForSession"),
            (UsageIssueCode::OAuthConsentRequired, "oauthConsentRequired"),
            (UsageIssueCode::LoginRequired, "loginRequired"),
            (
                UsageIssueCode::ApiKeyAuthUnsupported,
                "apiKeyAuthUnsupported",
            ),
            (UsageIssueCode::AuthUnsupported, "authUnsupported"),
            (
                UsageIssueCode::TokenRefreshOnNextRun,
                "tokenRefreshOnNextRun",
            ),
            (UsageIssueCode::InsufficientScope, "insufficientScope"),
            (UsageIssueCode::RateLimited, "rateLimited"),
            (UsageIssueCode::ProcessExited, "processExited"),
            (UsageIssueCode::Timeout, "timeout"),
            (UsageIssueCode::ParseError, "parseError"),
            (UsageIssueCode::QueryFailed, "queryFailed"),
            (
                UsageIssueCode::RecommendedVersionWarning,
                "recommendedVersionWarning",
            ),
        ];
        for (code, expected) in cases {
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::json!(expected)
            );
            assert_eq!(
                serde_json::from_value::<UsageIssueCode>(serde_json::json!(expected)).unwrap(),
                code
            );
        }
    }
}
