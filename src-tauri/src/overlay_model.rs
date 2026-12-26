//! Platform-independent display model for QuotaPacer's overlay (Small, Middle, Large)
//! and Large lane popover (LaneDrawer).
//!
//! Mirrors the TypeScript display logic in `src/usage.ts`, `src/pace.ts`, `src/paceStats.ts`,
//! `src/dateFormatting.ts`, `src/Overlay.tsx`, `src/PaceGauge.tsx`, and `src/LaneDrawer.tsx`.
//! Every string, tone, gauge geometry value, and drawer block is verified character-for-character
//! against TypeScript via the shared fixture contract test.

#![allow(dead_code)]

use crate::pace::{
    plan_points, ForecastBasis, ForecastConfidence, PacePlanBreakdownKind, PacePlanBreakdownView,
    PaceStatus, PaceViewState, PaceWindowView, PLAN_GRACE_PERCENT_POINTS,
};
use crate::settings::{effective_display_providers, Language};
use crate::usage::{
    compare_windows, ConnectionState, ExtraUsageStatus, Freshness, LargeLayoutRow, LargeRowKind,
    ProviderId, ProviderUsageState, ScopeKind, UsageIssueCode, UsageViewState, UsageWindow,
    UsageWindowRole,
};
use chrono::{DateTime, Datelike, FixedOffset, Local, Timelike, Weekday};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LANE_DRAWER_HEIGHT_SHORT: f64 = 174.0;
pub const LANE_DRAWER_HEIGHT_SHORT_RISK: f64 = 226.0;
pub const LANE_DRAWER_HEIGHT_LONG: f64 = 270.0;
pub const LANE_DRAWER_HEIGHT_LONG_RISK: f64 = 322.0;

/// Wall-clock and timezone context used for all timestamp and stale-age formatting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockContext {
    pub now_ms: i64,
    /// Fixed UTC offset in seconds (`None` = query system local timezone dynamically).
    pub fixed_offset_secs: Option<i32>,
}

impl ClockContext {
    pub fn local_now() -> Self {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        Self {
            now_ms,
            fixed_offset_secs: None,
        }
    }

    pub fn fixed(now_ms: i64, offset_secs: i32) -> Self {
        Self {
            now_ms,
            fixed_offset_secs: Some(offset_secs),
        }
    }

    fn wall_parts(&self, unix_secs: i64) -> Option<WallDateTime> {
        let utc = DateTime::from_timestamp(unix_secs, 0)?;
        match self.fixed_offset_secs {
            Some(secs) => {
                let offset = FixedOffset::east_opt(secs)?;
                let dt = utc.with_timezone(&offset);
                Some(WallDateTime {
                    month: dt.month(),
                    day: dt.day(),
                    weekday: dt.weekday(),
                    hour: dt.hour(),
                    minute: dt.minute(),
                })
            }
            None => {
                let dt = utc.with_timezone(&Local);
                Some(WallDateTime {
                    month: dt.month(),
                    day: dt.day(),
                    weekday: dt.weekday(),
                    hour: dt.hour(),
                    minute: dt.minute(),
                })
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WallDateTime {
    month: u32,
    day: u32,
    weekday: Weekday,
    hour: u32,
    minute: u32,
}

#[inline]
fn text<'a>(language: Language, ko: &'a str, en: &'a str) -> &'a str {
    match language {
        Language::Ko => ko,
        Language::En => en,
    }
}

/// Matches JS `Math.round(x)` (halfway ties round toward +infinity).
#[inline]
pub fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

#[inline]
pub fn clamp_percent(value: f64) -> f64 {
    value.clamp(0.0, 100.0)
}

pub fn display_percent(value: Option<f64>) -> Option<i64> {
    let v = value.filter(|v| v.is_finite())?;
    Some(js_round(clamp_percent(v)))
}

pub fn percent_text(value: Option<f64>) -> String {
    if value.is_some_and(|v| v > 0.0 && v < 1.0) {
        return "<1%".to_string();
    }
    match display_percent(value) {
        Some(v) => format!("{v}%"),
        None => "—".to_string(),
    }
}

/* ------------------------------------------------------------------ */
/* Labels and string helpers                                           */
/* ------------------------------------------------------------------ */

pub fn short_group_label(label: &str) -> String {
    // Mirrors JS:
    // label.replace(/\s+models?$/i, "").replace(/\s+and\s+/i, " & ").trim()
    let without_models = strip_trailing_models(label);
    let replaced_and = replace_first_and(without_models);
    replaced_and.trim_matches(js_whitespace).to_string()
}

fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
            | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

fn strip_trailing_models(input: &str) -> &str {
    let lower = input.to_ascii_lowercase();
    for suffix in ["models", "model"] {
        if let Some(prefix) = lower.strip_suffix(suffix) {
            let original_prefix = &input[..prefix.len()];
            let trimmed = original_prefix.trim_end_matches(js_whitespace);
            if trimmed.len() < original_prefix.len() {
                return trimmed;
            }
        }
    }
    input
}

fn replace_first_and(input: &str) -> String {
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let n = chars.len();
    for i in 0..n {
        if !js_whitespace(chars[i].1) {
            continue;
        }
        let mut j = i;
        while j < n && js_whitespace(chars[j].1) {
            j += 1;
        }
        if j + 3 <= n
            && chars[j].1.eq_ignore_ascii_case(&'a')
            && chars[j + 1].1.eq_ignore_ascii_case(&'n')
            && chars[j + 2].1.eq_ignore_ascii_case(&'d')
        {
            let mut k = j + 3;
            let ws_start = k;
            while k < n && js_whitespace(chars[k].1) {
                k += 1;
            }
            if k > ws_start {
                let start_byte = chars[i].0;
                let end_byte = if k < n { chars[k].0 } else { input.len() };
                let mut out = String::with_capacity(input.len());
                out.push_str(&input[..start_byte]);
                out.push_str(" & ");
                out.push_str(&input[end_byte..]);
                return out;
            }
        }
    }
    input.to_string()
}

pub fn format_window_duration(minutes: Option<i64>, language: Language) -> String {
    let Some(minutes) = minutes else {
        return text(language, "사용량 한도", "Usage limit").to_string();
    };
    if minutes == 300 {
        return text(language, "5시간", "5 hours").to_string();
    }
    if minutes == 10_080 {
        return text(language, "주간", "Weekly").to_string();
    }
    if minutes < 60 {
        return match language {
            Language::Ko => format!("{minutes}분"),
            Language::En => format!("{minutes} min"),
        };
    }
    if minutes % 1_440 == 0 {
        let days = minutes / 1_440;
        return match language {
            Language::Ko => format!("{days}일"),
            Language::En => format!("{days} days"),
        };
    }
    if minutes % 60 == 0 {
        let hours = minutes / 60;
        return match language {
            Language::Ko => format!("{hours}시간"),
            Language::En => format!("{hours} hours"),
        };
    }
    match language {
        Language::Ko => format!("{minutes}분"),
        Language::En => format!("{minutes} min"),
    }
}

pub fn is_luna_reserve(window: &UsageWindow) -> bool {
    window.role == UsageWindowRole::FallbackReserve
}

pub fn is_short_window(window: &UsageWindow) -> bool {
    window
        .window_duration_mins
        .is_some_and(|m| m > 0 && m < 24 * 60)
}

pub fn is_weekly_window(window: &UsageWindow) -> bool {
    window.window_duration_mins == Some(10_080)
}

pub fn is_untouched_window(window: &UsageWindow) -> bool {
    window.resets_at.is_none() && window.remaining_percent.unwrap_or(0.0) >= 100.0
}

pub fn lane_window_label(window: &UsageWindow, language: Language) -> String {
    if is_luna_reserve(window) {
        return "Luna Reserve".to_string();
    }
    let duration = format_window_duration(window.window_duration_mins, language);
    if matches!(window.scope, ScopeKind::ModelGroup | ScopeKind::Model) {
        if let Some(label) = window.scope_label.as_deref().filter(|s| !s.is_empty()) {
            return format!("{} · {duration}", short_group_label(label));
        }
    }
    duration
}

pub fn format_window_label(window: &UsageWindow, language: Language) -> String {
    let duration = format_window_duration(window.window_duration_mins, language);
    if is_luna_reserve(window) {
        return format!("Luna Reserve · {duration}");
    }
    if matches!(window.scope, ScopeKind::ModelGroup | ScopeKind::Model) {
        if let Some(label) = window.scope_label.as_deref().filter(|s| !s.is_empty()) {
            return format!("{label} · {duration}");
        }
    }
    if let Some(label) = window.scope_label.as_deref().filter(|s| !s.is_empty()) {
        format!("{duration} · {label}")
    } else {
        duration
    }
}

pub fn period_tag(minutes: Option<i64>) -> String {
    let Some(minutes) = minutes.filter(|&m| m > 0) else {
        return "—".to_string();
    };
    if minutes % 1_440 == 0 {
        format!("{}d", minutes / 1_440)
    } else if minutes % 60 == 0 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

pub fn extra_usage_badge_label(
    status: Option<ExtraUsageStatus>,
    language: Language,
) -> Option<&'static str> {
    match status? {
        ExtraUsageStatus::Active => Some(text(language, "추가 사용량 활성", "Extra usage active")),
        ExtraUsageStatus::LimitReached => Some(text(
            language,
            "추가 사용량 한도 도달",
            "Extra usage limit reached",
        )),
        ExtraUsageStatus::SpendManaged => {
            Some(text(language, "지출 한도 계정", "Spend-managed account"))
        }
    }
}

pub fn extra_usage_short_label(status: ExtraUsageStatus, language: Language) -> &'static str {
    match status {
        ExtraUsageStatus::Active => text(language, "추가 사용량", "Extra usage"),
        ExtraUsageStatus::LimitReached => text(language, "추가 한도", "Extra limit"),
        ExtraUsageStatus::SpendManaged => text(language, "지출 한도", "Spend limit"),
    }
}

pub fn extra_usage_cost_notice(language: Language) -> &'static str {
    text(
        language,
        "추가 사용 시 과금 가능",
        "Extra usage may cost more",
    )
}

pub fn spend_managed_detail(language: Language) -> &'static str {
    text(
        language,
        "지출 한도로 관리되는 계정 · 상세는 Claude 설정에서 확인",
        "Account managed by spend limits · Check Claude settings for details",
    )
}

pub fn session_reported_label(language: Language) -> &'static str {
    text(language, "세션 보고값", "Session reported")
}

pub fn consent_outside_session_hint(language: Language) -> &'static str {
    text(
        language,
        "동의하면 세션 밖에서도 갱신",
        "Consent to refresh outside sessions",
    )
}

pub fn can_recover_cli(connection: ConnectionState) -> bool {
    matches!(
        connection,
        ConnectionState::CliMissing | ConnectionState::CliUnsupported
    )
}

pub fn stale_reason_label(
    issue_code: Option<UsageIssueCode>,
    language: Language,
) -> Option<&'static str> {
    match issue_code? {
        UsageIssueCode::TokenRefreshOnNextRun => Some(text(
            language,
            "다음 Claude 실행 때 갱신",
            "Refreshes on next Claude run",
        )),
        UsageIssueCode::InsufficientScope => {
            Some(text(language, "권한(scope) 부족", "Missing usage scope"))
        }
        UsageIssueCode::RateLimited => Some(text(language, "요청 한도 대기 중", "Rate limited")),
        _ => None,
    }
}

pub fn stale_age_label(
    last_successful_at: Option<i64>,
    now_ms: i64,
    language: Language,
) -> Option<String> {
    let ts = last_successful_at?;
    let diff_ms = now_ms - ts.saturating_mul(1_000);
    let minutes = (diff_ms.div_euclid(60_000)).max(0);
    Some(match language {
        Language::Ko => format!("{minutes}분 전"),
        Language::En => format!("{minutes} min ago"),
    })
}

pub fn stale_label(last_successful_at: Option<i64>, now_ms: i64, language: Language) -> String {
    match stale_age_label(last_successful_at, now_ms, language) {
        Some(age) => match language {
            Language::Ko => format!("업데이트 지연 · {age}"),
            Language::En => format!("Update delayed · {age}"),
        },
        None => text(language, "업데이트 지연", "Update delayed").to_string(),
    }
}

pub fn localized_connection_title(
    provider: ProviderId,
    connection: ConnectionState,
    language: Language,
) -> String {
    let name = provider.display_name();
    match connection {
        ConnectionState::ConsentRequired => {
            text(language, "조회 방식 선택", "Choose access").into()
        }
        ConnectionState::Starting => text(language, "사용량 확인 중", "Checking usage").into(),
        ConnectionState::NoLimits => text(language, "사용량 한도 없음", "No usage limits").into(),
        ConnectionState::CliMissing => match language {
            Language::Ko => format!("{name} CLI가 필요합니다"),
            Language::En => format!("{name} CLI required"),
        },
        ConnectionState::CliUnsupported => match language {
            Language::Ko => format!("{name} CLI를 업데이트해 주세요"),
            Language::En => format!("Update {name} CLI"),
        },
        ConnectionState::LoginRequired => match language {
            Language::Ko => format!("{name} 로그인이 필요합니다"),
            Language::En => format!("{name} login required"),
        },
        ConnectionState::UnsupportedAuth => {
            if provider == ProviderId::Codex {
                text(
                    language,
                    "ChatGPT 로그인이 필요합니다",
                    "ChatGPT login required",
                )
                .into()
            } else {
                text(
                    language,
                    "지원하지 않는 인증 방식입니다",
                    "Unsupported authentication",
                )
                .into()
            }
        }
        ConnectionState::Error => text(
            language,
            "사용량을 불러오지 못했습니다",
            "Couldn't load usage",
        )
        .into(),
        ConnectionState::Disabled => text(language, "꺼짐", "Off").into(),
        ConnectionState::Ready | ConnectionState::Stale => match language {
            Language::Ko => format!("{name} 사용량"),
            Language::En => format!("{name} usage"),
        },
    }
}

pub fn localized_issue_detail(
    provider: ProviderId,
    connection: ConnectionState,
    issue_code: Option<UsageIssueCode>,
    error_message: Option<&str>,
    language: Language,
) -> String {
    let name = provider.display_name();
    match issue_code {
        Some(UsageIssueCode::WaitingForSession) => text(
            language,
            "statusLine 연결됨 · Claude Code 세션에서 사용량을 기다립니다.",
            "statusLine linked. Waiting for usage from Claude Code.",
        )
        .into(),
        Some(UsageIssueCode::OAuthConsentRequired) => text(
            language,
            "로컬 Claude 로그인 토큰을 Anthropic 사용량 API에만 보냅니다.",
            "Sends your local Claude login token only to the Anthropic usage API.",
        )
        .into(),
        Some(UsageIssueCode::CliNotFound) => match language {
            Language::Ko => {
                format!("{name} CLI를 찾을 수 없습니다. 설치하거나 실행 파일을 선택해 주세요.")
            }
            Language::En => {
                format!("{name} CLI was not found. Install it or choose the executable.")
            }
        },
        Some(UsageIssueCode::CliExecutableNotFound) => match language {
            Language::Ko => format!("선택한 {name} CLI 실행 파일이 존재하지 않습니다."),
            Language::En => format!("The selected {name} CLI executable does not exist."),
        },
        Some(UsageIssueCode::CliUnsupportedVersion) => {
            if provider == ProviderId::Antigravity {
                text(
                    language,
                    "Antigravity CLI 1.1.11 이상이 필요합니다.",
                    "Antigravity CLI 1.1.11 or newer is required.",
                )
                .into()
            } else {
                match language {
                    Language::Ko => format!("{name} CLI 버전이 지원되지 않습니다."),
                    Language::En => format!("This {name} CLI version is not supported."),
                }
            }
        }
        Some(UsageIssueCode::CliAppServerUnsupported) => text(
            language,
            "설치된 Codex CLI가 app-server를 지원하지 않습니다.",
            "The installed Codex CLI does not support app-server.",
        )
        .into(),
        Some(UsageIssueCode::CliUsageUnsupported) => text(
            language,
            "설치된 Antigravity CLI가 구조화된 /usage 조회를 지원하지 않습니다.",
            "The installed Antigravity CLI does not support structured /usage queries.",
        )
        .into(),
        Some(UsageIssueCode::LoginRequired) => match provider {
            ProviderId::Codex => text(
                language,
                "터미널에서 `codex login` 후 오버레이 메뉴에서 새로고침하세요.",
                "Run `codex login`, then refresh from the overlay menu.",
            )
            .into(),
            ProviderId::ClaudeCode => text(
                language,
                "터미널에서 `claude`로 로그인 후 오버레이 메뉴에서 새로고침하세요.",
                "Sign in with `claude`, then refresh from the overlay menu.",
            )
            .into(),
            ProviderId::Antigravity => match language {
                Language::Ko => {
                    format!("{name} 계정에 로그인 후 오버레이 메뉴에서 새로고침하세요.")
                }
                Language::En => format!("Sign in to {name}, then refresh from the overlay menu."),
            },
        },
        Some(UsageIssueCode::ApiKeyAuthUnsupported) => {
            if provider == ProviderId::Codex {
                text(
                    language,
                    "ChatGPT 계정으로 로그인한 Codex CLI가 필요합니다.",
                    "Codex CLI signed in with a ChatGPT account is required.",
                )
                .into()
            } else {
                text(
                    language,
                    "API 키 인증에서는 사용량을 조회할 수 없습니다. 계정 로그인 상태가 필요합니다.",
                    "Usage isn't available with API key auth. Sign in with an account.",
                )
                .into()
            }
        }
        Some(UsageIssueCode::AuthUnsupported) => match language {
            Language::Ko => {
                format!("현재 {name} 인증 방식에서는 계정 사용량을 조회할 수 없습니다.")
            }
            Language::En => {
                format!("Usage cannot be read with the current {name} authentication method.")
            }
        },
        Some(UsageIssueCode::TokenRefreshOnNextRun) => text(
            language,
            "토큰이 만료되었습니다. 다음 Claude 실행 때 갱신됩니다.",
            "Token expired. Refreshes on your next Claude run.",
        )
        .into(),
        Some(UsageIssueCode::InsufficientScope) => text(
            language,
            "토큰에 사용량 조회 권한이 없습니다. Claude에 다시 로그인해 주세요.",
            "Token lacks usage permission. Sign in to Claude again.",
        )
        .into(),
        Some(UsageIssueCode::RateLimited) => text(
            language,
            "요청 한도에 도달했습니다. 잠시 후 다시 조회합니다.",
            "Rate limit reached. Waiting before the next check.",
        )
        .into(),
        Some(UsageIssueCode::ProcessExited) => match language {
            Language::Ko => format!("{name} 연결이 종료되어 다시 연결하고 있습니다."),
            Language::En => format!("{name} connection exited. Reconnecting."),
        },
        Some(UsageIssueCode::Timeout) => match language {
            Language::Ko => format!("{name} 사용량 조회 시간이 초과되었습니다."),
            Language::En => format!("{name} usage request timed out."),
        },
        Some(UsageIssueCode::ParseError) => match language {
            Language::Ko => format!("{name} 사용량 응답을 해석할 수 없습니다."),
            Language::En => format!("Couldn't parse the {name} usage response."),
        },
        Some(UsageIssueCode::QueryFailed) => match language {
            Language::Ko => format!("{name} 사용량을 조회하지 못했습니다."),
            Language::En => format!("Couldn't fetch {name} usage."),
        },
        Some(UsageIssueCode::RecommendedVersionWarning) => text(
            language,
            "Codex CLI 0.144.6 이상을 권장합니다.",
            "Codex CLI 0.144.6 or newer is recommended.",
        )
        .into(),
        None => {
            if let Some(msg) = error_message.filter(|s| !s.is_empty()) {
                return msg.to_string();
            }
            match connection {
                ConnectionState::ConsentRequired => text(
                    language,
                    "로컬 Claude 로그인 토큰을 Anthropic 사용량 API에만 보냅니다.",
                    "Sends your local Claude login token only to the Anthropic usage API.",
                )
                .into(),
                ConnectionState::Starting => match language {
                    Language::Ko => format!("{name} 계정 상태를 확인합니다."),
                    Language::En => format!("Checking your {name} account status."),
                },
                ConnectionState::NoLimits => text(
                    language,
                    "현재 표시할 사용량 한도가 없습니다.",
                    "There are no usage limits to show right now.",
                )
                .into(),
                _ => match language {
                    Language::Ko => format!("{name} 상태를 확인해 주세요."),
                    Language::En => format!("Check your {name} status."),
                },
            }
        }
    }
}

/* ------------------------------------------------------------------ */
/* Date & Duration Formatting (matches Intl.DateTimeFormat ko/en)      */
/* ------------------------------------------------------------------ */

fn weekday_short(weekday: Weekday, language: Language) -> &'static str {
    match language {
        Language::Ko => match weekday {
            Weekday::Sun => "일",
            Weekday::Mon => "월",
            Weekday::Tue => "화",
            Weekday::Wed => "수",
            Weekday::Thu => "목",
            Weekday::Fri => "금",
            Weekday::Sat => "토",
        },
        Language::En => match weekday {
            Weekday::Sun => "Sun",
            Weekday::Mon => "Mon",
            Weekday::Tue => "Tue",
            Weekday::Wed => "Wed",
            Weekday::Thu => "Thu",
            Weekday::Fri => "Fri",
            Weekday::Sat => "Sat",
        },
    }
}

fn month_short_en(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

fn hour12_parts(hour24: u32) -> (u32, bool) {
    let is_pm = hour24 >= 12;
    let h12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    (h12, is_pm)
}

pub fn format_observed_duration(seconds: Option<i64>, language: Language) -> String {
    let secs = seconds.unwrap_or(0) as f64;
    let total_minutes = js_round(secs / 60.0).max(0);
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 0 && minutes > 0 {
        match language {
            Language::Ko => format!("{hours}시간 {minutes}분"),
            Language::En => format!("{hours}h {minutes}m"),
        }
    } else if hours > 0 {
        match language {
            Language::Ko => format!("{hours}시간"),
            Language::En => format!("{hours}h"),
        }
    } else {
        match language {
            Language::Ko => format!("{minutes}분"),
            Language::En => format!("{minutes}m"),
        }
    }
}

pub fn format_relative_duration(seconds: i64, language: Language) -> String {
    let total_minutes = if seconds <= 0 { 0 } else { (seconds + 59) / 60 };
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 0 && minutes > 0 {
        match language {
            Language::Ko => format!("{hours}시간 {minutes}분"),
            Language::En => format!("{hours}h {minutes}m"),
        }
    } else if hours > 0 {
        match language {
            Language::Ko => format!("{hours}시간"),
            Language::En => format!("{hours}h"),
        }
    } else {
        match language {
            Language::Ko => format!("{minutes}분"),
            Language::En => format!("{minutes}m"),
        }
    }
}

pub fn format_lead_duration(seconds: i64, language: Language) -> String {
    let total_minutes = if seconds <= 0 { 0 } else { (seconds + 59) / 60 };
    let days = total_minutes / (24 * 60);
    let hours = (total_minutes % (24 * 60)) / 60;
    let minutes = total_minutes % 60;
    if days > 0 {
        if hours > 0 {
            return match language {
                Language::Ko => format!("{days}일 {hours}시간"),
                Language::En => format!("{days}d {hours}h"),
            };
        }
        if minutes > 0 {
            return match language {
                Language::Ko => format!("{days}일 {minutes}분"),
                Language::En => format!("{days}d {minutes}m"),
            };
        }
        return match language {
            Language::Ko => format!("{days}일"),
            Language::En => format!("{days}d"),
        };
    }
    format_relative_duration(total_minutes * 60, language)
}

pub fn format_approximate_duration(seconds: i64, language: Language) -> String {
    let rounded_minutes = (js_round(seconds as f64 / 300.0) * 5).max(0);
    let duration = format_relative_duration(rounded_minutes * 60, language);
    match language {
        Language::Ko => format!("약 {duration}"),
        Language::En => format!("about {duration}"),
    }
}

pub fn reset_countdown(
    resets_at: Option<i64>,
    updated_at: Option<i64>,
    language: Language,
) -> String {
    let (Some(resets_at), Some(updated_at)) = (resets_at, updated_at) else {
        return text(language, "초기화 시각 미정", "Reset time unknown").to_string();
    };
    let duration = format_relative_duration(resets_at - updated_at, language);
    match language {
        Language::Ko => format!("{duration} 후 초기화"),
        Language::En => format!("Resets in {duration}"),
    }
}

pub fn compact_countdown(
    resets_at: Option<i64>,
    updated_at: Option<i64>,
    language: Language,
) -> String {
    let (Some(resets_at), Some(updated_at)) = (resets_at, updated_at) else {
        return "—".to_string();
    };
    format_lead_duration((resets_at - updated_at).max(0), language)
}

/// "21시" / "21시 30분" in Korean, "9 PM" / "9:30 PM" in English.
pub fn format_clock_hour(timestamp: i64, clock: ClockContext, language: Language) -> String {
    let Some(dt) = clock.wall_parts(timestamp) else {
        return "—".to_string();
    };
    match language {
        Language::Ko => {
            if dt.minute == 0 {
                format!("{}시", dt.hour)
            } else {
                format!("{}시 {}분", dt.hour, dt.minute)
            }
        }
        Language::En => {
            let (h12, is_pm) = hour12_parts(dt.hour);
            let meridiem = if is_pm { "PM" } else { "AM" };
            if dt.minute == 0 {
                format!("{h12} {meridiem}")
            } else {
                format!("{h12}:{:02} {meridiem}", dt.minute)
            }
        }
    }
}

/// "토 21:00" / "Sat 9:00 PM".
pub fn format_weekday_time(timestamp: i64, clock: ClockContext, language: Language) -> String {
    let Some(dt) = clock.wall_parts(timestamp) else {
        return "—".to_string();
    };
    let wd = weekday_short(dt.weekday, language);
    match language {
        Language::Ko => format!("{wd} {:02}:{:02}", dt.hour, dt.minute),
        Language::En => {
            let (h12, is_pm) = hour12_parts(dt.hour);
            let meridiem = if is_pm { "PM" } else { "AM" };
            format!("{wd} {h12}:{:02} {meridiem}", dt.minute)
        }
    }
}

/// Clock portion of `format_weekday_time` (matches `formatWeekdayTime(...).split(" ").slice(1).join(" ")`).
pub fn format_risk_short_clock(timestamp: i64, clock: ClockContext, language: Language) -> String {
    let Some(dt) = clock.wall_parts(timestamp) else {
        return "—".to_string();
    };
    match language {
        Language::Ko => format!("{:02}:{:02}", dt.hour, dt.minute),
        Language::En => {
            let (h12, is_pm) = hour12_parts(dt.hour);
            let meridiem = if is_pm { "PM" } else { "AM" };
            format!("{h12}:{:02} {meridiem}", dt.minute)
        }
    }
}

pub fn format_segment_range(
    starts_at: i64,
    ends_at: i64,
    clock: ClockContext,
    language: Language,
) -> String {
    format!(
        "{} – {}",
        format_weekday_time(starts_at, clock, language),
        format_weekday_time(ends_at, clock, language)
    )
}

pub fn weekday_label(timestamp: i64, clock: ClockContext, language: Language) -> String {
    clock
        .wall_parts(timestamp)
        .map(|dt| weekday_short(dt.weekday, language).to_string())
        .unwrap_or_default()
}

pub fn format_reset_time(
    timestamp: Option<i64>,
    clock: ClockContext,
    language: Language,
) -> String {
    let Some(ts) = timestamp else {
        return text(language, "리셋 시각 미정", "Reset time unknown").to_string();
    };
    let Some(dt) = clock.wall_parts(ts) else {
        return "—".to_string();
    };
    let (h12, is_pm) = hour12_parts(dt.hour);
    match language {
        Language::Ko => {
            let meridiem = if is_pm { "오후" } else { "오전" };
            format!(
                "{}월 {}일 {meridiem} {h12}:{:02}",
                dt.month, dt.day, dt.minute
            )
        }
        Language::En => {
            let meridiem = if is_pm { "PM" } else { "AM" };
            format!(
                "{} {}, {h12}:{:02} {meridiem}",
                month_short_en(dt.month),
                dt.day,
                dt.minute
            )
        }
    }
}

/* ------------------------------------------------------------------ */
/* Tone, Pace, Gauge, Verdict                                          */
/* ------------------------------------------------------------------ */

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageTone {
    Muted,
    Normal,
    Warning,
    Danger,
}

fn pace_tone(window: &UsageWindow, pace: Option<&PaceWindowView>) -> UsageTone {
    if window.freshness == Freshness::Stale {
        return UsageTone::Muted;
    }
    if is_exhausted(window) {
        return UsageTone::Danger;
    }
    if is_luna_reserve(window) {
        return UsageTone::Normal;
    }
    if window.freshness == Freshness::SessionReported {
        return UsageTone::Muted;
    }
    if has_confirmed_early_exhaustion(pace, window.resets_at) {
        return UsageTone::Danger;
    }
    if !is_short_window(window)
        && (pace_display_status(pace, window.resets_at) == PaceDisplayStatus::EarlyRisk
            || over_plan(pace).is_some())
    {
        return UsageTone::Warning;
    }
    if pace.is_some_and(|p| {
        p.forecast_confidence == ForecastConfidence::Confirmed && p.projected_end_percent.is_some()
    }) {
        UsageTone::Normal
    } else {
        UsageTone::Muted
    }
}

fn over_plan(pace: Option<&PaceWindowView>) -> Option<f64> {
    pace.and_then(|p| p.plan_delta_percent_points)
        .filter(|d| *d > PLAN_GRACE_PERCENT_POINTS)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortPaceStatus {
    Collecting,
    Provisional,
    Safe,
    Risk,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PaceDisplayStatus {
    Safe,
    PlanExceeded,
    Collecting,
    EarlyRisk,
    ExhaustionRisk,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanColorStage {
    Reserve,
    Near,
    Borrow1,
    Borrow2,
    Borrow3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HatchTone {
    Provisional,
    Confirmed,
    Risk,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GaugeHatch {
    pub from: f64,
    pub to: f64,
    pub tone: HatchTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GaugeBorrow {
    pub from: f64,
    pub to: f64,
    pub stage: PlanColorStage,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceGaugeModel {
    pub remaining: Option<f64>,
    pub safe: f64,
    pub hatch: Option<GaugeHatch>,
    pub risk: bool,
    pub planned_remaining: Option<f64>,
    pub borrow: Option<GaugeBorrow>,
    pub hollow: bool,
    pub tone: UsageTone,
}

pub fn planned_remaining_percent(pace: Option<&PaceWindowView>) -> Option<f64> {
    let planned_used = pace?.planned_used_percent.filter(|v| v.is_finite())?;
    Some(clamp_percent(100.0 - planned_used))
}

pub fn has_confirmed_early_exhaustion(
    pace: Option<&PaceWindowView>,
    resets_at: Option<i64>,
) -> bool {
    let (Some(pace), Some(resets_at)) = (pace, resets_at) else {
        return false;
    };
    pace.status == PaceStatus::ExhaustionRisk
        && pace.forecast_confidence == ForecastConfidence::Confirmed
        && pace
            .projected_exhaustion_at
            .is_some_and(|at| at < resets_at)
}

pub fn has_early_exhaustion(pace: Option<&PaceWindowView>, resets_at: Option<i64>) -> bool {
    let (Some(pace), Some(resets_at)) = (pace, resets_at) else {
        return false;
    };
    pace.status == PaceStatus::ExhaustionRisk
        && pace
            .projected_exhaustion_at
            .is_some_and(|at| at < resets_at)
}

pub fn short_pace_status(pace: Option<&PaceWindowView>, resets_at: Option<i64>) -> ShortPaceStatus {
    let Some(pace) = pace else {
        return ShortPaceStatus::Collecting;
    };
    if pace.forecast_confidence == ForecastConfidence::Provisional {
        return ShortPaceStatus::Provisional;
    }
    if pace.forecast_confidence != ForecastConfidence::Confirmed {
        return ShortPaceStatus::Collecting;
    }
    if has_confirmed_early_exhaustion(Some(pace), resets_at) {
        ShortPaceStatus::Risk
    } else {
        ShortPaceStatus::Safe
    }
}

pub fn pace_display_status(
    pace: Option<&PaceWindowView>,
    resets_at: Option<i64>,
) -> PaceDisplayStatus {
    let Some(pace) = pace else {
        return PaceDisplayStatus::Unavailable;
    };
    if has_early_exhaustion(Some(pace), resets_at) {
        return if pace.forecast_confidence == ForecastConfidence::Provisional {
            PaceDisplayStatus::EarlyRisk
        } else {
            PaceDisplayStatus::ExhaustionRisk
        };
    }
    if pace.status == PaceStatus::PlanExceeded {
        return PaceDisplayStatus::PlanExceeded;
    }
    if pace.forecast_confidence == ForecastConfidence::Collecting {
        return PaceDisplayStatus::Collecting;
    }
    if pace.forecast_basis != ForecastBasis::Unavailable
        && (pace.projected_end_percent.is_some() || pace.projected_exhaustion_at.is_some())
    {
        return PaceDisplayStatus::Safe;
    }
    PaceDisplayStatus::Unavailable
}

pub fn future_plan_allocations(
    planned_percent: f64,
    breakdown: &PacePlanBreakdownView,
) -> Vec<f64> {
    let Some(current) = breakdown.segments.get(breakdown.current_segment_index) else {
        return Vec::new();
    };
    let current_remaining = (current.cumulative_percent - planned_percent).max(0.0);
    let mut out = Vec::with_capacity(breakdown.segments.len());
    out.push(current_remaining);
    for seg in breakdown
        .segments
        .iter()
        .skip(breakdown.current_segment_index + 1)
    {
        out.push(seg.allocation_percent);
    }
    out
}

pub fn plan_color_stage(
    delta: f64,
    planned_percent: f64,
    breakdown: Option<&PacePlanBreakdownView>,
) -> PlanColorStage {
    if delta < -PLAN_GRACE_PERCENT_POINTS {
        return PlanColorStage::Reserve;
    }
    if delta <= PLAN_GRACE_PERCENT_POINTS {
        return PlanColorStage::Near;
    }
    let Some(breakdown) = breakdown else {
        return PlanColorStage::Borrow1;
    };
    let mut remaining = delta;
    let mut borrowed_segments = 0usize;
    for allocation in future_plan_allocations(planned_percent, breakdown) {
        if allocation <= 0.0 {
            continue;
        }
        borrowed_segments += 1;
        if remaining <= allocation {
            break;
        }
        remaining -= allocation;
    }
    if borrowed_segments <= 1 {
        PlanColorStage::Borrow1
    } else if borrowed_segments == 2 {
        PlanColorStage::Borrow2
    } else {
        PlanColorStage::Borrow3
    }
}

pub fn plan_color_stage_label(stage: PlanColorStage, language: Language) -> &'static str {
    match stage {
        PlanColorStage::Reserve => text(language, "계획상 여유", "Under plan"),
        PlanColorStage::Near => text(language, "계획 범위", "On plan"),
        PlanColorStage::Borrow1 => text(language, "다음 구간 몫 사용", "Using the next segment"),
        PlanColorStage::Borrow2 => {
            text(language, "두 번째 구간 몫 사용", "Using the second segment")
        }
        PlanColorStage::Borrow3 => text(
            language,
            "세 번째 이후 구간 몫 사용",
            "Using the third or later segment",
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrunPiece {
    pub left: f64,
    pub width: f64,
    pub stage: PlanColorStage,
}

pub fn allocation_overrun_pieces(
    used_percent: f64,
    planned_used_percent: f64,
    breakdown: &PacePlanBreakdownView,
) -> Vec<OverrunPiece> {
    let mut pieces = Vec::new();
    let mut left = planned_used_percent;
    let mut remaining = (used_percent - planned_used_percent).max(0.0);
    let mut borrowed_segments = 0usize;
    for allocation in future_plan_allocations(planned_used_percent, breakdown) {
        if remaining <= 0.0 {
            break;
        }
        if allocation <= 0.0 {
            continue;
        }
        borrowed_segments += 1;
        let width = allocation.min(remaining);
        let stage = match borrowed_segments {
            1 => PlanColorStage::Borrow1,
            2 => PlanColorStage::Borrow2,
            _ => PlanColorStage::Borrow3,
        };
        pieces.push(OverrunPiece { left, width, stage });
        left += allocation;
        remaining -= width;
    }
    pieces
}

pub fn pace_gauge_model(
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    show_plan: bool,
) -> PaceGaugeModel {
    let remaining = window
        .remaining_percent
        .filter(|v| v.is_finite())
        .map(clamp_percent);
    let hollow = window.freshness == Freshness::SessionReported;
    let tone = pace_tone(window, pace);
    let planned = if show_plan && !is_short_window(window) && !is_luna_reserve(window) {
        planned_remaining_percent(pace)
    } else {
        None
    };

    let Some(remaining) = remaining else {
        return PaceGaugeModel {
            remaining: None,
            safe: 0.0,
            hatch: None,
            risk: false,
            planned_remaining: planned,
            borrow: None,
            hollow,
            tone,
        };
    };

    let confidence = pace
        .map(|p| p.forecast_confidence)
        .unwrap_or(ForecastConfidence::Unavailable);
    let forecasting = !hollow
        && matches!(
            confidence,
            ForecastConfidence::Provisional | ForecastConfidence::Confirmed
        );
    let risk = forecasting && has_confirmed_early_exhaustion(pace, window.resets_at);
    let early = forecasting
        && !is_short_window(window)
        && pace_display_status(pace, window.resets_at) == PaceDisplayStatus::EarlyRisk;
    let mut safe = remaining;
    let mut hatch = None;
    if risk || early {
        safe = 0.0;
        if remaining > 0.0 {
            hatch = Some(GaugeHatch {
                from: 0.0,
                to: remaining,
                tone: if early {
                    HatchTone::Provisional
                } else {
                    HatchTone::Risk
                },
            });
        }
    } else if forecasting {
        if let Some(proj) = pace
            .and_then(|p| p.projected_remaining_at_reset)
            .filter(|v| v.is_finite())
        {
            safe = remaining.min(clamp_percent(proj));
            if remaining - safe > 0.05 {
                hatch = Some(GaugeHatch {
                    from: safe,
                    to: remaining,
                    tone: if confidence == ForecastConfidence::Confirmed {
                        HatchTone::Confirmed
                    } else {
                        HatchTone::Provisional
                    },
                });
            }
        }
    }

    let borrow = planned.and_then(|planned| {
        if remaining < planned - 0.05 {
            let delta = pace
                .and_then(|p| p.plan_delta_percent_points)
                .unwrap_or(planned - remaining);
            let planned_used = pace
                .and_then(|p| p.planned_used_percent)
                .unwrap_or(100.0 - planned);
            Some(GaugeBorrow {
                from: remaining,
                to: planned,
                stage: plan_color_stage(
                    delta,
                    planned_used,
                    pace.and_then(|p| p.plan_breakdown.as_ref()),
                ),
            })
        } else {
            None
        }
    });

    PaceGaugeModel {
        remaining: Some(remaining),
        safe,
        hatch,
        risk,
        planned_remaining: planned,
        borrow,
        hollow,
        tone,
    }
}

pub fn gauge_description(model: &PaceGaugeModel, language: Language) -> String {
    let Some(remaining) = model.remaining else {
        return text(
            language,
            "남은 사용량 알 수 없음",
            "Remaining usage unknown",
        )
        .to_string();
    };
    let mut parts = vec![match language {
        Language::Ko => format!("{} 남음", percent_text(Some(remaining))),
        Language::En => format!("{} remaining", percent_text(Some(remaining))),
    }];
    if model.hollow {
        parts.push(text(language, "세션 보고값", "session reported").to_string());
    } else if model.risk {
        parts.push(
            text(
                language,
                "초기화 전 소진 예상",
                "expected to run out before reset",
            )
            .to_string(),
        );
    } else if model
        .hatch
        .is_some_and(|h| h.tone == HatchTone::Provisional)
    {
        parts.push(text(language, "초기 추정", "Early estimate").to_string());
    } else if model.hatch.is_some() {
        parts.push(match language {
            Language::Ko => format!("현재 속도면 초기화 때 {}% 남음", js_round(model.safe)),
            Language::En => format!("{}% left at reset at this pace", js_round(model.safe)),
        });
    }
    if let Some(planned) = model.planned_remaining {
        parts.push(match language {
            Language::Ko => format!("계획 기준 {}%", js_round(planned)),
            Language::En => format!("plan {}%", js_round(planned)),
        });
    }
    if let Some(borrow) = model.borrow {
        parts.push(plan_color_stage_label(borrow.stage, language).to_string());
    }
    parts.join(", ")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VerdictTone {
    Ok,
    Muted,
    Warn,
    Danger,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VerdictGlyph {
    Check,
    Observe,
    Borrow,
    Alert,
    None,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub text: String,
    pub tone: VerdictTone,
    pub alert: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub glyph: VerdictGlyph,
}

impl Verdict {
    fn resolved_glyph(
        tone: VerdictTone,
        alert: bool,
        explicit: Option<VerdictGlyph>,
    ) -> VerdictGlyph {
        if let Some(g) = explicit {
            return g;
        }
        if alert {
            return VerdictGlyph::Alert;
        }
        match tone {
            VerdictTone::Ok => VerdictGlyph::Check,
            VerdictTone::Muted => VerdictGlyph::Observe,
            VerdictTone::Warn | VerdictTone::Danger => VerdictGlyph::None,
        }
    }

    pub fn phrase(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{} · {detail}", self.text),
            None => self.text.clone(),
        }
    }
}

fn is_exhausted(window: &UsageWindow) -> bool {
    window.remaining_percent.is_some_and(|p| p <= 0.0)
}

fn can_show_forecast(window: &UsageWindow) -> bool {
    window.freshness != Freshness::Stale && !is_exhausted(window)
}

// Session-only details show the observation source, without a forecast.
fn can_show_details(window: &UsageWindow) -> bool {
    window.freshness == Freshness::SessionReported || can_show_forecast(window)
}

fn observed_verdict(window: &UsageWindow, language: Language) -> Option<Verdict> {
    let (label, tone, glyph) = if window.freshness == Freshness::Stale {
        (
            text(language, "새 값 대기", "Awaiting update"),
            VerdictTone::Muted,
            VerdictGlyph::None,
        )
    } else if is_exhausted(window) {
        (
            if window.freshness == Freshness::SessionReported {
                text(
                    language,
                    "소진 · 세션 보고값",
                    "Exhausted · Session reported",
                )
            } else {
                text(language, "소진", "Exhausted")
            },
            VerdictTone::Danger,
            VerdictGlyph::Alert,
        )
    } else {
        return None;
    };
    Some(Verdict {
        text: label.to_string(),
        tone,
        alert: glyph == VerdictGlyph::Alert,
        detail: None,
        glyph,
    })
}

fn stale_timing(
    window: &UsageWindow,
    updated_at: Option<i64>,
    reason: Option<&str>,
    clock: ClockContext,
    language: Language,
) -> String {
    if window.resets_at.is_some_and(|r| r <= clock.now_ms / 1000) {
        return text(language, "리셋 예정 시각 지남", "Reset time passed").to_string();
    }
    reason
        .map(str::to_string)
        .unwrap_or_else(|| stale_label(updated_at, clock.now_ms, language))
}

pub fn short_window_verdict(
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    updated_at: Option<i64>,
    language: Language,
) -> Verdict {
    if let Some(v) = observed_verdict(window, language) {
        return v;
    }
    if window.freshness == Freshness::SessionReported {
        return Verdict {
            text: session_reported_label(language).to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        };
    }
    let status = short_pace_status(pace, window.resets_at);
    if status == ShortPaceStatus::Safe
        && pace.is_some_and(|p| {
            p.projected_end_percent.is_none() && p.recent_used_percent_points.is_some()
        })
    {
        return Verdict {
            text: text(language, "최근 변화 작음", "Little recent change").to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        };
    }
    match status {
        ShortPaceStatus::Collecting => Verdict {
            text: text(language, "관측 중", "Observing").to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: Verdict::resolved_glyph(VerdictTone::Muted, false, None),
        },
        ShortPaceStatus::Provisional => Verdict {
            text: text(language, "추세 확인 중", "Checking trend").to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: Verdict::resolved_glyph(VerdictTone::Muted, false, None),
        },
        ShortPaceStatus::Risk => {
            if let (Some(exhaustion_at), Some(updated_at)) =
                (pace.and_then(|p| p.projected_exhaustion_at), updated_at)
            {
                let duration = format_approximate_duration(exhaustion_at - updated_at, language);
                return Verdict {
                    text: match language {
                        Language::Ko => format!("{duration} 후 소진"),
                        Language::En => format!("Runs out in {duration}"),
                    },
                    tone: VerdictTone::Danger,
                    alert: true,
                    detail: None,
                    glyph: VerdictGlyph::Alert,
                };
            }
            Verdict {
                text: text(language, "충분", "Enough").to_string(),
                tone: VerdictTone::Ok,
                alert: false,
                detail: None,
                glyph: VerdictGlyph::Check,
            }
        }
        ShortPaceStatus::Safe => Verdict {
            text: text(language, "충분", "Enough").to_string(),
            tone: VerdictTone::Ok,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::Check,
        },
    }
}

pub fn long_window_action(
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    clock: ClockContext,
    language: Language,
) -> Verdict {
    if let Some(v) = observed_verdict(window, language) {
        return v;
    }
    if window.freshness == Freshness::SessionReported {
        return Verdict {
            text: session_reported_label(language).to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        };
    }
    if has_confirmed_early_exhaustion(pace, window.resets_at) {
        if let (Some(exhaustion_at), Some(resets_at)) = (
            pace.and_then(|p| p.projected_exhaustion_at),
            window.resets_at,
        ) {
            let at = format_weekday_time(exhaustion_at, clock, language);
            let lead = format_lead_duration(resets_at - exhaustion_at, language);
            return Verdict {
                text: match language {
                    Language::Ko => format!("{at} 소진"),
                    Language::En => format!("Out {at}"),
                },
                detail: Some(match language {
                    Language::Ko => format!("{lead} 일찍"),
                    Language::En => format!("{lead} early"),
                }),
                tone: VerdictTone::Danger,
                alert: true,
                glyph: VerdictGlyph::Alert,
            };
        }
    }
    let status = pace_display_status(pace, window.resets_at);
    let detail = over_plan(pace).map(|delta| {
        let amount = plan_points(delta, language);
        match language {
            Language::Ko => format!("현재 계획 +{amount}"),
            Language::En => format!("+{amount} vs plan now"),
        }
    });
    if status == PaceDisplayStatus::EarlyRisk {
        return Verdict {
            text: text(
                language,
                "초기 추정 · 조기 소진 가능",
                "May run out early (estimate)",
            )
            .into(),
            tone: VerdictTone::Warn,
            alert: false,
            detail,
            glyph: VerdictGlyph::None,
        };
    }
    if let (Some(left), Some(end)) = (
        pace.and_then(|p| p.current_segment_remaining_percent)
            .filter(|v| v.is_finite()),
        pace.and_then(|p| p.current_segment_ends_at),
    ) {
        let amount = plan_points(left.abs(), language);
        if left < 0.0 {
            return Verdict {
                text: match language {
                    Language::Ko => format!("{amount} 당겨씀"),
                    Language::En => format!("{amount} borrowed"),
                },
                tone: VerdictTone::Warn,
                alert: false,
                detail,
                glyph: VerdictGlyph::Borrow,
            };
        }
        let clk = format_clock_hour(end, clock, language);
        let tone = if detail.is_some() {
            VerdictTone::Warn
        } else if pace_tone(window, pace) == UsageTone::Normal && status == PaceDisplayStatus::Safe
        {
            VerdictTone::Ok
        } else {
            VerdictTone::Muted
        };
        return Verdict {
            text: match language {
                Language::Ko => format!("{clk}까지 {amount} 여유"),
                Language::En => format!("{amount} left till {clk}"),
            },
            tone,
            alert: false,
            detail,
            glyph: Verdict::resolved_glyph(tone, false, None),
        };
    }
    if let Some(label) = detail {
        return Verdict {
            text: label,
            tone: VerdictTone::Warn,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        };
    }
    match status {
        PaceDisplayStatus::Collecting => Verdict {
            text: text(language, "관측 중", "Observing").to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::Observe,
        },
        PaceDisplayStatus::EarlyRisk => unreachable!("early risk handled before segment advice"),
        PaceDisplayStatus::PlanExceeded => Verdict {
            text: text(language, "계획 초과", "Over plan").into(),
            tone: VerdictTone::Warn,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        },
        PaceDisplayStatus::Safe if pace_tone(window, pace) != UsageTone::Normal => Verdict {
            text: text(language, "초기 추정", "Early estimate").into(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        },
        PaceDisplayStatus::Safe => Verdict {
            text: text(language, "충분", "Enough").to_string(),
            tone: VerdictTone::Ok,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::Check,
        },
        PaceDisplayStatus::ExhaustionRisk | PaceDisplayStatus::Unavailable => Verdict {
            text: text(language, "예측 준비 중", "Preparing forecast").to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::Observe,
        },
    }
}

pub fn window_verdict(
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    updated_at: Option<i64>,
    clock: ClockContext,
    language: Language,
) -> Verdict {
    if is_short_window(window) {
        short_window_verdict(window, pace, updated_at, language)
    } else {
        long_window_action(window, pace, clock, language)
    }
}

pub fn representative_verdict(
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    updated_at: Option<i64>,
    clock: ClockContext,
    language: Language,
) -> Verdict {
    if let Some(v) = observed_verdict(window, language) {
        return v;
    }
    if is_luna_reserve(window) {
        return Verdict {
            text: text(language, "Reserve 사용 중", "Reserve in use").to_string(),
            tone: VerdictTone::Ok,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::Check,
        };
    }
    window_verdict(window, pace, updated_at, clock, language)
}

pub fn confidence_label(pace: Option<&PaceWindowView>, language: Language) -> &'static str {
    match pace.map(|p| p.forecast_confidence) {
        Some(ForecastConfidence::Confirmed) => text(language, "확정", "Confirmed"),
        Some(ForecastConfidence::Provisional) => text(language, "초기 추정", "Early estimate"),
        Some(ForecastConfidence::Collecting) => text(language, "관측 중", "Observing"),
        _ => text(language, "예측 불가", "Unavailable"),
    }
}

/* ------------------------------------------------------------------ */
/* Provider-level selectors                                            */
/* ------------------------------------------------------------------ */

pub fn displayed_providers(usage: &UsageViewState) -> Vec<&ProviderUsageState> {
    usage
        .layout
        .display_providers
        .iter()
        .filter_map(|id| usage.provider(*id))
        .filter(|p| p.enabled)
        .collect()
}

pub fn preferred_compact_window(provider: &ProviderUsageState) -> Option<&UsageWindow> {
    let mut candidates: Vec<&UsageWindow> = if provider.fallback_active {
        provider
            .windows
            .iter()
            .filter(|w| is_luna_reserve(w) && w.remaining_percent.unwrap_or(0.0) > 0.0)
            .collect()
    } else {
        provider
            .windows
            .iter()
            .filter(|w| !is_luna_reserve(w))
            .collect()
    };
    let mut short: Vec<&UsageWindow> = candidates
        .iter()
        .copied()
        .filter(|w| w.window_duration_mins == Some(300))
        .collect();
    short.sort_by(|a, b| compare_windows(a, b));
    if let Some(first) = short.first() {
        return Some(*first);
    }
    candidates.sort_by(|a, b| compare_windows(a, b));
    candidates.first().copied()
}

pub fn weekly_chip_window<'a>(
    provider: &'a ProviderUsageState,
    representative: Option<&UsageWindow>,
) -> Option<&'a UsageWindow> {
    let mut weekly: Vec<&UsageWindow> = provider
        .windows
        .iter()
        .filter(|w| {
            !is_luna_reserve(w)
                && is_weekly_window(w)
                && !is_untouched_window(w)
                && w.remaining_percent.is_some()
        })
        .collect();
    if weekly.is_empty() {
        return None;
    }
    if let Some(scope) = representative.and_then(|r| r.scope_label.as_deref()) {
        if let Some(same_group) = weekly
            .iter()
            .find(|w| w.scope_label.as_deref() == Some(scope))
        {
            return Some(*same_group);
        }
    }
    weekly.sort_by(|a, b| {
        a.remaining_percent
            .unwrap_or(100.0)
            .total_cmp(&b.remaining_percent.unwrap_or(100.0))
    });
    weekly.first().copied()
}

pub fn provider_updated_at(provider: &ProviderUsageState, pace: &PaceViewState) -> Option<i64> {
    pace.updated_at_by_provider
        .get(&provider.provider)
        .copied()
        .or(provider.last_successful_at)
}

pub fn providers_with_exhaustion_risk(
    usage: &UsageViewState,
    pace: &PaceViewState,
) -> Vec<ProviderId> {
    let pace_by_id: HashMap<&str, &PaceWindowView> = pace
        .windows
        .iter()
        .map(|w| (w.window_id.as_str(), w))
        .collect();
    let mut risky = Vec::new();
    for id in ProviderId::REGISTERED {
        let Some(provider) = usage.provider(id).filter(|p| p.enabled) else {
            continue;
        };
        let has_risk = provider.windows.iter().any(|w| {
            if is_luna_reserve(w) || w.freshness == Freshness::Stale {
                return false;
            }
            let Some(entry) = pace_by_id.get(w.id.as_str()) else {
                return false;
            };
            if entry.status != PaceStatus::ExhaustionRisk
                || entry.forecast_confidence != ForecastConfidence::Confirmed
            {
                return false;
            }
            if let (Some(ex), Some(reset)) = (entry.projected_exhaustion_at, w.resets_at) {
                if ex >= reset {
                    return false;
                }
            }
            true
        });
        if has_risk {
            risky.push(id);
        }
    }
    risky
}

pub fn hidden_providers_with_exhaustion_risk(
    usage: &UsageViewState,
    pace: &PaceViewState,
    visible: &[ProviderId],
) -> Vec<ProviderId> {
    providers_with_exhaustion_risk(usage, pace)
        .into_iter()
        .filter(|id| !visible.contains(id))
        .collect()
}

pub fn peekable_window_ids(usage: &UsageViewState) -> HashSet<String> {
    let mut ids = HashSet::new();
    for section in &usage.layout.large.sections {
        for row in &section.rows {
            if matches!(row.kind, LargeRowKind::Short | LargeRowKind::Detail) {
                if let Some(id) = &row.window_id {
                    if usage.provider(section.provider).is_some_and(|p| {
                        p.windows.iter().any(|w| &w.id == id && can_show_details(w))
                    }) {
                        ids.insert(id.clone());
                    }
                }
            }
        }
    }
    ids
}

fn pace_for<'a>(pace: &'a PaceViewState, window_id: &str) -> Option<&'a PaceWindowView> {
    pace.windows.iter().find(|w| w.window_id == window_id)
}

fn is_spend_managed_only(provider: &ProviderUsageState) -> bool {
    provider.windows.is_empty() && provider.extra_usage == Some(ExtraUsageStatus::SpendManaged)
}

fn status_title(provider: &ProviderUsageState, language: Language) -> String {
    if provider.issue_code == Some(UsageIssueCode::WaitingForSession) {
        return text(language, "첫 세션 수신 대기", "Waiting for session").into();
    }
    if is_spend_managed_only(provider) {
        extra_usage_badge_label(Some(ExtraUsageStatus::SpendManaged), language)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                localized_connection_title(provider.provider, provider.connection, language)
            })
    } else {
        localized_connection_title(provider.provider, provider.connection, language)
    }
}

fn status_detail(
    provider: &ProviderUsageState,
    language: Language,
    override_msg: Option<&str>,
) -> String {
    if let Some(msg) = override_msg {
        return msg.to_string();
    }
    if is_spend_managed_only(provider) {
        spend_managed_detail(language).to_string()
    } else {
        localized_issue_detail(
            provider.provider,
            provider.connection,
            provider.issue_code,
            provider.error_message.as_deref(),
            language,
        )
    }
}

/* ------------------------------------------------------------------ */
/* Per-provider interactive override state (CLI recovery / consent)    */
/* ------------------------------------------------------------------ */

#[derive(Clone, Debug, Default)]
pub struct ProviderUiContext {
    pub configured_cli_path: Option<String>,
    pub cli_error: Option<String>,
    pub cli_pending: bool,
}

/* ------------------------------------------------------------------ */
/* Shared UI atoms                                                     */
/* ------------------------------------------------------------------ */

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtraUsageChipModel {
    pub status: ExtraUsageStatus,
    pub text: String,
    pub full_label: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshnessIndicatorModel {
    pub is_stale: bool,
    pub label: String,
    pub compact_text: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderMetaModel {
    pub extra_usage: Option<ExtraUsageChipModel>,
    pub session_consent_hint: Option<String>,
    pub session_consent_label: Option<String>,
    pub freshness: Option<FreshnessIndicatorModel>,
}

pub fn build_provider_meta(
    provider: &ProviderUsageState,
    compact: bool,
    clock: ClockContext,
    language: Language,
) -> ProviderMetaModel {
    let extra_usage = provider.extra_usage.and_then(|status| {
        let full_label = extra_usage_badge_label(Some(status), language)?.to_string();
        let display = if compact {
            extra_usage_short_label(status, language).to_string()
        } else {
            full_label.clone()
        };
        Some(ExtraUsageChipModel {
            status,
            text: display,
            full_label,
        })
    });

    let (session_consent_hint, session_consent_label) = if provider.connection
        == ConnectionState::Ready
        && !provider.windows.is_empty()
        && provider.issue_code == Some(UsageIssueCode::OAuthConsentRequired)
    {
        (
            Some(consent_outside_session_hint(language).to_string()),
            Some(text(language, "상시 갱신 동의", "Consent").to_string()),
        )
    } else {
        (None, None)
    };

    let freshness = match provider.connection {
        ConnectionState::Stale => {
            let reason = stale_reason_label(provider.issue_code, language);
            let compact_text = stale_age_label(provider.last_successful_at, clock.now_ms, language)
                .or_else(|| reason.map(ToString::to_string))
                .unwrap_or_else(|| text(language, "지연", "Delayed").to_string());
            let base = stale_label(provider.last_successful_at, clock.now_ms, language);
            let full = match reason {
                Some(r) => format!("{base} · {r}"),
                None => base,
            };
            Some(FreshnessIndicatorModel {
                is_stale: true,
                label: full,
                compact_text: Some(compact_text),
            })
        }
        ConnectionState::Ready | ConnectionState::NoLimits => Some(FreshnessIndicatorModel {
            is_stale: false,
            label: text(language, "최신 사용량", "Latest usage").to_string(),
            compact_text: None,
        }),
        _ => None,
    };

    ProviderMetaModel {
        extra_usage,
        session_consent_hint,
        session_consent_label,
        freshness,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WeeklyChipState {
    Ok,
    Over,
    Risk,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyChipModel {
    pub out_at: Option<String>,
    pub announcement: Option<String>,
    pub state: WeeklyChipState,
    pub value: String,
    pub label: String,
}

pub fn build_weekly_chip(
    provider: &ProviderUsageState,
    representative: Option<&UsageWindow>,
    pace: &PaceViewState,
    clock: ClockContext,
    language: Language,
) -> Option<WeeklyChipModel> {
    let weekly = weekly_chip_window(provider, representative)?;
    if Some(weekly.id.as_str()) == representative.map(|r| r.id.as_str()) {
        return None;
    }
    let weekly_pace = pace_for(pace, &weekly.id).filter(|_| can_show_forecast(weekly));
    let risk = (weekly.freshness != Freshness::Stale && is_exhausted(weekly))
        || has_confirmed_early_exhaustion(weekly_pace, weekly.resets_at);
    let over_plan = pace_tone(weekly, weekly_pace) == UsageTone::Warning;
    let state = if risk {
        WeeklyChipState::Risk
    } else if over_plan {
        WeeklyChipState::Over
    } else {
        WeeklyChipState::Ok
    };
    let value = percent_text(weekly.remaining_percent);
    let action = long_window_action(weekly, weekly_pace, clock, language);
    let phrase = action.phrase();
    let label = match language {
        Language::Ko => format!("주간 {value} 남음 · {phrase}"),
        Language::En => format!("Weekly {value} remaining · {phrase}"),
    };
    let out_at = weekly_pace
        .filter(|_| risk && !is_exhausted(weekly))
        .and_then(|p| p.projected_exhaustion_at)
        .and_then(|at| clock.wall_parts(at))
        .map(|dt| {
            format!(
                "{} {:02}:{:02}",
                weekday_short(dt.weekday, language),
                dt.hour,
                dt.minute
            )
        });
    let announcement = risk.then(|| {
        let name = provider.provider.display_name();
        match language {
            Language::Ko => format!("{name} 주간 한도 소진 경고"),
            Language::En => format!("{name} weekly limit warning"),
        }
    });
    Some(WeeklyChipModel {
        out_at,
        announcement,
        state,
        value,
        label,
    })
}

/* ------------------------------------------------------------------ */
/* Small Overlay Model                                                 */
/* ------------------------------------------------------------------ */

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SmallCellTone {
    Normal,
    Warning,
    Danger,
    Muted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SmallActionKind {
    ChooseCli,
    OpenClaudeSettings,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmallActionModel {
    pub kind: SmallActionKind,
    pub text: String,
    pub aria_label: String,
    pub tooltip: String,
    pub pending: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmallRingCellModel {
    pub weekly_risk: bool,
    pub provider: ProviderId,
    pub is_status: bool,
    pub period: String,
    pub value: Option<i64>,
    pub remaining: f64,
    pub planned: Option<f64>,
    pub tone: SmallCellTone,
    pub risk: bool,
    pub stale: bool,
    pub status_word: Option<String>,
    pub action: Option<SmallActionModel>,
    pub label: String,
    pub sentence: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmptyGuideModel {
    pub title: String,
    pub small_heading: String,
    pub small_action: String,
    pub action_label: String,
    pub large_aria_label: String,
    pub large_description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmallOverlayModel {
    pub empty_guide: Option<EmptyGuideModel>,
    pub single: bool,
    pub group_label: String,
    pub cells: Vec<SmallRingCellModel>,
    pub width: f64,
    pub height: f64,
}

fn build_empty_guide(language: Language) -> EmptyGuideModel {
    EmptyGuideModel {
        title: text(
            language,
            "설정에서 서비스를 연결하세요",
            "Connect a service in Settings",
        )
        .to_string(),
        small_heading: text(language, "연결 없음", "No service").to_string(),
        small_action: text(language, "설정 열기", "Settings").to_string(),
        action_label: text(language, "설정 열기", "Open settings").to_string(),
        large_aria_label: text(language, "QuotaPacer 사용량 안내", "QuotaPacer usage guide")
            .to_string(),
        large_description: text(
            language,
            "연결할 AI 서비스를 켜면 사용량과 페이스를 바로 확인할 수 있습니다.",
            "Enable an AI service to track usage and pace here.",
        )
        .to_string(),
    }
}

fn ring_status_word(provider: &ProviderUsageState, language: Language) -> &'static str {
    if is_spend_managed_only(provider) {
        return text(language, "지출", "Spend");
    }
    match provider.connection {
        ConnectionState::ConsentRequired => text(language, "조회 설정", "Set up"),
        ConnectionState::Starting => "…",
        ConnectionState::NoLimits => "∞",
        ConnectionState::CliMissing | ConnectionState::CliUnsupported => "CLI",
        ConnectionState::LoginRequired => text(language, "로그인", "Login"),
        ConnectionState::UnsupportedAuth => text(language, "인증", "Auth"),
        ConnectionState::Disabled => text(language, "꺼짐", "Off"),
        _ => text(language, "오류", "Error"),
    }
}

pub fn build_small_overlay(
    usage: &UsageViewState,
    pace: &PaceViewState,
    ui_ctx: &HashMap<ProviderId, ProviderUiContext>,
    clock: ClockContext,
    language: Language,
) -> SmallOverlayModel {
    let displayed = displayed_providers(usage);
    let width = usage.layout.small.width;
    let height = usage.layout.small.height;
    if displayed.is_empty() {
        let guide = build_empty_guide(language);
        let group_label = guide.title.clone();
        return SmallOverlayModel {
            empty_guide: Some(guide),
            single: false,
            group_label,
            cells: Vec::new(),
            width,
            height,
        };
    }

    let single = displayed.len() == 1;
    let mut cells = Vec::with_capacity(displayed.len());
    for provider in displayed {
        let updated_at = provider_updated_at(provider, pace);
        let name = provider.provider.display_name();
        let stale = provider.connection == ConnectionState::Stale;
        let ctx = ui_ctx.get(&provider.provider);

        let Some(featured) = preferred_compact_window(provider) else {
            let title = status_title(provider, language);
            let detail = status_detail(provider, language, None);
            let full = if !detail.is_empty() && detail != title {
                format!("{name} · {title}. {detail}")
            } else {
                format!("{name} · {title}")
            };
            let label = full.clone();
            let sentence = full;
            let action = if can_recover_cli(provider.connection) {
                let pending = ctx.map(|c| c.cli_pending).unwrap_or(false);
                Some(SmallActionModel {
                    kind: SmallActionKind::ChooseCli,
                    text: if pending { "…" } else { "CLI" }.to_string(),
                    aria_label: if pending {
                        text(language, "CLI 확인 중", "Checking CLI").to_string()
                    } else {
                        text(language, "CLI 선택", "Choose CLI").to_string()
                    },
                    tooltip: status_detail(
                        provider,
                        language,
                        ctx.and_then(|c| c.cli_error.as_deref()),
                    ),
                    pending,
                })
            } else if provider.connection == ConnectionState::ConsentRequired {
                let word = text(language, "설정", "Set up");
                Some(SmallActionModel {
                    kind: SmallActionKind::OpenClaudeSettings,
                    text: word.to_string(),
                    aria_label: format!("{word} · {title}"),
                    tooltip: status_detail(provider, language, None),
                    pending: false,
                })
            } else {
                None
            };
            cells.push(SmallRingCellModel {
                weekly_risk: false,
                provider: provider.provider,
                is_status: true,
                period: String::new(),
                value: None,
                remaining: 100.0,
                planned: None,
                tone: SmallCellTone::Muted,
                risk: false,
                stale,
                status_word: Some(ring_status_word(provider, language).to_string()),
                action,
                label,
                sentence,
            });
            continue;
        };

        let featured_pace = pace_for(pace, &featured.id).filter(|_| can_show_forecast(featured));
        let short = is_short_window(featured) && featured.resets_at.is_some();
        let status = short_pace_status(featured_pace, featured.resets_at);
        let risk = if short {
            status == ShortPaceStatus::Risk
        } else {
            has_confirmed_early_exhaustion(featured_pace, featured.resets_at)
        };
        let planned = if stale || is_short_window(featured) {
            None
        } else {
            planned_remaining_percent(pace_for(pace, &featured.id))
        };
        let remaining_text = percent_text(featured.remaining_percent);
        let window_name = format_window_label(featured, language);
        let verdict = window_verdict(featured, featured_pace, updated_at, clock, language);

        let risk_duration = featured_pace
            .and_then(|p| p.projected_exhaustion_at)
            .zip(updated_at)
            .map(|(ex, upd)| format_approximate_duration(ex - upd, language));
        let confidence_sentence = match status {
            ShortPaceStatus::Collecting => {
                text(language, "페이스 관측 중입니다", "Pace is being observed").to_string()
            }
            ShortPaceStatus::Provisional => text(
                language,
                "추세를 확인 중입니다",
                "The trend is being checked",
            )
            .to_string(),
            ShortPaceStatus::Risk if risk_duration.is_some() => {
                let d = risk_duration.as_deref().unwrap();
                match language {
                    Language::Ko => format!("{d} 후 소진 위험입니다"),
                    Language::En => format!("Risk of running out in {d}"),
                }
            }
            _ => text(
                language,
                "초기화까지 충분합니다",
                "Usage should last until reset",
            )
            .to_string(),
        };
        let extra_label = extra_usage_badge_label(provider.extra_usage, language);
        let mut suffix = String::new();
        if featured.freshness == Freshness::SessionReported && !is_exhausted(featured) {
            suffix.push_str(" · ");
            suffix.push_str(session_reported_label(language));
        }
        if let Some(el) = extra_label {
            suffix.push_str(" · ");
            suffix.push_str(el);
        }
        let plan_label = match planned {
            None => String::new(),
            Some(p) => match language {
                Language::Ko => format!(", 현재 시각 계획 기준 {}% 남음", js_round(p)),
                Language::En => format!(", {}% remaining by the current plan", js_round(p)),
            },
        };
        let stale_tag = if stale {
            text(language, " · 업데이트 지연", " · update delayed")
        } else {
            ""
        };
        let phrase = verdict.phrase();
        let sentence = if short
            && !stale
            && !is_exhausted(featured)
            && verdict.glyph != VerdictGlyph::None
        {
            let countdown = reset_countdown(featured.resets_at, updated_at, language);
            match language {
                Language::Ko => format!(
                    "{name} {window_name} 제한은 {remaining_text} 남았습니다. {countdown}. {confidence_sentence}.{suffix}"
                ),
                Language::En => format!(
                    "The {name} {window_name} limit has {remaining_text} remaining. {countdown}. {confidence_sentence}.{suffix}"
                ),
            }
        } else {
            match language {
                Language::Ko => format!(
                    "{name} · {window_name} 제한 {remaining_text} 남음{plan_label} · {phrase}{stale_tag}{suffix}"
                ),
                Language::En => format!(
                    "{name} · {window_name} limit, {remaining_text} remaining{plan_label} · {phrase}{stale_tag}{suffix}"
                ),
            }
        };
        let lane_lbl = lane_window_label(featured, language);
        let label = match language {
            Language::Ko => {
                format!("{name} {lane_lbl} {remaining_text} 남음 · {phrase}{stale_tag}")
            }
            Language::En => {
                format!("{name} {lane_lbl} {remaining_text} remaining · {phrase}{stale_tag}")
            }
        };
        let warning = provider.windows.iter().find_map(|w| {
            if w.freshness == Freshness::Stale
                || w.id == featured.id
                || !is_weekly_window(w)
                || is_luna_reserve(w)
                || provider.fallback_active
            {
                return None;
            }
            let pw = pace_for(pace, &w.id).filter(|_| can_show_forecast(w));
            if w.remaining_percent != Some(0.0) && !has_confirmed_early_exhaustion(pw, w.resets_at)
            {
                return None;
            }
            let value = percent_text(w.remaining_percent);
            let action = long_window_action(w, pw, clock, language).phrase();
            Some(match language {
                Language::Ko => format!(" · 주간 {value} 남음 · {action}"),
                Language::En => format!(" · Weekly {value} remaining · {action}"),
            })
        });
        let weekly_risk = warning.is_some();
        let extra = warning.unwrap_or_default();
        let label = label + &extra;
        let sentence = sentence + &extra;
        let tone = match pace_tone(featured, featured_pace) {
            UsageTone::Normal => SmallCellTone::Normal,
            UsageTone::Muted => SmallCellTone::Muted,
            UsageTone::Warning => SmallCellTone::Warning,
            UsageTone::Danger => SmallCellTone::Danger,
        };
        cells.push(SmallRingCellModel {
            weekly_risk,
            provider: provider.provider,
            is_status: false,
            period: if is_luna_reserve(featured) {
                "R".to_string()
            } else {
                period_tag(featured.window_duration_mins)
            },
            value: display_percent(featured.remaining_percent),
            remaining: featured.remaining_percent.unwrap_or(0.0).clamp(0.0, 100.0),
            planned,
            tone,
            risk,
            stale,
            status_word: None,
            action: None,
            label,
            sentence,
        });
    }

    let group_label = if single {
        cells[0].sentence.clone()
    } else {
        text(
            language,
            "서비스별 남은 사용량",
            "Remaining usage by service",
        )
        .to_string()
    };

    SmallOverlayModel {
        empty_guide: None,
        single,
        group_label,
        cells,
        width,
        height,
    }
}

/* ------------------------------------------------------------------ */
/* Middle Overlay Model                                                */
/* ------------------------------------------------------------------ */

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MiddleActionKind {
    ChooseCli,
    OpenClaudeSettings,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MiddleActionButton {
    pub label: String,
    pub pending: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MiddleSingleLaneModel {
    pub provider: ProviderId,
    pub provider_name: String,
    pub is_status: bool,
    pub is_stale: bool,
    pub window_label: Option<String>,
    pub status_title: Option<String>,
    pub status_detail: Option<String>,
    pub action: Option<MiddleActionButton>,
    pub action_kind: Option<MiddleActionKind>,
    pub gauge: Option<PaceGaugeModel>,
    pub value: Option<String>,
    pub verdict: Option<Verdict>,
    pub timing: Option<String>,
    pub aria_label: String,
    pub weekly_chip: Option<WeeklyChipModel>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MiddleStripModel {
    pub provider: ProviderId,
    pub provider_name: String,
    pub is_status: bool,
    pub is_stale: bool,
    pub status_title: Option<String>,
    pub action: Option<MiddleActionButton>,
    pub action_kind: Option<MiddleActionKind>,
    pub period: Option<String>,
    pub gauge: Option<PaceGaugeModel>,
    pub value: Option<String>,
    pub alert: bool,
    pub countdown_text: Option<String>,
    pub aria_label: String,
    pub weekly_chip: Option<WeeklyChipModel>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MiddleOverlayModel {
    pub empty_guide: Option<EmptyGuideModel>,
    pub single: Option<MiddleSingleLaneModel>,
    pub strips: Vec<MiddleStripModel>,
    pub hidden_risk_label: Option<String>,
    pub more_menu_label: String,
    pub width: f64,
    pub height: f64,
    pub lane_height: f64,
}

fn middle_status_action(
    provider: &ProviderUsageState,
    ctx: Option<&ProviderUiContext>,
    language: Language,
) -> Option<(MiddleActionKind, MiddleActionButton)> {
    if provider.connection == ConnectionState::ConsentRequired {
        return Some((
            MiddleActionKind::OpenClaudeSettings,
            MiddleActionButton {
                label: text(language, "조회 설정", "Set up").into(),
                pending: false,
            },
        ));
    }
    if !can_recover_cli(provider.connection) {
        return None;
    }
    let pending = ctx.map(|c| c.cli_pending).unwrap_or(false);
    let label = if pending {
        text(language, "확인 중", "Checking")
    } else if provider.connection == ConnectionState::CliUnsupported {
        text(language, "다른 CLI", "Other CLI")
    } else {
        text(language, "CLI 선택", "Choose CLI")
    };
    Some((
        MiddleActionKind::ChooseCli,
        MiddleActionButton {
            label: label.to_string(),
            pending,
        },
    ))
}

fn strip_time(
    provider: &ProviderUsageState,
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    updated: Option<i64>,
    clock: ClockContext,
    language: Language,
) -> String {
    if provider.connection == ConnectionState::Stale {
        let Some(last) = provider.last_successful_at else {
            return text(language, "지연", "Late").into();
        };
        let minutes = (clock.now_ms / 1000 - last).max(0) / 60;
        let duration = format_lead_duration(minutes * 60, language);
        return match language {
            Language::Ko => format!("지연 {duration}"),
            Language::En => format!("Late {duration}"),
        };
    }
    if !is_exhausted(window) && has_confirmed_early_exhaustion(pace, window.resets_at) {
        if let (Some(at), Some(now)) = (pace.and_then(|p| p.projected_exhaustion_at), updated) {
            let seconds = (at - now).max(0);
            let duration = format_lead_duration(((seconds + 150) / 300 * 300).max(60), language);
            return match language {
                Language::Ko => format!("소진 약 {duration}"),
                Language::En => format!("Out ~{duration}"),
            };
        }
    }
    let duration = compact_countdown(window.resets_at, updated, language);
    match language {
        Language::Ko => format!("리셋 {duration}"),
        Language::En => format!("Reset {duration}"),
    }
}

pub fn build_middle_overlay(
    usage: &UsageViewState,
    pace: &PaceViewState,
    ui_ctx: &HashMap<ProviderId, ProviderUiContext>,
    clock: ClockContext,
    language: Language,
) -> MiddleOverlayModel {
    let displayed = displayed_providers(usage);
    let width = usage.layout.middle.width;
    let height = usage.layout.middle.height;
    let lane_height = usage.layout.middle.lane_height;
    let more_menu_label = text(language, "더보기 메뉴", "More menu").to_string();

    if displayed.is_empty() {
        return MiddleOverlayModel {
            empty_guide: Some(build_empty_guide(language)),
            single: None,
            strips: Vec::new(),
            hidden_risk_label: None,
            more_menu_label,
            width,
            height,
            lane_height,
        };
    }

    let visible_ids: Vec<ProviderId> = displayed.iter().map(|p| p.provider).collect();
    let hidden_risk = hidden_providers_with_exhaustion_risk(usage, pace, &visible_ids);
    let hidden_risk_label = if hidden_risk.is_empty() {
        None
    } else {
        let names = hidden_risk
            .iter()
            .map(|p| p.display_name())
            .collect::<Vec<_>>()
            .join(", ");
        Some(match language {
            Language::Ko => format!("숨긴 서비스 소진 위험: {names} · 눌러서 오버레이에 추가"),
            Language::En => format!("Exhaustion risk: {names} · Click to add to overlay"),
        })
    };

    if displayed.len() == 1 {
        let provider = displayed[0];
        let ctx = ui_ctx.get(&provider.provider);
        let name = provider.provider.display_name().to_string();
        let is_stale = provider.connection == ConnectionState::Stale;
        let single = match preferred_compact_window(provider) {
            None => {
                let title = status_title(provider, language);
                let detail =
                    status_detail(provider, language, ctx.and_then(|c| c.cli_error.as_deref()));
                let aria_label = format!("{name} · {title}");
                let (action_kind, action) = match middle_status_action(provider, ctx, language) {
                    Some((kind, button)) => (Some(kind), Some(button)),
                    None => (None, None),
                };
                MiddleSingleLaneModel {
                    provider: provider.provider,
                    provider_name: name,
                    is_status: true,
                    is_stale,
                    window_label: None,
                    status_title: Some(title),
                    status_detail: Some(detail),
                    action,
                    action_kind,
                    gauge: None,
                    value: None,
                    verdict: None,
                    timing: None,
                    aria_label,
                    weekly_chip: None,
                }
            }
            Some(featured) => {
                let updated_at = provider_updated_at(provider, pace);
                let featured_pace =
                    pace_for(pace, &featured.id).filter(|_| can_show_forecast(featured));
                let model = pace_gauge_model(featured, featured_pace, true);
                let verdict =
                    representative_verdict(featured, featured_pace, updated_at, clock, language);
                let stale_reason = stale_reason_label(provider.issue_code, language);
                let timing = if is_stale {
                    stale_timing(
                        featured,
                        provider.last_successful_at,
                        stale_reason,
                        clock,
                        language,
                    )
                } else if is_short_window(featured) {
                    reset_countdown(featured.resets_at, updated_at, language)
                } else {
                    match featured.resets_at {
                        None => text(language, "리셋 시각 미정", "Reset time unknown").to_string(),
                        Some(ts) => {
                            let ft = format_weekday_time(ts, clock, language);
                            match language {
                                Language::Ko => format!("{ft} 리셋"),
                                Language::En => format!("Resets {ft}"),
                            }
                        }
                    }
                };
                let value = percent_text(featured.remaining_percent);
                let window_lbl = lane_window_label(featured, language);
                let extra_label = extra_usage_badge_label(provider.extra_usage, language);
                let mut parts = vec![
                    match language {
                        Language::Ko => format!("{name} {window_lbl} {value} 남음"),
                        Language::En => format!("{name} {window_lbl} {value} remaining"),
                    },
                    verdict.phrase(),
                    timing.clone(),
                ];
                if let Some(el) = extra_label {
                    parts.push(el.to_string());
                }
                let weekly_chip =
                    build_weekly_chip(provider, Some(featured), pace, clock, language);
                if let Some(chip) = &weekly_chip {
                    parts.push(chip.label.clone());
                }
                let aria_label = parts.join(" · ");
                MiddleSingleLaneModel {
                    provider: provider.provider,
                    provider_name: name,
                    is_status: false,
                    is_stale,
                    window_label: Some(
                        if weekly_chip
                            .as_ref()
                            .is_some_and(|chip| chip.out_at.is_some())
                        {
                            period_tag(featured.window_duration_mins)
                        } else {
                            window_lbl
                        },
                    ),
                    status_title: None,
                    status_detail: None,
                    action: None,
                    action_kind: None,
                    gauge: Some(model),
                    value: Some(value),
                    verdict: Some(verdict),
                    timing: Some(
                        if (is_stale && featured.resets_at.is_none_or(|r| r > clock.now_ms / 1000))
                            || (!is_stale
                                && is_short_window(featured)
                                && featured.resets_at.is_some()
                                && updated_at.is_some())
                        {
                            strip_time(provider, featured, None, updated_at, clock, language)
                        } else {
                            timing
                        },
                    ),
                    aria_label,
                    weekly_chip,
                }
            }
        };
        return MiddleOverlayModel {
            empty_guide: None,
            single: Some(single),
            strips: Vec::new(),
            hidden_risk_label,
            more_menu_label,
            width,
            height,
            lane_height,
        };
    }

    let mut strips = Vec::with_capacity(displayed.len());
    for provider in displayed {
        let ctx = ui_ctx.get(&provider.provider);
        let name = provider.provider.display_name().to_string();
        let is_stale = provider.connection == ConnectionState::Stale;
        match preferred_compact_window(provider) {
            None => {
                let title = status_title(provider, language);
                let detail =
                    status_detail(provider, language, ctx.and_then(|c| c.cli_error.as_deref()));
                let aria_label = format!("{name} · {title}. {detail}");
                let (action_kind, action) = match middle_status_action(provider, ctx, language) {
                    Some((kind, button)) => (Some(kind), Some(button)),
                    None => (None, None),
                };
                strips.push(MiddleStripModel {
                    provider: provider.provider,
                    provider_name: name,
                    is_status: true,
                    is_stale,
                    status_title: Some(title),
                    action,
                    action_kind,
                    period: None,
                    gauge: None,
                    value: None,
                    alert: false,
                    countdown_text: None,
                    aria_label,
                    weekly_chip: None,
                });
            }
            Some(featured) => {
                let updated_at = provider_updated_at(provider, pace);
                let featured_pace =
                    pace_for(pace, &featured.id).filter(|_| can_show_forecast(featured));
                let model = pace_gauge_model(featured, featured_pace, true);
                let verdict =
                    representative_verdict(featured, featured_pace, updated_at, clock, language);
                let value = percent_text(featured.remaining_percent);
                let window_name = lane_window_label(featured, language);
                let countdown = compact_countdown(featured.resets_at, updated_at, language);
                let reset_sentence = if is_stale {
                    stale_label(provider.last_successful_at, clock.now_ms, language)
                } else if featured.resets_at.is_none() {
                    text(language, "리셋 시각 미정", "Reset time unknown").to_string()
                } else {
                    match language {
                        Language::Ko => format!("{countdown} 후 리셋"),
                        Language::En => format!("Resets in {countdown}"),
                    }
                };
                let extra_label = extra_usage_badge_label(provider.extra_usage, language);
                let mut parts = vec![
                    match language {
                        Language::Ko => format!("{name} {window_name} {value} 남음"),
                        Language::En => format!("{name} {window_name} {value} remaining"),
                    },
                    verdict.phrase(),
                    reset_sentence,
                ];
                if let Some(el) = extra_label {
                    parts.push(el.to_string());
                }
                let period = if is_luna_reserve(featured) {
                    "R".to_string()
                } else {
                    period_tag(featured.window_duration_mins)
                };
                let weekly_chip =
                    build_weekly_chip(provider, Some(featured), pace, clock, language);
                if let Some(chip) = &weekly_chip {
                    parts.push(chip.label.clone());
                }
                let aria_label = parts.join(" · ");
                strips.push(MiddleStripModel {
                    provider: provider.provider,
                    provider_name: name,
                    is_status: false,
                    is_stale,
                    status_title: None,
                    action: None,
                    action_kind: None,
                    period: Some(period),
                    gauge: Some(model),
                    value: Some(value),
                    alert: verdict.alert,
                    countdown_text: Some(strip_time(
                        provider,
                        featured,
                        featured_pace,
                        updated_at,
                        clock,
                        language,
                    )),
                    aria_label,
                    weekly_chip,
                });
            }
        }
    }

    MiddleOverlayModel {
        empty_guide: None,
        single: None,
        strips,
        hidden_risk_label,
        more_menu_label,
        width,
        height,
        lane_height,
    }
}

/* ------------------------------------------------------------------ */
/* Large Overlay Model                                                 */
/* ------------------------------------------------------------------ */

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderChipModel {
    pub provider: ProviderId,
    pub active: bool,
    pub locked: bool,
    pub hidden_risk: bool,
    pub label: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MetaTone {
    Muted,
    Warn,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeWindowLaneModel {
    pub kind: LargeRowKind,
    pub window_id: String,
    pub label: String,
    pub is_reserve_available: bool,
    pub verdict: Option<Verdict>,
    pub meta: Option<String>,
    pub meta_tone: MetaTone,
    pub value: String,
    pub value_tone: UsageTone,
    pub gauge: PaceGaugeModel,
    pub gauge_description: String,
    pub aria_label: String,
    pub peekable: bool,
    pub peek_aria_label: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeStatusLaneModel {
    pub provider: ProviderId,
    pub connection: ConnectionState,
    pub title: String,
    pub detail: String,
    pub aria_label: String,
    pub consent_button: Option<MiddleActionButton>,
    pub cli_choose_button: Option<MiddleActionButton>,
    pub cli_auto_button: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeFootnoteModel {
    pub kind: LargeRowKind,
    pub text: String,
    pub tone: MetaTone,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "rowType", rename_all = "camelCase")]
pub enum LargeRowModel {
    Window(Box<LargeWindowLaneModel>),
    Status(LargeStatusLaneModel),
    Footnote(LargeFootnoteModel),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeSectionModel {
    pub provider: ProviderId,
    pub provider_name: String,
    pub show_header: bool,
    pub is_stale: bool,
    pub meta: ProviderMetaModel,
    pub rows: Vec<LargeRowModel>,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeOverlayModel {
    pub empty_guide: Option<EmptyGuideModel>,
    pub aria_label: String,
    pub chips_group_label: String,
    pub more_menu_label: String,
    pub show_provider_chips: bool,
    pub chips: Vec<ProviderChipModel>,
    pub promoted_provider: Option<ProviderId>,
    pub promoted_provider_name: Option<String>,
    pub promoted_is_stale: bool,
    pub promoted_meta: Option<ProviderMetaModel>,
    pub sections: Vec<LargeSectionModel>,
    pub width: f64,
    pub height: f64,
    pub content_height: f64,
}

pub fn build_large_overlay(
    usage: &UsageViewState,
    pace: &PaceViewState,
    saved_display_providers: &[ProviderId],
    ui_ctx: &HashMap<ProviderId, ProviderUiContext>,
    clock: ClockContext,
    language: Language,
) -> LargeOverlayModel {
    let layout = &usage.layout.large;
    let aria_label = text(language, "QuotaPacer 페이스 보드", "QuotaPacer pace board").to_string();
    let chips_group_label = text(language, "표시할 서비스", "Services to show").to_string();
    let more_menu_label = text(language, "더보기 메뉴", "More menu").to_string();

    if layout.is_empty_guide || layout.sections.is_empty() {
        return LargeOverlayModel {
            empty_guide: Some(build_empty_guide(language)),
            aria_label,
            chips_group_label,
            more_menu_label,
            show_provider_chips: false,
            chips: Vec::new(),
            promoted_provider: None,
            promoted_provider_name: None,
            promoted_is_stale: false,
            promoted_meta: None,
            sections: Vec::new(),
            width: layout.width,
            height: layout.height,
            content_height: layout.content_height,
        };
    }

    let enabled = &usage.layout.enabled_providers;
    let visible = effective_display_providers(saved_display_providers, enabled);
    let risky = providers_with_exhaustion_risk(usage, pace);
    let chips = if layout.show_provider_chips {
        enabled
            .iter()
            .map(|&provider| {
                let active = visible.contains(&provider);
                let locked = active && visible.len() == 1;
                let hidden_risk = !active && risky.contains(&provider);
                let mut parts = vec![
                    provider.display_name(),
                    if active {
                        text(language, "표시 중", "shown")
                    } else {
                        text(language, "숨김", "hidden")
                    },
                ];
                if locked {
                    parts.push(text(language, "마지막 표시 서비스", "last visible service"));
                }
                if hidden_risk {
                    parts.push(text(language, "소진 위험", "exhaustion risk"));
                }
                ProviderChipModel {
                    provider,
                    active,
                    locked,
                    hidden_risk,
                    label: parts.join(" · "),
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    let promoted = if layout.sections.len() == 1 && !layout.sections[0].show_header {
        usage.provider(layout.sections[0].provider)
    } else {
        None
    };
    let promoted_provider = promoted.map(|p| p.provider);
    let promoted_provider_name = promoted
        .filter(|_| !layout.show_provider_chips)
        .map(|p| p.provider.display_name().to_string());
    let promoted_is_stale = promoted.is_some_and(|p| p.connection == ConnectionState::Stale);
    let promoted_meta =
        promoted.map(|p| build_provider_meta(p, layout.show_provider_chips, clock, language));

    let pace_by_window: HashMap<&str, &PaceWindowView> = pace
        .windows
        .iter()
        .map(|w| (w.window_id.as_str(), w))
        .collect();

    let mut sections = Vec::with_capacity(layout.sections.len());
    for section in &layout.sections {
        let Some(provider_state) = usage.provider(section.provider) else {
            continue;
        };
        let windows_by_id: HashMap<&str, &UsageWindow> = provider_state
            .windows
            .iter()
            .map(|w| (w.id.as_str(), w))
            .collect();
        let updated_at = provider_updated_at(provider_state, pace);
        let ctx = ui_ctx.get(&section.provider);

        let mut rows = Vec::with_capacity(section.rows.len());
        for row in &section.rows {
            match row.kind {
                LargeRowKind::StatusBanner => {
                    rows.push(LargeRowModel::Status(build_large_status_lane(
                        provider_state,
                        ctx,
                        language,
                    )));
                }
                LargeRowKind::ReserveWaiting
                | LargeRowKind::RegularExhausted
                | LargeRowKind::UnusedGroup => {
                    rows.push(LargeRowModel::Footnote(build_large_footnote(
                        row,
                        &windows_by_id,
                        clock,
                        language,
                    )));
                }
                LargeRowKind::Short
                | LargeRowKind::Detail
                | LargeRowKind::DisplayOnly
                | LargeRowKind::ReserveAvailable
                | LargeRowKind::ReserveExhausted => {
                    let Some(window) = row
                        .window_id
                        .as_deref()
                        .and_then(|id| windows_by_id.get(id).copied())
                    else {
                        continue;
                    };
                    let pw = pace_by_window.get(window.id.as_str()).copied();
                    rows.push(LargeRowModel::Window(Box::new(build_large_window_lane(
                        row.kind,
                        window,
                        pw,
                        updated_at,
                        provider_state.extra_usage,
                        clock,
                        language,
                    ))));
                }
            }
        }

        sections.push(LargeSectionModel {
            provider: section.provider,
            provider_name: section.provider.display_name().to_string(),
            show_header: section.show_header,
            is_stale: provider_state.connection == ConnectionState::Stale,
            meta: build_provider_meta(provider_state, false, clock, language),
            rows,
            height: section.height,
        });
    }

    LargeOverlayModel {
        empty_guide: None,
        aria_label,
        chips_group_label,
        more_menu_label,
        show_provider_chips: layout.show_provider_chips,
        chips,
        promoted_provider,
        promoted_provider_name,
        promoted_is_stale,
        promoted_meta,
        sections,
        width: layout.width,
        height: layout.height,
        content_height: layout.content_height,
    }
}

fn build_large_window_lane(
    kind: LargeRowKind,
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    updated_at: Option<i64>,
    extra_usage: Option<ExtraUsageStatus>,
    clock: ClockContext,
    language: Language,
) -> LargeWindowLaneModel {
    let label = lane_window_label(window, language);
    let value = percent_text(window.remaining_percent);
    let pace = pace.filter(|_| can_show_forecast(window));
    let model = pace_gauge_model(window, pace, true);
    let reset_at = window
        .resets_at
        .map(|ts| format_weekday_time(ts, clock, language));

    let mut meta_tone = MetaTone::Muted;
    let (mut verdict, mut meta) = match kind {
        LargeRowKind::Short => {
            let v = short_window_verdict(window, pace, updated_at, language);
            let m = if window.resets_at.is_none() || updated_at.is_none() {
                Some(text(language, "리셋 미정", "Reset unknown").to_string())
            } else {
                let cd = compact_countdown(window.resets_at, updated_at, language);
                Some(match language {
                    Language::Ko => format!("{cd} 후"),
                    Language::En => format!("in {cd}"),
                })
            };
            (Some(v), m)
        }
        LargeRowKind::Detail => {
            let v = long_window_action(window, pace, clock, language);
            let m = if let Some(detail) = &v.detail {
                meta_tone = if v.tone == VerdictTone::Danger {
                    MetaTone::Danger
                } else {
                    MetaTone::Warn
                };
                Some(detail.clone())
            } else {
                reset_at
            };
            (Some(v), m)
        }
        LargeRowKind::DisplayOnly => (
            Some(Verdict {
                text: text(language, "리셋 시각 미정", "Reset time unknown").to_string(),
                tone: VerdictTone::Muted,
                alert: false,
                detail: None,
                glyph: VerdictGlyph::None,
            }),
            Some(text(language, "예측 없음", "No forecast").to_string()),
        ),
        LargeRowKind::ReserveAvailable => (
            Some(Verdict {
                text: text(language, "사용 중", "In use").to_string(),
                tone: VerdictTone::Ok,
                alert: false,
                detail: None,
                glyph: VerdictGlyph::Check,
            }),
            Some(text(language, "Luna 전용", "Luna only").to_string()),
        ),
        LargeRowKind::ReserveExhausted => (
            Some(Verdict {
                text: text(language, "소진", "Exhausted").to_string(),
                tone: VerdictTone::Danger,
                alert: true,
                detail: None,
                glyph: VerdictGlyph::Alert,
            }),
            reset_at,
        ),
        _ => (None, None),
    };

    if window.freshness == Freshness::Stale {
        verdict = observed_verdict(window, language);
        meta = Some(stale_timing(window, updated_at, None, clock, language));
        meta_tone = MetaTone::Muted;
    } else if is_exhausted(window) && !is_luna_reserve(window) {
        verdict = observed_verdict(window, language);
        if extra_usage == Some(ExtraUsageStatus::Active) {
            let notice = extra_usage_cost_notice(language);
            meta = Some(match window.resets_at {
                Some(ts) => {
                    let reset = format_weekday_time(ts, clock, language);
                    match language {
                        Language::Ko => format!("{notice} · {reset} 리셋"),
                        Language::En => format!("{notice} · Resets {reset}"),
                    }
                }
                None => notice.to_string(),
            });
        }
    } else if window.freshness == Freshness::SessionReported && verdict.is_some() {
        verdict = Some(Verdict {
            text: session_reported_label(language).to_string(),
            tone: VerdictTone::Muted,
            alert: false,
            detail: None,
            glyph: VerdictGlyph::None,
        });
    }

    let mut aria_parts = vec![match language {
        Language::Ko => format!("{label}, {value} 남음"),
        Language::En => format!("{label}, {value} remaining"),
    }];
    if let Some(ref v) = verdict {
        aria_parts.push(v.phrase());
    }
    if let Some(ref m) = meta {
        if verdict.as_ref().and_then(|v| v.detail.as_ref()) != Some(m) {
            aria_parts.push(m.clone());
        }
    }
    let aria_label = aria_parts.join(". ");
    let peekable =
        can_show_details(window) && matches!(kind, LargeRowKind::Short | LargeRowKind::Detail);
    let peek_aria_label =
        peekable.then(|| format!("{label} {}", text(language, "자세히 보기", "Show details")));

    LargeWindowLaneModel {
        kind,
        window_id: window.id.clone(),
        label,
        is_reserve_available: kind == LargeRowKind::ReserveAvailable,
        verdict,
        meta,
        meta_tone,
        value,
        value_tone: model.tone,
        gauge_description: gauge_description(&model, language),
        gauge: model,
        aria_label,
        peekable,
        peek_aria_label,
    }
}

fn build_large_status_lane(
    provider: &ProviderUsageState,
    ctx: Option<&ProviderUiContext>,
    language: Language,
) -> LargeStatusLaneModel {
    let missing = provider.connection == ConnectionState::CliMissing;
    let custom = ctx
        .and_then(|c| c.configured_cli_path.as_deref())
        .is_some_and(|p| !p.is_empty());
    let title = if missing {
        text(language, "CLI를 찾지 못함", "CLI not found").into()
    } else {
        status_title(provider, language)
    };
    let override_err = ctx.and_then(|c| c.cli_error.as_deref());
    let detail = if missing && override_err.is_none() {
        if custom {
            text(
                language,
                "자동 탐지로 복귀하거나 파일을 선택하세요.",
                "Try auto-detect or pick a file.",
            )
        } else {
            text(
                language,
                "설치 후 새로고침하세요.",
                "Install the CLI, then refresh.",
            )
        }
        .into()
    } else {
        status_detail(provider, language, override_err)
    };
    let aria_label = format!("{} · {title}", provider.provider.display_name());

    let consent_button = if provider.connection == ConnectionState::ConsentRequired {
        Some(MiddleActionButton {
            label: text(language, "조회 설정", "Set up").into(),
            pending: false,
        })
    } else {
        None
    };

    let (cli_choose_button, cli_auto_button) = if can_recover_cli(provider.connection) {
        let pending = ctx.map(|c| c.cli_pending).unwrap_or(false);
        let choose = MiddleActionButton {
            label: if pending {
                text(language, "확인 중", "Checking")
            } else {
                text(language, "파일 선택", "Pick file")
            }
            .to_string(),
            pending,
        };
        let auto = ctx
            .and_then(|c| c.configured_cli_path.as_deref())
            .filter(|p| !p.is_empty())
            .map(|_| text(language, "자동 탐지", "Auto-detect").to_string());
        (Some(choose), auto)
    } else {
        (None, None)
    };

    LargeStatusLaneModel {
        provider: provider.provider,
        connection: provider.connection,
        title,
        detail,
        aria_label,
        consent_button,
        cli_choose_button,
        cli_auto_button,
    }
}

fn build_large_footnote(
    row: &LargeLayoutRow,
    windows_by_id: &HashMap<&str, &UsageWindow>,
    clock: ClockContext,
    language: Language,
) -> LargeFootnoteModel {
    let window = row
        .window_id
        .as_deref()
        .and_then(|id| windows_by_id.get(id).copied());
    match row.kind {
        LargeRowKind::ReserveWaiting => {
            let pct = percent_text(window.and_then(|w| w.remaining_percent));
            let body = match language {
                Language::Ko => format!("Luna Reserve 대기 · {pct}"),
                Language::En => format!("Luna Reserve standing by · {pct}"),
            };
            LargeFootnoteModel {
                kind: row.kind,
                text: body,
                tone: MetaTone::Muted,
            }
        }
        LargeRowKind::RegularExhausted => {
            let name = window
                .map(|w| format_window_duration(w.window_duration_mins, language))
                .unwrap_or_default();
            let reset = window
                .and_then(|w| w.resets_at)
                .map(|ts| format_weekday_time(ts, clock, language));
            let body = match reset {
                Some(r) => match language {
                    Language::Ko => format!("{name} 소진 · {r} 리셋"),
                    Language::En => format!("{name} exhausted · resets {r}"),
                },
                None => match language {
                    Language::Ko => format!("{name} 소진"),
                    Language::En => format!("{name} exhausted"),
                },
            };
            LargeFootnoteModel {
                kind: row.kind,
                text: body,
                tone: MetaTone::Warn,
            }
        }
        LargeRowKind::UnusedGroup => {
            let short = short_group_label(row.group_label.as_deref().unwrap_or(""));
            let body = match language {
                Language::Ko => format!("{short} 모델 · 미사용"),
                Language::En => format!("{short} models · unused"),
            };
            LargeFootnoteModel {
                kind: row.kind,
                text: body,
                tone: MetaTone::Muted,
            }
        }
        _ => LargeFootnoteModel {
            kind: row.kind,
            text: String::new(),
            tone: MetaTone::Muted,
        },
    }
}

/* ------------------------------------------------------------------ */
/* Lane Drawer / Popover Model                                         */
/* ------------------------------------------------------------------ */

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StatTone {
    Neutral,
    Ok,
    Warn,
    Danger,
    Muted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatTileModel {
    pub label: String,
    pub value: String,
    pub detail: Option<String>,
    pub tone: StatTone,
}

fn format_js_one_decimal(abs_rounded: f64) -> String {
    let tenths = js_round(abs_rounded * 10.0);
    if tenths % 10 == 0 {
        format!("{}", tenths / 10)
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

fn signed_points(value: f64, language: Language) -> String {
    let rounded = js_round(value * 10.0) as f64 / 10.0;
    let sign = if rounded > 0.0 {
        "+"
    } else if rounded < 0.0 {
        "−"
    } else {
        "±"
    };
    let num = format_js_one_decimal(rounded.abs());
    match language {
        Language::Ko => format!("{sign}{num}%p"),
        Language::En => format!("{sign}{num} pp"),
    }
}

pub fn card_stats(
    pace: Option<&PaceWindowView>,
    short: bool,
    session_reported: bool,
    clock: ClockContext,
    language: Language,
) -> [StatTileModel; 3] {
    let pending = |label: &str| StatTileModel {
        label: label.to_string(),
        value: "—".to_string(),
        detail: Some(if session_reported {
            session_reported_label(language).to_string()
        } else {
            text(language, "관측 중", "Observing").to_string()
        }),
        tone: StatTone::Muted,
    };

    let forecast_ready = !session_reported
        && pace.is_some_and(|p| {
            !matches!(
                p.forecast_confidence,
                ForecastConfidence::Collecting | ForecastConfidence::Unavailable
            )
        });
    let at_reset_label = text(language, "리셋 때 예상", "At reset");
    let at_reset = if let (true, Some(projected_remaining)) = (
        forecast_ready,
        pace.and_then(|p| p.projected_remaining_at_reset),
    ) {
        let projected_used = pace
            .and_then(|p| p.projected_end_percent)
            .map(|v| v.min(100.0));
        StatTileModel {
            label: at_reset_label.to_string(),
            value: match language {
                Language::Ko => format!("{}% 남음", js_round(projected_remaining)),
                Language::En => format!("{}% left", js_round(projected_remaining)),
            },
            detail: projected_used.map(|used| match language {
                Language::Ko => format!("사용률 {}%", js_round(used)),
                Language::En => format!("{}% used", js_round(used)),
            }),
            tone: if pace.is_some_and(|p| p.forecast_confidence == ForecastConfidence::Provisional)
            {
                if projected_remaining <= 0.0 {
                    StatTone::Warn
                } else {
                    StatTone::Muted
                }
            } else if projected_remaining <= 0.0
                && pace.is_some_and(|p| p.status == PaceStatus::ExhaustionRisk)
            {
                StatTone::Danger
            } else {
                StatTone::Ok
            },
        }
    } else {
        pending(at_reset_label)
    };

    if short {
        let basis_label = text(language, "예측 근거", "Basis");
        let basis_ready = !session_reported
            && pace.is_some_and(|p| {
                p.forecast_confidence != ForecastConfidence::Collecting
                    && matches!(
                        p.forecast_basis,
                        ForecastBasis::Recent | ForecastBasis::PeriodAverage
                    )
            });
        let basis = if basis_ready {
            let p = pace.unwrap();
            StatTileModel {
                label: basis_label.to_string(),
                value: if p.forecast_basis == ForecastBasis::Recent {
                    let dur = format_observed_duration(p.observed_seconds, language);
                    match language {
                        Language::Ko => format!("최근 {dur}"),
                        Language::En => format!("Last {dur}"),
                    }
                } else {
                    text(language, "누적 평균", "Period average").to_string()
                },
                detail: Some(if p.forecast_basis == ForecastBasis::Recent {
                    text(language, "관측 속도 기준", "Observed pace").to_string()
                } else {
                    text(language, "창 시작 이후 평균", "Since start").to_string()
                }),
                tone: StatTone::Neutral,
            }
        } else {
            pending(basis_label)
        };
        let conf = StatTileModel {
            label: text(language, "신뢰도", "Confidence").to_string(),
            value: confidence_label(pace, language).to_string(),
            detail: match pace.map(|p| p.forecast_confidence) {
                Some(ForecastConfidence::Confirmed) => {
                    Some(text(language, "충분히 관측됨", "Well observed").to_string())
                }
                Some(ForecastConfidence::Provisional) => {
                    Some(text(language, "관측 더 필요", "Needs more data").to_string())
                }
                _ => None,
            },
            tone: match pace.map(|p| p.forecast_confidence) {
                Some(ForecastConfidence::Confirmed) => StatTone::Ok,
                Some(ForecastConfidence::Provisional) => StatTone::Warn,
                _ => StatTone::Muted,
            },
        };
        return [basis, at_reset, conf];
    }

    let delta_label = text(language, "현재 계획 편차", "Plan variance now");
    let variance = if let (false, Some(delta)) = (
        session_reported,
        pace.and_then(|p| p.plan_delta_percent_points),
    ) {
        StatTileModel {
            label: delta_label.to_string(),
            value: signed_points(delta, language),
            detail: Some(if delta > PLAN_GRACE_PERCENT_POINTS {
                text(language, "계획 초과", "Over plan").to_string()
            } else if delta < -PLAN_GRACE_PERCENT_POINTS {
                text(language, "계획보다 여유", "Under plan").to_string()
            } else {
                text(language, "계획대로", "On plan").to_string()
            }),
            tone: if delta > PLAN_GRACE_PERCENT_POINTS {
                StatTone::Warn
            } else if delta < -PLAN_GRACE_PERCENT_POINTS {
                StatTone::Ok
            } else {
                StatTone::Neutral
            },
        }
    } else {
        pending(delta_label)
    };

    let segment_stat = if let (false, Some(segment), Some(ends_at)) = (
        session_reported,
        pace.and_then(|p| p.current_segment_remaining_percent),
        pace.and_then(|p| p.current_segment_ends_at),
    ) {
        let clk = format_clock_hour(ends_at, clock, language);
        if segment >= 0.0 {
            StatTileModel {
                label: text(language, "현재 구간 여유", "Segment left").to_string(),
                value: plan_points(segment, language),
                detail: Some(match language {
                    Language::Ko => format!("{clk}까지 여유"),
                    Language::En => format!("Until {clk}"),
                }),
                tone: StatTone::Ok,
            }
        } else {
            StatTileModel {
                label: text(language, "현재 구간 초과", "Segment over").to_string(),
                value: plan_points(segment.abs(), language),
                detail: Some(text(language, "다음 구간 몫 사용", "From later days").to_string()),
                tone: StatTone::Warn,
            }
        }
    } else {
        pending(text(language, "현재 구간 여유", "Segment left"))
    };

    [variance, segment_stat, at_reset]
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationDayModel {
    pub weekday: String,
    pub allocation_percent: f64,
    pub rounded_percent: i64,
    pub cumulative_percent: f64,
    pub is_past: bool,
    pub is_current: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationBlockModel {
    pub stage: PlanColorStage,
    pub summary: String,
    pub current_range: Option<String>,
    pub used_percent: f64,
    pub planned_percent: f64,
    pub days: Vec<AllocationDayModel>,
    pub overrun_pieces: Vec<OverrunPiece>,
    pub aria_label: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationPendingModel {
    pub heading: String,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BasisBlockModel {
    pub basis_key: Option<String>,
    pub basis_value: Option<String>,
    pub confidence_label: Option<String>,
    pub confidence: ForecastConfidence,
    pub forecast_key: String,
    pub forecast_rate: String,
    pub average_key: String,
    pub average_rate: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineBlockModel {
    pub pending_message: Option<String>,
    pub now_at: f64,
    pub start_label: String,
    pub now_label: String,
    pub reset_label: String,
    pub aria_label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskBlockModel {
    pub tone: MetaTone,
    pub milestones_aria_label: String,
    pub now_key: String,
    pub now_clock: String,
    pub exhaustion_key: String,
    pub exhaustion_clock: String,
    pub reset_key: String,
    pub reset_clock: String,
    pub lead_text: String,
    pub now_at: f64,
    pub exhaustion_at_pct: f64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawerFooterModel {
    pub as_of: String,
    pub session_badge: Option<String>,
    pub session_badge_tooltip: Option<String>,
    pub legend_aria_label: String,
    pub legend_lines: Vec<String>,
    pub weekly_plan_link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneDrawerModel {
    pub window_id: String,
    pub long: bool,
    pub risk: bool,
    pub height: f64,
    pub aria_label: String,
    pub stats: [StatTileModel; 3],
    pub allocation: Option<AllocationBlockModel>,
    pub allocation_pending: Option<AllocationPendingModel>,
    pub basis: BasisBlockModel,
    pub timeline: Option<TimelineBlockModel>,
    pub risk_block: Option<RiskBlockModel>,
    pub footer: DrawerFooterModel,
}

struct DrawerTimelineCalc {
    starts_at: i64,
    resets_at: i64,
    updated_at: i64,
    now_at: f64,
    exhaustion_at: Option<i64>,
    exhaustion_pct: Option<f64>,
}

fn calc_drawer_timeline(
    window: &UsageWindow,
    pace: Option<&PaceWindowView>,
    updated_at: Option<i64>,
) -> Option<DrawerTimelineCalc> {
    let duration_secs = window.window_duration_mins.unwrap_or(0) * 60;
    let resets_at = window.resets_at?;
    let updated_at = updated_at?;
    if duration_secs <= 0 {
        return None;
    }
    let starts_at = resets_at - duration_secs;
    let at = |ts: i64| clamp_percent(((ts - starts_at) as f64 / duration_secs as f64) * 100.0);
    let exhaustion_at = if has_early_exhaustion(pace, Some(resets_at)) {
        pace.and_then(|p| p.projected_exhaustion_at)
            .filter(|&v| v != 0)
    } else {
        None
    };
    Some(DrawerTimelineCalc {
        starts_at,
        resets_at,
        updated_at,
        now_at: at(updated_at),
        exhaustion_at,
        exhaustion_pct: exhaustion_at.map(at),
    })
}

fn used_percent_of(window: &UsageWindow) -> f64 {
    window
        .used_percent
        .unwrap_or_else(|| 100.0 - window.remaining_percent.unwrap_or(100.0))
}

fn format_rate(value: Option<f64>, language: Language) -> String {
    let Some(v) = value else {
        return "—".to_string();
    };
    let formatted = if v < 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.1}")
    };
    match language {
        Language::Ko => format!("{formatted}%p/h"),
        Language::En => format!("{formatted} pp/h"),
    }
}

pub fn lane_drawer_height_for(
    usage: &UsageViewState,
    pace: &PaceViewState,
    window_id: &str,
) -> Option<f64> {
    for provider in &usage.providers {
        if let Some(window) = provider.windows.iter().find(|w| w.id == window_id) {
            if !can_show_details(window) {
                return None;
            }
            let pw = pace_for(pace, window_id);
            let updated_at = provider_updated_at(provider, pace);
            let long = !is_short_window(window);
            let risk = calc_drawer_timeline(window, pw, updated_at)
                .and_then(|t| t.exhaustion_at)
                .is_some();
            return Some(match (long, risk) {
                (true, true) => LANE_DRAWER_HEIGHT_LONG_RISK,
                (true, false) => LANE_DRAWER_HEIGHT_LONG,
                (false, true) => LANE_DRAWER_HEIGHT_SHORT_RISK,
                (false, false) => LANE_DRAWER_HEIGHT_SHORT,
            });
        }
    }
    None
}

pub fn build_lane_drawer(
    usage: &UsageViewState,
    pace: &PaceViewState,
    window_id: &str,
    clock: ClockContext,
    language: Language,
) -> Option<LaneDrawerModel> {
    let (provider, window) = usage
        .providers
        .iter()
        .find_map(|p| p.windows.iter().find(|w| w.id == window_id).map(|w| (p, w)))?;
    if !can_show_details(window) {
        return None;
    }
    let pw = pace_for(pace, window_id);
    let updated_at = provider_updated_at(provider, pace);
    let session_reported = window.freshness == Freshness::SessionReported;
    let timeline_calc = calc_drawer_timeline(window, pw, updated_at);
    let long = !is_short_window(window);
    let risk = timeline_calc
        .as_ref()
        .and_then(|t| t.exhaustion_at)
        .is_some();
    let height = match (long, risk) {
        (true, true) => LANE_DRAWER_HEIGHT_LONG_RISK,
        (true, false) => LANE_DRAWER_HEIGHT_LONG,
        (false, true) => LANE_DRAWER_HEIGHT_SHORT_RISK,
        (false, false) => LANE_DRAWER_HEIGHT_SHORT,
    };
    let label = format!(
        "{} {}",
        provider.provider.display_name(),
        lane_window_label(window, language)
    );
    let aria_label = match language {
        Language::Ko => format!("{label} 자세히"),
        Language::En => format!("{label} details"),
    };

    let stats = card_stats(pw, !long, session_reported, clock, language);

    let (allocation, allocation_pending) = if long {
        let breakdown = pw
            .filter(|p| p.planned_used_percent.is_some())
            .and_then(|p| p.plan_breakdown.as_ref())
            .filter(|b| b.kind == PacePlanBreakdownKind::Weekly);
        if let (Some(pw), Some(breakdown)) = (pw, breakdown) {
            let used_percent = clamp_percent(used_percent_of(window));
            let planned_percent = pw.planned_used_percent.unwrap_or(0.0);
            let delta = pw
                .plan_delta_percent_points
                .unwrap_or(used_percent - planned_percent);
            let stage = plan_color_stage(delta, planned_percent, Some(breakdown));
            let overrun_pieces =
                allocation_overrun_pieces(used_percent, planned_percent, breakdown);
            let current_range = breakdown
                .segments
                .get(breakdown.current_segment_index)
                .map(|seg| format_segment_range(seg.starts_at, seg.ends_at, clock, language));
            let stage_label = plan_color_stage_label(stage, language);
            let summary = match language {
                Language::Ko => format!("누적 사용 · {stage_label}"),
                Language::En => format!("Used · {stage_label}"),
            };
            let days = breakdown
                .segments
                .iter()
                .enumerate()
                .map(|(idx, seg)| AllocationDayModel {
                    weekday: weekday_label(seg.starts_at, clock, language),
                    allocation_percent: seg.allocation_percent,
                    rounded_percent: js_round(seg.allocation_percent),
                    cumulative_percent: seg.cumulative_percent,
                    is_past: idx < breakdown.current_segment_index,
                    is_current: idx == breakdown.current_segment_index,
                })
                .collect();
            let alloc_aria = match language {
                Language::Ko => format!(
                    "요일별 누적 사용 배분. {}% 사용, 계획선 {}%, {stage_label}",
                    js_round(used_percent),
                    js_round(planned_percent)
                ),
                Language::En => format!(
                    "Cumulative daily usage allocation. {}% used, plan line {}%, {stage_label}",
                    js_round(used_percent),
                    js_round(planned_percent)
                ),
            };
            (
                Some(AllocationBlockModel {
                    stage,
                    summary,
                    current_range,
                    used_percent,
                    planned_percent,
                    days,
                    overrun_pieces,
                    aria_label: alloc_aria,
                }),
                None,
            )
        } else {
            (
                None,
                Some(AllocationPendingModel {
                    heading: text(language, "요일별 배분", "Allocation by day").to_string(),
                    message: text(language, "주간 계획 정보 대기 중", "Waiting for plan data")
                        .to_string(),
                }),
            )
        }
    } else {
        (None, None)
    };

    // Rates
    let duration_hours = window.window_duration_mins.unwrap_or(0) as f64 / 60.0;
    let used = used_percent_of(window);
    let elapsed_hours = match (window.resets_at, updated_at) {
        (Some(resets_at), Some(upd)) if duration_hours > 0.0 => {
            Some((duration_hours - (resets_at - upd) as f64 / 3600.0).max(0.0))
        }
        _ => None,
    };
    let average = elapsed_hours.filter(|&h| h > 0.05).map(|h| used / h);
    let forecast = match (
        pw.and_then(|p| p.projected_end_percent),
        window.resets_at,
        updated_at,
    ) {
        (Some(end_pct), Some(resets_at), Some(upd)) if resets_at > upd => {
            Some(((end_pct - used) / ((resets_at - upd) as f64 / 3600.0)).max(0.0))
        }
        _ => None,
    };

    let basis = BasisBlockModel {
        basis_key: long.then(|| text(language, "예측 기준", "Basis").to_string()),
        basis_value: long.then(|| {
            if session_reported {
                session_reported_label(language).to_string()
            } else {
                match pw.map(|p| p.forecast_basis) {
                    Some(ForecastBasis::Recent) => {
                        let dur =
                            format_observed_duration(pw.and_then(|p| p.observed_seconds), language);
                        match language {
                            Language::Ko => format!("최근 {dur} 관측"),
                            Language::En => format!("Last {dur} observed"),
                        }
                    }
                    Some(ForecastBasis::PeriodAverage) => {
                        text(language, "누적 평균", "Period average").to_string()
                    }
                    _ => text(language, "근거 없음", "No basis yet").to_string(),
                }
            }
        }),
        confidence_label: long.then(|| confidence_label(pw, language).to_string()),
        confidence: pw
            .map(|p| p.forecast_confidence)
            .unwrap_or(ForecastConfidence::Unavailable),
        forecast_key: text(language, "예측", "Forecast").to_string(),
        forecast_rate: if session_reported {
            "—".to_string()
        } else {
            format_rate(forecast, language)
        },
        average_key: text(language, "누적 평균", "Average").to_string(),
        average_rate: format_rate(average, language),
    };

    let (timeline, risk_block) = match timeline_calc {
        Some(t) if t.exhaustion_at.is_some() => {
            let ex_at = t.exhaustion_at.unwrap();
            let tone = if pace_display_status(pw, window.resets_at) == PaceDisplayStatus::EarlyRisk
            {
                MetaTone::Warn
            } else {
                MetaTone::Danger
            };
            let fmt_clk = |ts: i64| {
                if is_short_window(window) {
                    format_risk_short_clock(ts, clock, language)
                } else {
                    format_weekday_time(ts, clock, language)
                }
            };
            let lead = format_lead_duration(t.resets_at - ex_at, language);
            let rb = RiskBlockModel {
                tone,
                milestones_aria_label: text(
                    language,
                    "현재, 소진 예상, 리셋 시각",
                    "Now, expected run-out and reset",
                )
                .to_string(),
                now_key: text(language, "현재", "Now").to_string(),
                now_clock: fmt_clk(t.updated_at),
                exhaustion_key: text(language, "소진 예상", "Runs out").to_string(),
                exhaustion_clock: fmt_clk(ex_at),
                reset_key: text(language, "리셋", "Reset").to_string(),
                reset_clock: fmt_clk(t.resets_at),
                lead_text: match language {
                    Language::Ko => format!("리셋보다 {lead} 일찍 소진"),
                    Language::En => format!("Runs out {lead} before reset"),
                },
                now_at: t.now_at,
                exhaustion_at_pct: t.exhaustion_pct.unwrap_or(t.now_at),
            };
            (None, Some(rb))
        }
        Some(t) => {
            let fmt_clk = |ts: i64| {
                if is_short_window(window) {
                    format_clock_hour(ts, clock, language)
                } else {
                    format_weekday_time(ts, clock, language)
                }
            };
            let start_str = fmt_clk(t.starts_at);
            let reset_str = fmt_clk(t.resets_at);
            let now_pct = js_round(t.now_at);
            let tb = TimelineBlockModel {
                pending_message: None,
                now_at: t.now_at,
                start_label: start_str.clone(),
                now_label: match language {
                    Language::Ko => format!("지금 {now_pct}%"),
                    Language::En => format!("Now {now_pct}%"),
                },
                reset_label: match language {
                    Language::Ko => format!("{reset_str} 리셋"),
                    Language::En => format!("Reset {reset_str}"),
                },
                aria_label: match language {
                    Language::Ko => {
                        format!("{start_str} 시작, 지금 {now_pct}% 지점, {reset_str} 리셋")
                    }
                    Language::En => {
                        format!("Started {start_str}, now {now_pct}% through, resets {reset_str}")
                    }
                },
            };
            (Some(tb), None)
        }
        None => {
            let msg = text(language, "리셋 시각 대기 중", "Waiting for reset time").to_string();
            (
                Some(TimelineBlockModel {
                    pending_message: Some(msg),
                    now_at: 0.0,
                    start_label: String::new(),
                    now_label: String::new(),
                    reset_label: String::new(),
                    aria_label: String::new(),
                }),
                None,
            )
        }
    };

    let footer = DrawerFooterModel {
        as_of: match updated_at {
            None => text(language, "갱신 대기 중", "Waiting for data").to_string(),
            Some(ts) => {
                let clk = format_clock_hour(ts, clock, language);
                match language {
                    Language::Ko => format!("{clk} 기준"),
                    Language::En => format!("As of {clk}"),
                }
            }
        },
        session_badge: session_reported.then(|| session_reported_label(language).to_string()),
        session_badge_tooltip: session_reported.then(|| {
            text(
                language,
                "Claude Code 상태줄이 보고한 값이라 예측하지 않습니다.",
                "Reported by the Claude Code status line, so no forecast is made.",
            )
            .to_string()
        }),
        legend_aria_label: text(language, "게이지 읽는 법", "How to read the gauge").to_string(),
        legend_lines: vec![
            text(
                language,
                "게이지: 왼쪽 0% → 오른쪽 100% (남은 비율)",
                "Gauge: 0% left → 100% right (remaining)",
            )
            .to_string(),
            text(language, "초록: 리셋 때 남을 몫", "Green: left at reset").to_string(),
            text(
                language,
                "빗금: 현재 속도의 예상 소모",
                "Hatched: projected use at this pace",
            )
            .to_string(),
            text(
                language,
                "주황: 계획보다 당겨 쓴 폭",
                "Orange: borrowed ahead of plan",
            )
            .to_string(),
            text(
                language,
                "세로선: 지금 계획상 위치",
                "Tick: where the plan is right now",
            )
            .to_string(),
        ],
        weekly_plan_link: long
            .then(|| text(language, "주간 계획 설정 ↗", "Weekly plan ↗").to_string()),
    };

    Some(LaneDrawerModel {
        window_id: window.id.clone(),
        long,
        risk,
        height,
        aria_label,
        stats,
        allocation,
        allocation_pending,
        basis,
        timeline,
        risk_block,
        footer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::project_overlay_layout;
    use serde::Deserialize;
    use serde_json::Value;
    use std::path::PathBuf;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ContractFixtureFile {
        now_ms: i64,
        date_samples: Vec<i64>,
        group_labels: Vec<[String; 2]>,
        scenarios: Vec<ContractScenario>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ContractScenario {
        id: String,
        saved_display_providers: Vec<ProviderId>,
        providers: Vec<ProviderUsageState>,
        pace: PaceViewState,
        #[serde(default)]
        drawer_window_ids: Vec<String>,
        #[serde(default)]
        configured_cli_providers: Vec<ProviderId>,
    }

    fn fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("test-fixtures")
    }

    #[test]
    fn matches_typescript_contract_golden() {
        let dir = fixture_dir();
        let fixture_str = std::fs::read_to_string(dir.join("overlay-contract-fixture.json"))
            .expect("read overlay-contract-fixture.json");
        let golden_str = std::fs::read_to_string(dir.join("overlay-contract-golden.json"))
            .expect("read overlay-contract-golden.json");

        let fixture: ContractFixtureFile =
            serde_json::from_str(&fixture_str).expect("parse fixture json");
        for [label, expected] in &fixture.group_labels {
            assert_eq!(short_group_label(label), *expected, "label {label:?}");
        }
        let golden: Value = serde_json::from_str(&golden_str).expect("parse golden json");
        let clock = ClockContext::fixed(fixture.now_ms, 0);

        let mut produced = serde_json::Map::new();
        for language in [Language::Ko, Language::En] {
            let lang_key = match language {
                Language::Ko => "ko",
                Language::En => "en",
            };

            let date_checks: Vec<Value> = fixture
                .date_samples
                .iter()
                .map(|&ts| {
                    serde_json::json!({
                        "ts": ts,
                        "clockHour": format_clock_hour(ts, clock, language),
                        "weekdayTime": format_weekday_time(ts, clock, language),
                        "weekday": weekday_label(ts, clock, language),
                        "resetTime": format_reset_time(Some(ts), clock, language),
                        "riskShortClock": format_risk_short_clock(ts, clock, language),
                    })
                })
                .collect();

            let mut scenario_map = serde_json::Map::new();
            for scenario in &fixture.scenarios {
                let layout =
                    project_overlay_layout(&scenario.providers, &scenario.saved_display_providers);
                let usage = UsageViewState {
                    revision: 1,
                    providers: scenario.providers.clone(),
                    layout,
                };
                let mut ui_ctx = HashMap::new();
                for &p in &scenario.configured_cli_providers {
                    ui_ctx.insert(
                        p,
                        ProviderUiContext {
                            configured_cli_path: Some("/usr/local/bin/custom-cli".to_string()),
                            ..ProviderUiContext::default()
                        },
                    );
                }

                let small = build_small_overlay(&usage, &scenario.pace, &ui_ctx, clock, language);
                let middle = build_middle_overlay(&usage, &scenario.pace, &ui_ctx, clock, language);
                let large = build_large_overlay(
                    &usage,
                    &scenario.pace,
                    &scenario.saved_display_providers,
                    &ui_ctx,
                    clock,
                    language,
                );
                let mut drawers = serde_json::Map::new();
                for wid in &scenario.drawer_window_ids {
                    if let Some(d) = build_lane_drawer(&usage, &scenario.pace, wid, clock, language)
                    {
                        drawers.insert(wid.clone(), serde_json::to_value(d).unwrap());
                    }
                }
                scenario_map.insert(
                    scenario.id.clone(),
                    serde_json::json!({
                        "small": small,
                        "middle": middle,
                        "large": large,
                        "drawers": drawers,
                    }),
                );
            }

            produced.insert(
                lang_key.to_string(),
                serde_json::json!({
                    "dates": date_checks,
                    "scenarios": scenario_map,
                }),
            );
        }

        let produced_value = Value::Object(produced);
        if std::env::var_os("QUOTAPACER_UPDATE_CONTRACT_GOLDEN").is_some() {
            let pretty = serde_json::to_string_pretty(&produced_value).unwrap() + "\n";
            std::fs::write(dir.join("overlay-contract-golden.json"), pretty).unwrap();
            return;
        }
        if produced_value != golden {
            // Find first diverging path for crisp diagnostics.
            fn find_diff(path: &str, a: &Value, b: &Value) -> Option<String> {
                match (a, b) {
                    (Value::Object(ma), Value::Object(mb)) => {
                        for (k, va) in ma {
                            let child = format!("{path}.{k}");
                            match mb.get(k) {
                                Some(vb) => {
                                    if let Some(d) = find_diff(&child, va, vb) {
                                        return Some(d);
                                    }
                                }
                                None => return Some(format!("missing key in golden: {child}")),
                            }
                        }
                        for k in mb.keys() {
                            if !ma.contains_key(k) {
                                return Some(format!("missing key in rust: {path}.{k}"));
                            }
                        }
                        None
                    }
                    (Value::Array(aa), Value::Array(ab)) => {
                        if aa.len() != ab.len() {
                            return Some(format!(
                                "array len mismatch at {path}: rust={} golden={}",
                                aa.len(),
                                ab.len()
                            ));
                        }
                        for (i, (va, vb)) in aa.iter().zip(ab.iter()).enumerate() {
                            if let Some(d) = find_diff(&format!("{path}[{i}]"), va, vb) {
                                return Some(d);
                            }
                        }
                        None
                    }
                    (Value::Number(na), Value::Number(nb)) => {
                        let fa = na.as_f64().unwrap_or(f64::NAN);
                        let fb = nb.as_f64().unwrap_or(f64::NAN);
                        if (fa - fb).abs() > 1e-9 {
                            Some(format!("number mismatch at {path}: rust={na} golden={nb}"))
                        } else {
                            None
                        }
                    }
                    _ => {
                        if a != b {
                            Some(format!(
                                "value mismatch at {path}:\n  rust:   {a}\n  golden: {b}"
                            ))
                        } else {
                            None
                        }
                    }
                }
            }
            if let Some(diff) = find_diff("$", &produced_value, &golden) {
                panic!("Rust overlay_model diverged from TS golden:\n{diff}");
            }
        }
    }
}
