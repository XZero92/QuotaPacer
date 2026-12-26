use crate::settings::{write_file_atomically, Language, PaceSettings, SettingsStore};
use crate::usage::{
    namespaced_window_id, ConnectionState, Freshness, ProviderId, ProviderUsageState, ScopeKind,
    UsageViewState, UsageWindow, UsageWindowRole,
};
use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;

const PACE_HISTORY_SCHEMA_VERSION: u32 = 2;

const SAMPLE_INTERVAL_SECONDS: i64 = 5 * 60;
const HISTORY_RETENTION_SECONDS: i64 = 25 * 60 * 60;
const RECENT_LOOKBACK_SECONDS: i64 = 24 * 60 * 60;
const MIN_RECENT_OBSERVATION_SECONDS: i64 = 6 * 60 * 60;
const MIN_INITIAL_PERIOD_USED_PERCENT: f64 = 2.0;
const MIN_CONFIDENT_PERIOD_USED_PERCENT: f64 = 5.0;
const WINDOW_RESET_TOLERANCE_SECONDS: i64 = 5 * 60;
const ALERT_CONFIRMATION_INTERVAL_SECONDS: i64 = 60;
const DAY_SECONDS: i64 = 24 * 60 * 60;
const SHORT_PROVISIONAL_MIN_SECONDS: i64 = 5 * 60;
const SHORT_PROVISIONAL_MAX_SECONDS: i64 = 15 * 60;
const SHORT_CONFIRMED_MIN_SECONDS: i64 = 10 * 60;
const SHORT_CONFIRMED_MAX_SECONDS: i64 = 30 * 60;
const SHORT_MIN_USED_DELTA_PERCENT: f64 = 2.0;
const WEEK_MINUTES: i64 = 7 * 24 * 60;
pub(crate) const PLAN_GRACE_PERCENT_POINTS: f64 = 1.0;

pub(crate) fn plan_points(value: f64, language: Language) -> String {
    let amount = (value * 10.0).round() / 10.0;
    match language {
        Language::Ko => format!("{amount}%p"),
        Language::En => format!("{amount} pp"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum ForecastBasis {
    Recent,
    PeriodAverage,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum ForecastConfidence {
    Collecting,
    Provisional,
    Confirmed,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum PaceStatus {
    Safe,
    PlanExceeded,
    ExhaustionRisk,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum PacePlanBreakdownKind {
    Weekly,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct PacePlanSegmentView {
    pub starts_at: i64,
    pub ends_at: i64,
    pub allocation_percent: f64,
    pub cumulative_percent: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct PacePlanBreakdownView {
    pub kind: PacePlanBreakdownKind,
    pub current_segment_index: usize,
    pub segments: Vec<PacePlanSegmentView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct PaceWindowView {
    pub window_id: String,
    pub forecast_basis: ForecastBasis,
    pub forecast_confidence: ForecastConfidence,
    pub observed_seconds: Option<i64>,
    pub recent_used_percent_points: Option<f64>,
    pub projected_exhaustion_at: Option<i64>,
    pub projected_end_percent: Option<f64>,
    pub planned_used_percent: Option<f64>,
    pub plan_delta_percent_points: Option<f64>,
    pub plan_breakdown: Option<PacePlanBreakdownView>,
    /// Remaining percent expected at reset if the current pace holds (0 when the
    /// window is projected to run out first). Drives the solid "safe" part of the
    /// unified pace gauge.
    pub projected_remaining_at_reset: Option<f64>,
    /// Cumulative plan at the end of the current 24h segment minus current usage.
    /// Positive: headroom left in this segment. Negative: borrowed from later segments.
    pub current_segment_remaining_percent: Option<f64>,
    /// Unix timestamp at which the current 24h plan segment ends.
    pub current_segment_ends_at: Option<i64>,
    pub status: PaceStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct PaceViewState {
    pub windows: Vec<PaceWindowView>,
    pub updated_at_by_provider: HashMap<ProviderId, i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PaceSample {
    window_id: String,
    resets_at: i64,
    recorded_at: i64,
    used_percent: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct AlertRecord {
    window_id: String,
    resets_at: i64,
    plan_notified: bool,
    exhaustion_notified: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PaceHistoryFile {
    schema_version: u32,
    samples: Vec<PaceSample>,
    alerts: Vec<AlertRecord>,
}

impl Default for PaceHistoryFile {
    fn default() -> Self {
        Self {
            schema_version: PACE_HISTORY_SCHEMA_VERSION,
            samples: Vec::new(),
            alerts: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPaceHistoryFile {
    schema_version: Option<u32>,
    #[serde(default)]
    samples: Vec<PaceSample>,
    #[serde(default)]
    alerts: Vec<AlertRecord>,
}

fn parse_and_migrate_history(contents: &str) -> Result<(PaceHistoryFile, bool), serde_json::Error> {
    let raw: RawPaceHistoryFile = serde_json::from_str(contents)?;
    let version = raw.schema_version.unwrap_or(1);
    let mut samples = raw.samples;
    let mut alerts = raw.alerts;
    let migrated = if version < PACE_HISTORY_SCHEMA_VERSION {
        for sample in &mut samples {
            sample.window_id = namespaced_window_id(ProviderId::Codex, &sample.window_id);
        }
        for alert in &mut alerts {
            alert.window_id = namespaced_window_id(ProviderId::Codex, &alert.window_id);
        }
        true
    } else {
        false
    };
    Ok((
        PaceHistoryFile {
            schema_version: PACE_HISTORY_SCHEMA_VERSION,
            samples,
            alerts,
        },
        migrated,
    ))
}

fn load_and_migrate_history(path: &Path) -> PaceHistoryFile {
    let Some((history, migrated)) = fs::read_to_string(path)
        .ok()
        .and_then(|contents| parse_and_migrate_history(&contents).ok())
    else {
        return PaceHistoryFile::default();
    };
    if migrated {
        let _ = save_history_to_path(path, &history);
    }
    history
}

fn save_history_to_path(path: &Path, history: &PaceHistoryFile) -> Result<(), String> {
    let contents = serde_json::to_string_pretty(history)
        .map_err(|error| format!("페이스 이력을 직렬화할 수 없습니다: {error}"))?;
    write_file_atomically(path, contents.as_bytes())
        .map_err(|error| format!("페이스 이력을 저장할 수 없습니다: {error}"))
}

#[derive(Clone, Debug)]
struct AlertConfirmationState {
    representative_resets_at: i64,
    plan_pending_since: Option<i64>,
    exhaustion_pending_since: Option<i64>,
}

#[derive(Default)]
struct PaceRuntime {
    history: PaceHistoryFile,
    view: PaceViewState,
    alert_confirmations: HashMap<String, AlertConfirmationState>,
}

#[derive(Clone)]
pub struct PaceService {
    runtime: Arc<Mutex<PaceRuntime>>,
    history_path: PathBuf,
    settings: SettingsStore,
    app: AppHandle,
}

struct NotificationRequest {
    title: String,
    body: String,
}

impl PaceService {
    pub fn new(app: AppHandle, settings: SettingsStore, history_path: PathBuf) -> PaceService {
        let history = load_and_migrate_history(&history_path);
        PaceService {
            runtime: Arc::new(Mutex::new(PaceRuntime {
                history,
                ..PaceRuntime::default()
            })),
            history_path,
            settings,
            app,
        }
    }

    pub fn state(&self) -> PaceViewState {
        self.runtime
            .lock()
            .map(|runtime| runtime.view.clone())
            .unwrap_or_default()
    }

    pub fn process_provider(&self, usage: &UsageViewState, provider_id: ProviderId) {
        let Some(provider) = usage.provider(provider_id) else {
            return;
        };
        if !provider.enabled
            || !matches!(
                provider.connection,
                ConnectionState::Ready | ConnectionState::NoLimits
            )
        {
            return;
        }
        let settings = self.settings.pace_settings();
        let notifications_enabled = self.settings.provider(provider_id).notifications_enabled;
        let Some(as_of) = provider.last_successful_at else {
            return;
        };

        let (view, notifications) = {
            let Ok(mut runtime) = self.runtime.lock() else {
                return;
            };
            let mut history_changed = prune_history(&mut runtime.history, as_of);
            history_changed |= coalesce_alert_records(&mut runtime.history);
            history_changed |= record_provider_samples(&mut runtime.history, provider, as_of);
            let view = calculate_state(usage, &settings, &runtime.history.samples);
            let notifications = advance_alerts_with_language(
                &mut runtime,
                provider,
                &view,
                notifications_enabled,
                self.settings.language(),
            );
            runtime.view = view.clone();
            if history_changed || !notifications.is_empty() {
                let _ = self.save_history(&runtime.history);
            }
            (view, notifications)
        };

        crate::notify_native_pace_changed(&self.app);
        let _ = self.app.emit("pace://state-changed", view);
        for notification in notifications {
            if let Err(error) = self
                .app
                .notification()
                .builder()
                .title(notification.title)
                .body(notification.body)
                .show()
            {
                eprintln!("[QuotaPacer] Notification request failed: {error}");
            }
        }
    }

    pub fn recompute(&self, usage: &UsageViewState) {
        let settings = self.settings.pace_settings();
        self.recompute_with_settings(usage, &settings);
    }

    pub fn settings_changed(
        &self,
        previous: &PaceSettings,
        next: &PaceSettings,
        changed_notification_providers: &[ProviderId],
        usage: &UsageViewState,
    ) {
        if let Ok(mut runtime) = self.runtime.lock() {
            reset_confirmations_for_settings_change(
                &mut runtime,
                previous,
                next,
                changed_notification_providers,
            );
        }
        self.recompute_with_settings(usage, next);
    }

    fn recompute_with_settings(&self, usage: &UsageViewState, settings: &PaceSettings) {
        let view = {
            let Ok(mut runtime) = self.runtime.lock() else {
                return;
            };
            let view = calculate_state(usage, settings, &runtime.history.samples);
            runtime.view = view.clone();
            view
        };
        crate::notify_native_pace_changed(&self.app);
        let _ = self.app.emit("pace://state-changed", view);
    }

    pub fn clear_history(&self, usage: &UsageViewState) -> Result<(), String> {
        {
            let mut runtime = self
                .runtime
                .lock()
                .map_err(|_| "페이스 이력을 잠글 수 없습니다.".to_string())?;
            runtime.history = PaceHistoryFile::default();
            runtime.alert_confirmations.clear();
            self.save_history(&runtime.history)?;
        }
        self.recompute(usage);
        Ok(())
    }

    fn save_history(&self, history: &PaceHistoryFile) -> Result<(), String> {
        save_history_to_path(&self.history_path, history)
    }
}

fn reset_confirmations_for_settings_change(
    runtime: &mut PaceRuntime,
    previous: &PaceSettings,
    next: &PaceSettings,
    changed_notification_providers: &[ProviderId],
) {
    if previous.weekday_weights != next.weekday_weights {
        for confirmation in runtime.alert_confirmations.values_mut() {
            confirmation.plan_pending_since = None;
        }
    }
    for &provider in changed_notification_providers {
        clear_provider_confirmations(runtime, provider);
    }
}

fn clear_provider_confirmations(runtime: &mut PaceRuntime, provider: ProviderId) {
    let prefix = format!("{}/", provider.as_str());
    runtime
        .alert_confirmations
        .retain(|window_id, _| !window_id.starts_with(&prefix));
}

fn prune_history(history: &mut PaceHistoryFile, as_of: i64) -> bool {
    let before_samples = history.samples.len();
    let before_alerts = history.alerts.len();
    let cutoff = as_of - HISTORY_RETENTION_SECONDS;
    history
        .samples
        .retain(|sample| sample.recorded_at >= cutoff && sample.recorded_at <= as_of);
    history.alerts.retain(|alert| alert.resets_at >= cutoff);
    before_samples != history.samples.len() || before_alerts != history.alerts.len()
}

fn same_window_generation(
    left_window_id: &str,
    left_resets_at: i64,
    right_window_id: &str,
    right_resets_at: i64,
) -> bool {
    left_window_id == right_window_id
        && left_resets_at.abs_diff(right_resets_at) <= WINDOW_RESET_TOLERANCE_SECONDS as u64
}

fn coalesce_alert_records(history: &mut PaceHistoryFile) -> bool {
    let before = history.alerts.len();
    let mut merged: Vec<AlertRecord> = Vec::with_capacity(before);
    for alert in history.alerts.drain(..) {
        if let Some(existing) = merged.iter_mut().find(|existing| {
            same_window_generation(
                &existing.window_id,
                existing.resets_at,
                &alert.window_id,
                alert.resets_at,
            )
        }) {
            existing.plan_notified |= alert.plan_notified;
            existing.exhaustion_notified |= alert.exhaustion_notified;
        } else {
            merged.push(alert);
        }
    }
    history.alerts = merged;
    history.alerts.len() != before
}

fn is_fallback_reserve(window: &UsageWindow) -> bool {
    window.role == UsageWindowRole::FallbackReserve
}

fn valid_used_percent(value: Option<f64>) -> Option<f64> {
    value.filter(|percent| percent.is_finite() && (0.0..=100.0).contains(percent))
}

fn record_provider_samples(
    history: &mut PaceHistoryFile,
    provider: &ProviderUsageState,
    as_of: i64,
) -> bool {
    let mut changed = false;
    for window in &provider.windows {
        if is_fallback_reserve(window) || window.freshness == Freshness::Stale {
            continue;
        }
        let Some(used_percent) = valid_used_percent(window.used_percent) else {
            continue;
        };
        let Some(resets_at) = window.resets_at else {
            continue;
        };
        let recorded_at = window.observed_at.unwrap_or(as_of);
        let last_sample = history
            .samples
            .iter()
            .filter(|sample| {
                same_window_generation(&sample.window_id, sample.resets_at, &window.id, resets_at)
            })
            .max_by_key(|sample| sample.recorded_at);
        if window.freshness == Freshness::SessionReported
            && last_sample
                .is_some_and(|previous| (used_percent - previous.used_percent).abs() <= 1e-6)
        {
            continue;
        }
        if last_sample
            .map(|previous| recorded_at - previous.recorded_at < SAMPLE_INTERVAL_SECONDS)
            .unwrap_or(false)
        {
            continue;
        }
        history.samples.push(PaceSample {
            window_id: window.id.clone(),
            resets_at,
            recorded_at,
            used_percent,
        });
        changed = true;
    }
    changed
}

fn calculate_state(
    usage: &UsageViewState,
    settings: &PaceSettings,
    samples: &[PaceSample],
) -> PaceViewState {
    let mut windows = Vec::new();
    let mut updated_at_by_provider = HashMap::new();
    for provider in usage.providers.iter().filter(|provider| provider.enabled) {
        let Some(as_of) = provider.last_successful_at else {
            continue;
        };
        updated_at_by_provider.insert(provider.provider, as_of);
        for window in provider
            .windows
            .iter()
            .filter(|window| !is_fallback_reserve(window))
        {
            let window_as_of = window.observed_at.unwrap_or(as_of);
            windows.push(calculate_window(
                window,
                window_as_of,
                settings,
                samples,
                None,
            ));
        }
    }
    PaceViewState {
        windows,
        updated_at_by_provider,
    }
}

fn calculate_window(
    window: &UsageWindow,
    as_of: i64,
    settings: &PaceSettings,
    samples: &[PaceSample],
    start_weekday_override: Option<usize>,
) -> PaceWindowView {
    let Some(used_percent) = valid_used_percent(window.used_percent) else {
        return PaceWindowView {
            window_id: window.id.clone(),
            ..PaceWindowView::default()
        };
    };
    let short_window = is_short_window(window);
    let plan = planned_used_percent(window, as_of, settings, start_weekday_override);
    let plan_breakdown = weekly_plan_breakdown(window, as_of, settings, start_weekday_override);
    // §7: statusLine-only (SessionReported) windows cannot distinguish re-sent payloads from
    // idle periods, so confirmed exhaustion forecasts are withheld.
    let forecast = if window.freshness == Freshness::SessionReported {
        Forecast::default()
    } else if short_window {
        short_window_forecast(window, as_of, used_percent, samples).unwrap_or_default()
    } else {
        recent_forecast(window, as_of, used_percent, samples)
            .or_else(|| period_average_forecast(window, as_of, used_percent))
            .unwrap_or_default()
    };
    let plan_delta = plan.map(|planned| used_percent - planned);
    let exhaustion_risk = (!short_window || forecast.confidence == ForecastConfidence::Confirmed)
        && forecast
            .projected_exhaustion_at
            .zip(window.resets_at)
            .map(|(exhaustion_at, resets_at)| exhaustion_at < resets_at)
            .unwrap_or(false);
    let plan_exceeded = plan_delta
        .map(|delta| delta > PLAN_GRACE_PERCENT_POINTS)
        .unwrap_or(false);
    let status = if exhaustion_risk {
        PaceStatus::ExhaustionRisk
    } else if plan_exceeded {
        PaceStatus::PlanExceeded
    } else if (!short_window || forecast.confidence == ForecastConfidence::Confirmed)
        && matches!(
            forecast.confidence,
            ForecastConfidence::Provisional | ForecastConfidence::Confirmed
        )
    {
        PaceStatus::Safe
    } else {
        PaceStatus::Unavailable
    };

    let projected_remaining_at_reset = projected_remaining_at_reset(
        used_percent,
        forecast.projected_exhaustion_at,
        forecast.projected_end_percent,
    );
    let current_segment = current_plan_segment(window, as_of, plan_breakdown.as_ref());
    PaceWindowView {
        window_id: window.id.clone(),
        forecast_basis: forecast.basis,
        forecast_confidence: forecast.confidence,
        observed_seconds: forecast.observed_seconds,
        recent_used_percent_points: forecast.recent_used_percent_points,
        projected_exhaustion_at: forecast.projected_exhaustion_at,
        projected_end_percent: forecast.projected_end_percent,
        planned_used_percent: plan,
        plan_delta_percent_points: plan_delta,
        plan_breakdown,
        projected_remaining_at_reset,
        current_segment_remaining_percent: current_segment
            .map(|(cumulative_plan, _)| cumulative_plan - used_percent),
        current_segment_ends_at: current_segment.map(|(_, ends_at)| ends_at),
        status,
    }
}

fn projected_remaining_at_reset(
    used_percent: f64,
    projected_exhaustion_at: Option<i64>,
    projected_end_percent: Option<f64>,
) -> Option<f64> {
    let current_remaining = (100.0 - used_percent).clamp(0.0, 100.0);
    if projected_exhaustion_at.is_some() {
        return Some(0.0);
    }
    projected_end_percent
        .filter(|percent| percent.is_finite())
        .map(|percent| (100.0 - percent).clamp(0.0, current_remaining))
}

/// Returns `(cumulative plan % at the segment end, segment end timestamp)` for the
/// reset-aligned 24h segment containing `as_of`. Weekly windows use the weekday
/// allocation; other windows of a day or longer use an even (linear) plan.
fn current_plan_segment(
    window: &UsageWindow,
    as_of: i64,
    breakdown: Option<&PacePlanBreakdownView>,
) -> Option<(f64, i64)> {
    let duration_seconds = window.window_duration_mins?.checked_mul(60)?;
    if duration_seconds < DAY_SECONDS {
        return None;
    }
    let resets_at = window.resets_at?;
    let starts_at = resets_at - duration_seconds;
    if as_of < starts_at || as_of >= resets_at {
        return None;
    }
    if let Some(segment) =
        breakdown.and_then(|breakdown| breakdown.segments.get(breakdown.current_segment_index))
    {
        return Some((segment.cumulative_percent, segment.ends_at.min(resets_at)));
    }
    let index = (as_of - starts_at) / DAY_SECONDS;
    let ends_at = (starts_at + (index + 1) * DAY_SECONDS).min(resets_at);
    let cumulative =
        ((ends_at - starts_at) as f64 / duration_seconds as f64 * 100.0).clamp(0.0, 100.0);
    Some((cumulative, ends_at))
}

#[derive(Default)]
struct Forecast {
    basis: ForecastBasis,
    confidence: ForecastConfidence,
    observed_seconds: Option<i64>,
    recent_used_percent_points: Option<f64>,
    projected_exhaustion_at: Option<i64>,
    projected_end_percent: Option<f64>,
}

fn is_short_window(window: &UsageWindow) -> bool {
    window
        .window_duration_mins
        .and_then(|minutes| minutes.checked_mul(60))
        .is_some_and(|seconds| seconds > 0 && seconds < DAY_SECONDS)
}

fn short_observation_thresholds(duration_seconds: i64) -> (i64, i64) {
    let provisional =
        (duration_seconds / 20).clamp(SHORT_PROVISIONAL_MIN_SECONDS, SHORT_PROVISIONAL_MAX_SECONDS);
    let confirmed =
        (duration_seconds / 10).clamp(SHORT_CONFIRMED_MIN_SECONDS, SHORT_CONFIRMED_MAX_SECONDS);
    (provisional, confirmed)
}

fn short_window_forecast(
    window: &UsageWindow,
    as_of: i64,
    used_percent: f64,
    samples: &[PaceSample],
) -> Option<Forecast> {
    let duration_seconds = window.window_duration_mins?.checked_mul(60)?;
    if duration_seconds <= 0 || duration_seconds >= DAY_SECONDS {
        return None;
    }
    let resets_at = window.resets_at?;
    let mut matching = samples
        .iter()
        .filter(|sample| {
            same_window_generation(&sample.window_id, sample.resets_at, &window.id, resets_at)
                && sample.recorded_at <= as_of
        })
        .collect::<Vec<_>>();
    matching.sort_by_key(|sample| sample.recorded_at);

    let (provisional_seconds, confirmed_seconds) = short_observation_thresholds(duration_seconds);
    if let Some(forecast) = short_forecast_at_confidence(
        &matching,
        as_of,
        used_percent,
        resets_at,
        confirmed_seconds,
        3,
        ForecastConfidence::Confirmed,
    ) {
        return Some(forecast);
    }
    if let Some(forecast) = short_forecast_at_confidence(
        &matching,
        as_of,
        used_percent,
        resets_at,
        provisional_seconds,
        2,
        ForecastConfidence::Provisional,
    ) {
        return Some(forecast);
    }

    Some(Forecast {
        confidence: ForecastConfidence::Collecting,
        observed_seconds: matching
            .first()
            .map(|sample| (as_of - sample.recorded_at).max(0)),
        ..Forecast::default()
    })
}

fn short_forecast_at_confidence(
    samples: &[&PaceSample],
    as_of: i64,
    used_percent: f64,
    resets_at: i64,
    minimum_observed_seconds: i64,
    minimum_sample_count: usize,
    confidence: ForecastConfidence,
) -> Option<Forecast> {
    let baseline = samples
        .iter()
        .rev()
        .find(|sample| as_of - sample.recorded_at >= minimum_observed_seconds)?;
    let sample_count = samples
        .iter()
        .filter(|sample| sample.recorded_at >= baseline.recorded_at)
        .count()
        + usize::from(!samples.iter().any(|sample| sample.recorded_at == as_of));
    if sample_count < minimum_sample_count {
        return None;
    }
    let observed_seconds = as_of - baseline.recorded_at;
    if observed_seconds <= 0 {
        return None;
    }
    if !baseline.used_percent.is_finite() {
        return None;
    }
    let used_delta = used_percent - baseline.used_percent;
    if used_delta < 0.0 {
        return None;
    }
    if used_delta < SHORT_MIN_USED_DELTA_PERCENT {
        return (confidence == ForecastConfidence::Confirmed).then_some(Forecast {
            basis: ForecastBasis::Recent,
            confidence,
            observed_seconds: Some(observed_seconds),
            recent_used_percent_points: Some(used_delta),
            ..Forecast::default()
        });
    }
    let mut forecast = project_forecast(
        ForecastBasis::Recent,
        confidence,
        used_percent,
        used_delta / observed_seconds as f64,
        as_of,
        resets_at,
        observed_seconds,
    );
    forecast.recent_used_percent_points = Some(used_delta);
    Some(forecast)
}

fn recent_forecast(
    window: &UsageWindow,
    as_of: i64,
    used_percent: f64,
    samples: &[PaceSample],
) -> Option<Forecast> {
    let duration_seconds = window.window_duration_mins?.checked_mul(60)?;
    if duration_seconds < DAY_SECONDS {
        return None;
    }
    let resets_at = window.resets_at?;
    let cutoff = as_of - RECENT_LOOKBACK_SECONDS;
    let sample = samples
        .iter()
        .filter(|sample| {
            same_window_generation(&sample.window_id, sample.resets_at, &window.id, resets_at)
                && sample.recorded_at >= cutoff
                && sample.recorded_at < as_of
                && as_of - sample.recorded_at >= MIN_RECENT_OBSERVATION_SECONDS
                && sample.used_percent.is_finite()
                && sample.used_percent <= used_percent
        })
        .min_by_key(|sample| sample.recorded_at)?;
    let observed_seconds = as_of - sample.recorded_at;
    let used_delta = used_percent - sample.used_percent;
    Some(project_forecast(
        ForecastBasis::Recent,
        ForecastConfidence::Confirmed,
        used_percent,
        used_delta / observed_seconds as f64,
        as_of,
        resets_at,
        observed_seconds,
    ))
}

fn period_average_forecast(
    window: &UsageWindow,
    as_of: i64,
    used_percent: f64,
) -> Option<Forecast> {
    let duration_seconds = window.window_duration_mins?.checked_mul(60)?;
    if duration_seconds <= 0 {
        return None;
    }
    let resets_at = window.resets_at?;
    let starts_at = resets_at - duration_seconds;
    let observed_seconds = (as_of - starts_at).clamp(0, duration_seconds);
    if used_percent >= 100.0 {
        return Some(project_forecast(
            ForecastBasis::PeriodAverage,
            ForecastConfidence::Confirmed,
            used_percent,
            0.0,
            as_of,
            resets_at,
            observed_seconds,
        ));
    }
    if observed_seconds <= 0 {
        return None;
    }
    let initial_threshold = (duration_seconds / 100).max(15 * 60);
    if observed_seconds < initial_threshold || used_percent < MIN_INITIAL_PERIOD_USED_PERCENT {
        return Some(Forecast {
            basis: ForecastBasis::PeriodAverage,
            confidence: ForecastConfidence::Collecting,
            observed_seconds: Some(observed_seconds),
            ..Forecast::default()
        });
    }
    let confidence = if duration_seconds >= DAY_SECONDS
        && (observed_seconds < MIN_RECENT_OBSERVATION_SECONDS
            || used_percent < MIN_CONFIDENT_PERIOD_USED_PERCENT)
    {
        ForecastConfidence::Provisional
    } else {
        ForecastConfidence::Confirmed
    };
    Some(project_forecast(
        ForecastBasis::PeriodAverage,
        confidence,
        used_percent,
        used_percent / observed_seconds as f64,
        as_of,
        resets_at,
        observed_seconds,
    ))
}

fn project_forecast(
    basis: ForecastBasis,
    confidence: ForecastConfidence,
    used_percent: f64,
    rate_per_second: f64,
    as_of: i64,
    resets_at: i64,
    observed_seconds: i64,
) -> Forecast {
    let remaining_seconds = (resets_at - as_of).max(0);
    let projected_end_percent = used_percent + rate_per_second * remaining_seconds as f64;
    let projected_exhaustion_at = if used_percent >= 100.0 {
        Some(as_of)
    } else if rate_per_second > 0.0 {
        Some(as_of + ((100.0 - used_percent) / rate_per_second).ceil() as i64)
            .filter(|timestamp| *timestamp <= resets_at)
    } else {
        None
    };
    Forecast {
        basis,
        confidence,
        observed_seconds: Some(observed_seconds),
        recent_used_percent_points: None,
        projected_exhaustion_at,
        projected_end_percent: Some(projected_end_percent),
    }
}

fn planned_used_percent(
    window: &UsageWindow,
    as_of: i64,
    settings: &PaceSettings,
    start_weekday_override: Option<usize>,
) -> Option<f64> {
    let duration_minutes = window.window_duration_mins?;
    let resets_at = window.resets_at?;
    let duration_seconds = duration_minutes.checked_mul(60)?;
    if duration_seconds <= 0 {
        return None;
    }
    if duration_seconds < DAY_SECONDS {
        return None;
    }
    let starts_at = resets_at - duration_seconds;
    if as_of < starts_at {
        return Some(0.0);
    }
    if as_of >= resets_at {
        return Some(100.0);
    }
    if duration_minutes != WEEK_MINUTES {
        return Some(
            ((as_of - starts_at) as f64 / duration_seconds as f64 * 100.0).clamp(0.0, 100.0),
        );
    }

    let segment = ((as_of - starts_at) / DAY_SECONDS).clamp(0, 6) as usize;
    let start_weekday = start_weekday_override.unwrap_or_else(|| local_weekday_index(starts_at));
    let allocations = weekly_allocations(settings, start_weekday);
    let elapsed_in_segment = (as_of - starts_at) % DAY_SECONDS;
    let segment_progress = elapsed_in_segment as f64 / DAY_SECONDS as f64;
    Some(
        (allocations[..segment].iter().sum::<f64>() + allocations[segment] * segment_progress)
            .clamp(0.0, 100.0),
    )
}

fn weekly_plan_breakdown(
    window: &UsageWindow,
    as_of: i64,
    settings: &PaceSettings,
    start_weekday_override: Option<usize>,
) -> Option<PacePlanBreakdownView> {
    let duration_minutes = window.window_duration_mins?;
    if duration_minutes != WEEK_MINUTES {
        return None;
    }
    let resets_at = window.resets_at?;
    let starts_at = resets_at - duration_minutes.checked_mul(60)?;
    let start_weekday = start_weekday_override.unwrap_or_else(|| local_weekday_index(starts_at));
    let allocations = weekly_allocations(settings, start_weekday);
    let current_segment_index = ((as_of - starts_at) / DAY_SECONDS).clamp(0, 6) as usize;
    let mut cumulative = 0.0;
    let segments = allocations
        .into_iter()
        .enumerate()
        .map(|(index, allocation_percent)| {
            cumulative = (cumulative + allocation_percent).min(100.0);
            let segment_starts_at = starts_at + index as i64 * DAY_SECONDS;
            PacePlanSegmentView {
                starts_at: segment_starts_at,
                ends_at: segment_starts_at + DAY_SECONDS,
                allocation_percent,
                cumulative_percent: cumulative,
            }
        })
        .collect();
    Some(PacePlanBreakdownView {
        kind: PacePlanBreakdownKind::Weekly,
        current_segment_index,
        segments,
    })
}

fn weekly_allocations(settings: &PaceSettings, start_weekday: usize) -> [f64; 7] {
    let allocations = normalized_weekday_allocations(&settings.weekday_weights);
    std::array::from_fn(|offset| allocations[(start_weekday + offset) % 7])
}

fn normalized_weekday_allocations(weights: &[u8; 7]) -> [f64; 7] {
    let fallback = [5; 7];
    let effective_weights = if weights.iter().all(|weight| *weight == 0) {
        &fallback
    } else {
        weights
    };
    let total = effective_weights
        .iter()
        .map(|weight| u32::from(*weight))
        .sum::<u32>();
    let mut tenths = [0_u16; 7];
    let mut remainders = [0_u32; 7];

    for (index, weight) in effective_weights.iter().enumerate() {
        let scaled = u32::from(*weight) * 1000;
        tenths[index] = (scaled / total) as u16;
        remainders[index] = scaled % total;
    }

    let assigned = tenths.iter().map(|value| u32::from(*value)).sum::<u32>();
    let remaining = (1000 - assigned) as usize;
    let mut order = [0, 1, 2, 3, 4, 5, 6];
    order.sort_by(|left, right| {
        remainders[*right]
            .cmp(&remainders[*left])
            .then_with(|| left.cmp(right))
    });
    for index in order.into_iter().take(remaining) {
        tenths[index] += 1;
    }

    std::array::from_fn(|index| f64::from(tenths[index]) / 10.0)
}

fn local_weekday_index(timestamp: i64) -> usize {
    Local
        .timestamp_opt(timestamp, 0)
        .single()
        .map(|datetime| datetime.weekday().num_days_from_monday() as usize)
        .unwrap_or(0)
}

struct PendingProviderAlert {
    window_id: String,
    label: String,
    notify_plan: bool,
    notify_exhaustion: bool,
    plan_delta: Option<f64>,
    projected_exhaustion_at: Option<i64>,
    summary_body: String,
}

impl PendingProviderAlert {
    fn severity_rank(&self) -> u8 {
        match (self.notify_exhaustion, self.notify_plan) {
            (true, true) => 3,
            (true, false) => 2,
            (false, true) => 1,
            (false, false) => 0,
        }
    }
}

fn alert_window_label(window: &UsageWindow, language: Language) -> String {
    let duration = window_duration_label(window.window_duration_mins, language);
    if matches!(window.scope, ScopeKind::ModelGroup | ScopeKind::Model) {
        if let Some(group) = window
            .scope_label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
        {
            return format!("{group} {duration}");
        }
    }
    duration
}

fn advance_alerts_with_language(
    runtime: &mut PaceRuntime,
    provider: &ProviderUsageState,
    view: &PaceViewState,
    notifications_enabled: bool,
    language: Language,
) -> Vec<NotificationRequest> {
    if !provider.enabled || provider.connection == ConnectionState::Stale {
        return Vec::new();
    }
    if !notifications_enabled {
        clear_provider_confirmations(runtime, provider.provider);
        return Vec::new();
    }
    let Some(observed_at) = provider.last_successful_at else {
        return Vec::new();
    };
    let mut pending = Vec::new();
    for window in provider
        .windows
        .iter()
        .filter(|window| !is_fallback_reserve(window) && window.freshness == Freshness::Confirmed)
    {
        let Some(pace) = view.windows.iter().find(|pace| pace.window_id == window.id) else {
            continue;
        };
        let Some(resets_at) = window.resets_at else {
            continue;
        };
        let plan_candidate = pace
            .plan_delta_percent_points
            .map(|delta| delta > PLAN_GRACE_PERCENT_POINTS)
            .unwrap_or(false);
        let exhaustion_candidate = pace.status == PaceStatus::ExhaustionRisk
            && pace.forecast_confidence == ForecastConfidence::Confirmed;
        let confirmation = runtime
            .alert_confirmations
            .entry(window.id.clone())
            .or_insert_with(|| AlertConfirmationState {
                representative_resets_at: resets_at,
                plan_pending_since: None,
                exhaustion_pending_since: None,
            });
        if confirmation.representative_resets_at.abs_diff(resets_at)
            > WINDOW_RESET_TOLERANCE_SECONDS as u64
        {
            *confirmation = AlertConfirmationState {
                representative_resets_at: resets_at,
                plan_pending_since: None,
                exhaustion_pending_since: None,
            };
        }
        let plan_confirmed = confirm_alert_candidate(
            &mut confirmation.plan_pending_since,
            plan_candidate,
            observed_at,
        );
        let exhaustion_confirmed = confirm_alert_candidate(
            &mut confirmation.exhaustion_pending_since,
            exhaustion_candidate,
            observed_at,
        );
        let alert_index = runtime
            .history
            .alerts
            .iter()
            .position(|alert| {
                same_window_generation(&alert.window_id, alert.resets_at, &window.id, resets_at)
            })
            .unwrap_or_else(|| {
                runtime.history.alerts.push(AlertRecord {
                    window_id: window.id.clone(),
                    resets_at,
                    ..AlertRecord::default()
                });
                runtime.history.alerts.len() - 1
            });
        let alert = &mut runtime.history.alerts[alert_index];
        let notify_plan = plan_confirmed && !alert.plan_notified;
        let notify_exhaustion = exhaustion_confirmed && !alert.exhaustion_notified;
        if !notify_plan && !notify_exhaustion {
            continue;
        }

        let mut parts = Vec::new();
        if notify_plan {
            if let Some(delta) = pace.plan_delta_percent_points {
                let amount = plan_points(delta, language);
                parts.push(match language {
                    Language::Ko => format!("현재 계획보다 {amount} 빠름"),
                    Language::En => format!("{amount} ahead of the current plan"),
                });
            }
            alert.plan_notified = true;
        }
        if notify_exhaustion {
            if let Some(exhaustion_at) = pace.projected_exhaustion_at {
                let lead_minutes = ((resets_at - exhaustion_at).max(0) + 59) / 60;
                let lead = format_lead_duration(lead_minutes, language);
                parts.push(match language {
                    Language::Ko => format!("초기화보다 약 {lead} 먼저 소진 예상"),
                    Language::En => format!("Expected to run out about {lead} before reset"),
                });
            }
            alert.exhaustion_notified = true;
        }
        pending.push(PendingProviderAlert {
            window_id: window.id.clone(),
            label: alert_window_label(window, language),
            notify_plan,
            notify_exhaustion,
            plan_delta: pace.plan_delta_percent_points,
            projected_exhaustion_at: pace.projected_exhaustion_at,
            summary_body: parts.join(" · "),
        });
    }

    if pending.is_empty() {
        return Vec::new();
    }

    let provider_name = provider.provider.display_name();
    if pending.len() == 1 {
        let single = &pending[0];
        let title = if single.notify_plan && single.notify_exhaustion {
            match language {
                Language::Ko => format!(
                    "QuotaPacer · {provider_name} {} 계획·소진 경고",
                    single.label
                ),
                Language::En => format!(
                    "QuotaPacer · {provider_name} {} plan and exhaustion alert",
                    single.label
                ),
            }
        } else if single.notify_exhaustion {
            match language {
                Language::Ko => format!(
                    "QuotaPacer · {provider_name} {} 초기화 전 소진 예상",
                    single.label
                ),
                Language::En => format!(
                    "QuotaPacer · {provider_name} {} limit may run out before reset",
                    single.label
                ),
            }
        } else {
            match language {
                Language::Ko => format!(
                    "QuotaPacer · {provider_name} {} 사용 계획 초과",
                    single.label
                ),
                Language::En => format!(
                    "QuotaPacer · {provider_name} {} usage is ahead of plan",
                    single.label
                ),
            }
        };
        return vec![NotificationRequest {
            title,
            body: single.summary_body.clone(),
        }];
    }

    pending.sort_by(|left, right| {
        right
            .severity_rank()
            .cmp(&left.severity_rank())
            .then_with(
                || match (left.projected_exhaustion_at, right.projected_exhaustion_at) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                },
            )
            .then_with(|| {
                right
                    .plan_delta
                    .unwrap_or(f64::NEG_INFINITY)
                    .total_cmp(&left.plan_delta.unwrap_or(f64::NEG_INFINITY))
            })
            .then_with(|| left.window_id.cmp(&right.window_id))
    });

    let primary = &pending[0];
    let other_count = pending.len() - 1;
    let title = match language {
        Language::Ko => format!("QuotaPacer · {provider_name} {}개 한도 경고", pending.len()),
        Language::En => format!(
            "QuotaPacer · {provider_name} {} limit alerts",
            pending.len()
        ),
    };
    let body = match language {
        Language::Ko => format!(
            "{}: {} 외 {other_count}개",
            primary.label, primary.summary_body
        ),
        Language::En => format!(
            "{}: {} and {other_count} more",
            primary.label, primary.summary_body
        ),
    };
    vec![NotificationRequest { title, body }]
}

#[cfg(test)]
fn advance_alerts(
    runtime: &mut PaceRuntime,
    usage: &UsageViewState,
    view: &PaceViewState,
    notifications_enabled: bool,
) -> Vec<NotificationRequest> {
    advance_alerts_with_language(
        runtime,
        &usage.providers[0],
        view,
        notifications_enabled,
        Language::Ko,
    )
}

fn confirm_alert_candidate(
    pending_since: &mut Option<i64>,
    candidate: bool,
    observed_at: i64,
) -> bool {
    if !candidate {
        *pending_since = None;
        return false;
    }
    match *pending_since {
        Some(started_at) => {
            observed_at > started_at
                && observed_at - started_at >= ALERT_CONFIRMATION_INTERVAL_SECONDS
        }
        None => {
            *pending_since = Some(observed_at);
            false
        }
    }
}

fn format_lead_duration(total_minutes: i64, language: Language) -> String {
    let total_minutes = total_minutes.max(0);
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
    if hours > 0 {
        if minutes > 0 {
            return match language {
                Language::Ko => format!("{hours}시간 {minutes}분"),
                Language::En => format!("{hours}h {minutes}m"),
            };
        }
        return match language {
            Language::Ko => format!("{hours}시간"),
            Language::En => format!("{hours}h"),
        };
    }
    match language {
        Language::Ko => format!("{minutes}분"),
        Language::En => format!("{minutes}m"),
    }
}

fn window_duration_label(duration_minutes: Option<i64>, language: Language) -> String {
    let Some(minutes) = duration_minutes else {
        return match language {
            Language::Ko => "사용량".to_string(),
            Language::En => "usage".to_string(),
        };
    };
    if minutes == WEEK_MINUTES {
        return match language {
            Language::Ko => "주간".to_string(),
            Language::En => "weekly".to_string(),
        };
    }
    if minutes % (24 * 60) == 0 {
        return match language {
            Language::Ko => format!("{}일", minutes / (24 * 60)),
            Language::En => format!("{}d", minutes / (24 * 60)),
        };
    }
    if minutes % 60 == 0 {
        return match language {
            Language::Ko => format!("{}시간", minutes / 60),
            Language::En => format!("{}h", minutes / 60),
        };
    }
    match language {
        Language::Ko => format!("{minutes}분"),
        Language::En => format!("{minutes}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::project_overlay_layout;

    fn weekly_window(used_percent: i32, resets_at: i64) -> UsageWindow {
        UsageWindow {
            id: "codex/codex:weekly".to_string(),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(f64::from(used_percent)),
            remaining_percent: Some(f64::from(100 - used_percent)),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: None,
        }
    }

    fn usage(mut window: UsageWindow, as_of: i64) -> UsageViewState {
        window.observed_at = Some(as_of);
        let featured_id = window.id.clone();
        let providers = vec![ProviderUsageState {
            provider: ProviderId::Codex,
            enabled: true,
            connection: ConnectionState::Ready,
            windows: vec![window],
            fallback_active: false,
            extra_usage: None,
            featured_window_id: Some(featured_id),
            last_successful_at: Some(as_of),
            issue_code: None,
            error_message: None,
        }];
        let layout = project_overlay_layout(&providers, &ProviderId::REGISTERED);
        UsageViewState {
            revision: 1,
            providers,
            layout,
        }
    }

    fn set_observed_at(usage: &mut UsageViewState, as_of: i64) {
        if let Some(provider) = usage.providers.first_mut() {
            provider.last_successful_at = Some(as_of);
            for window in &mut provider.windows {
                window.observed_at = Some(as_of);
            }
        }
    }

    fn record_samples(history: &mut PaceHistoryFile, usage: &UsageViewState, as_of: i64) -> bool {
        record_provider_samples(history, &usage.providers[0], as_of)
    }

    fn short_window(duration_minutes: i64, used_percent: i32, resets_at: i64) -> UsageWindow {
        UsageWindow {
            id: format!("codex/codex:{duration_minutes}m"),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(f64::from(used_percent)),
            remaining_percent: Some(f64::from(100 - used_percent)),
            window_duration_mins: Some(duration_minutes),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: None,
        }
    }

    fn sample(window: &UsageWindow, recorded_at: i64, used_percent: i32) -> PaceSample {
        PaceSample {
            window_id: window.id.clone(),
            resets_at: window.resets_at.unwrap(),
            recorded_at,
            used_percent: f64::from(used_percent),
        }
    }

    #[test]
    fn luna_reserve_is_excluded_from_pace_history_and_view() {
        let regular = UsageWindow {
            observed_at: Some(60),
            ..weekly_window(20, WEEK_MINUTES)
        };
        let reserve = UsageWindow {
            id: "codex/gpt-reserve:primary".to_string(),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::FallbackReserve,
            used_percent: Some(10.0),
            remaining_percent: Some(90.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(WEEK_MINUTES),
            freshness: Freshness::Confirmed,
            observed_at: Some(60),
        };
        let providers = vec![ProviderUsageState {
            provider: ProviderId::Codex,
            enabled: true,
            connection: ConnectionState::Ready,
            windows: vec![regular.clone(), reserve],
            fallback_active: false,
            extra_usage: None,
            featured_window_id: Some(regular.id.clone()),
            last_successful_at: Some(60),
            issue_code: None,
            error_message: None,
        }];
        let layout = project_overlay_layout(&providers, &ProviderId::REGISTERED);
        let usage = UsageViewState {
            revision: 1,
            providers,
            layout,
        };
        let mut history = PaceHistoryFile::default();

        assert!(record_samples(&mut history, &usage, 60));
        assert_eq!(history.samples.len(), 1);
        assert_eq!(history.samples[0].window_id, regular.id);
        let view = calculate_state(&usage, &PaceSettings::default(), &history.samples);
        assert_eq!(view.windows.len(), 1);
        assert_eq!(view.windows[0].window_id, "codex/codex:weekly");
    }

    #[test]
    fn period_average_projects_exhaustion_before_reset() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(60, resets_at);
        let pace = calculate_window(
            &window,
            3 * DAY_SECONDS,
            &PaceSettings::default(),
            &[],
            Some(0),
        );

        assert_eq!(pace.forecast_basis, ForecastBasis::PeriodAverage);
        assert_eq!(pace.status, PaceStatus::ExhaustionRisk);
        assert_eq!(pace.projected_end_percent, Some(140.0));
        assert!(pace.projected_exhaustion_at.unwrap() < resets_at);
    }

    #[test]
    fn long_period_average_waits_for_initial_time_and_usage() {
        let resets_at = 7 * DAY_SECONDS;
        let initial_threshold = (7 * DAY_SECONDS) / 100;
        let cases = [
            (15 * 60, 1, PaceStatus::Unavailable),
            (initial_threshold - 1, 2, PaceStatus::Unavailable),
            (initial_threshold, 1, PaceStatus::Unavailable),
            (15 * 60, 3, PaceStatus::PlanExceeded),
        ];

        for (as_of, used_percent, expected_status) in cases {
            let pace = calculate_window(
                &weekly_window(used_percent, resets_at),
                as_of,
                &PaceSettings::default(),
                &[],
                Some(0),
            );

            assert_eq!(pace.forecast_basis, ForecastBasis::PeriodAverage);
            assert_eq!(pace.forecast_confidence, ForecastConfidence::Collecting);
            assert_eq!(pace.observed_seconds, Some(as_of));
            assert_eq!(pace.projected_exhaustion_at, None);
            assert_eq!(pace.projected_end_percent, None);
            assert_eq!(pace.status, expected_status);
        }
    }

    #[test]
    fn long_period_average_starts_provisional_forecast_at_initial_gate() {
        let resets_at = 7 * DAY_SECONDS;
        let initial_threshold = (7 * DAY_SECONDS) / 100;
        let pace = calculate_window(
            &weekly_window(2, resets_at),
            initial_threshold,
            &PaceSettings::default(),
            &[],
            Some(0),
        );

        assert_eq!(pace.forecast_basis, ForecastBasis::PeriodAverage);
        assert_eq!(pace.forecast_confidence, ForecastConfidence::Provisional);
        assert_eq!(pace.observed_seconds, Some(initial_threshold));
        assert!(pace.projected_exhaustion_at.is_some());
        assert!(pace.projected_end_percent.unwrap() > 100.0);
        assert_eq!(pace.status, PaceStatus::ExhaustionRisk);
    }

    #[test]
    fn initial_time_gate_scales_with_long_window_duration() {
        let cases = [
            (DAY_SECONDS / 60, 15 * 60),
            (3 * DAY_SECONDS / 60, 3 * DAY_SECONDS / 100),
        ];

        for (duration_minutes, initial_threshold) in cases {
            let resets_at = duration_minutes * 60;
            let window = short_window(duration_minutes, 2, resets_at);
            let collecting = calculate_window(
                &window,
                initial_threshold - 1,
                &PaceSettings::default(),
                &[],
                None,
            );
            let provisional = calculate_window(
                &window,
                initial_threshold,
                &PaceSettings::default(),
                &[],
                None,
            );

            assert_eq!(
                collecting.forecast_confidence,
                ForecastConfidence::Collecting
            );
            assert_eq!(
                provisional.forecast_confidence,
                ForecastConfidence::Provisional
            );
        }
    }

    #[test]
    fn observed_exhaustion_bypasses_the_initial_forecast_gate() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 60;
        let pace = calculate_window(
            &weekly_window(100, resets_at),
            as_of,
            &PaceSettings::default(),
            &[],
            Some(0),
        );

        assert_eq!(pace.forecast_confidence, ForecastConfidence::Confirmed);
        assert_eq!(pace.projected_exhaustion_at, Some(as_of));
        assert_eq!(pace.projected_end_percent, Some(100.0));
        assert_eq!(pace.status, PaceStatus::ExhaustionRisk);
    }

    #[test]
    fn long_period_average_requires_time_and_usage_for_confidence() {
        let resets_at = 7 * DAY_SECONDS;
        let cases = [
            (3 * 60 * 60, 3, true),
            (MIN_RECENT_OBSERVATION_SECONDS, 4, true),
            (MIN_RECENT_OBSERVATION_SECONDS, 5, false),
        ];

        for (as_of, used_percent, expected_early_estimate) in cases {
            let pace = calculate_window(
                &weekly_window(used_percent, resets_at),
                as_of,
                &PaceSettings::default(),
                &[],
                Some(0),
            );

            assert_eq!(pace.forecast_basis, ForecastBasis::PeriodAverage);
            assert_eq!(pace.status, PaceStatus::ExhaustionRisk);
            assert_eq!(
                pace.forecast_confidence,
                if expected_early_estimate {
                    ForecastConfidence::Provisional
                } else {
                    ForecastConfidence::Confirmed
                }
            );
        }
    }

    #[test]
    fn recent_forecast_wins_after_six_hours_and_ignores_other_resets() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 4 * DAY_SECONDS;
        let window = weekly_window(50, resets_at);
        let samples = vec![
            PaceSample {
                window_id: window.id.clone(),
                resets_at,
                recorded_at: as_of - MIN_RECENT_OBSERVATION_SECONDS,
                used_percent: 40.0,
            },
            PaceSample {
                window_id: window.id.clone(),
                resets_at: resets_at - WINDOW_RESET_TOLERANCE_SECONDS - 1,
                recorded_at: as_of - RECENT_LOOKBACK_SECONDS,
                used_percent: 1.0,
            },
        ];
        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, Some(0));

        assert_eq!(pace.forecast_basis, ForecastBasis::Recent);
        assert_eq!(pace.observed_seconds, Some(MIN_RECENT_OBSERVATION_SECONDS));
        assert!(pace.projected_exhaustion_at.is_some());
    }

    #[test]
    fn insufficient_recent_history_falls_back_to_period_average() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 2 * DAY_SECONDS;
        let window = weekly_window(10, resets_at);
        let samples = vec![PaceSample {
            window_id: window.id.clone(),
            resets_at,
            recorded_at: as_of - MIN_RECENT_OBSERVATION_SECONDS + 1,
            used_percent: 5.0,
        }];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, Some(0));
        assert_eq!(pace.forecast_basis, ForecastBasis::PeriodAverage);
    }

    #[test]
    fn recent_forecast_uses_only_the_latest_twenty_four_hours() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 4 * DAY_SECONDS;
        let window = weekly_window(30, resets_at);
        let samples = vec![
            PaceSample {
                window_id: window.id.clone(),
                resets_at,
                recorded_at: as_of - RECENT_LOOKBACK_SECONDS - 1,
                used_percent: 1.0,
            },
            PaceSample {
                window_id: window.id.clone(),
                resets_at,
                recorded_at: as_of - MIN_RECENT_OBSERVATION_SECONDS,
                used_percent: 20.0,
            },
        ];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, Some(0));
        assert_eq!(pace.forecast_basis, ForecastBasis::Recent);
        assert_eq!(pace.observed_seconds, Some(MIN_RECENT_OBSERVATION_SECONDS));
    }

    #[test]
    fn first_short_window_snapshot_collects_without_plan_or_prediction() {
        let as_of = 60;
        let window = short_window(300, 2, 5 * 60 * 60);
        let samples = vec![sample(&window, as_of, 2)];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, None);

        assert_eq!(pace.forecast_confidence, ForecastConfidence::Collecting);
        assert_eq!(pace.status, PaceStatus::Unavailable);
        assert_eq!(pace.planned_used_percent, None);
        assert_eq!(pace.plan_delta_percent_points, None);
        assert_eq!(pace.plan_breakdown, None);
        assert_eq!(pace.projected_exhaustion_at, None);
        assert_eq!(pace.projected_end_percent, None);

        let usage = usage(window, as_of);
        let view = PaceViewState {
            windows: vec![pace],
            ..PaceViewState::default()
        };
        let mut runtime = PaceRuntime::default();
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
    }

    #[test]
    fn five_hour_window_uses_fifteen_and_thirty_minute_confidence_boundaries() {
        let resets_at = 5 * 60 * 60;
        let window = short_window(300, 2, resets_at);
        let provisional_as_of = 15 * 60;
        let provisional_samples = vec![sample(&window, 0, 0)];
        let provisional = calculate_window(
            &window,
            provisional_as_of,
            &PaceSettings::default(),
            &provisional_samples,
            None,
        );
        assert_eq!(
            provisional.forecast_confidence,
            ForecastConfidence::Provisional
        );
        assert_eq!(provisional.status, PaceStatus::Unavailable);
        assert_eq!(provisional.observed_seconds, Some(15 * 60));
        assert_eq!(provisional.recent_used_percent_points, Some(2.0));
        let provisional_usage = usage(window.clone(), provisional_as_of);
        let provisional_view = PaceViewState {
            windows: vec![provisional.clone()],
            ..PaceViewState::default()
        };
        let mut runtime = PaceRuntime::default();
        assert!(
            advance_alerts(&mut runtime, &provisional_usage, &provisional_view, true,).is_empty()
        );

        let confirmed_as_of = 30 * 60;
        let confirmed_samples = vec![sample(&window, 0, 0), sample(&window, 15 * 60, 1)];
        let confirmed = calculate_window(
            &window,
            confirmed_as_of,
            &PaceSettings::default(),
            &confirmed_samples,
            None,
        );
        assert_eq!(confirmed.forecast_confidence, ForecastConfidence::Confirmed);
        assert_eq!(confirmed.observed_seconds, Some(30 * 60));
        assert_eq!(confirmed.status, PaceStatus::Safe);
    }

    #[test]
    fn forty_five_minute_window_clamps_to_five_and_ten_minute_boundaries() {
        let resets_at = 45 * 60;
        let window = short_window(45, 4, resets_at);
        let provisional = calculate_window(
            &window,
            5 * 60,
            &PaceSettings::default(),
            &[sample(&window, 0, 2)],
            None,
        );
        assert_eq!(
            provisional.forecast_confidence,
            ForecastConfidence::Provisional
        );
        assert_eq!(provisional.observed_seconds, Some(5 * 60));

        let confirmed = calculate_window(
            &window,
            10 * 60,
            &PaceSettings::default(),
            &[sample(&window, 0, 2), sample(&window, 5 * 60, 3)],
            None,
        );
        assert_eq!(confirmed.forecast_confidence, ForecastConfidence::Confirmed);
        assert_eq!(confirmed.observed_seconds, Some(10 * 60));
    }

    #[test]
    fn confirmed_short_window_with_less_than_two_percent_change_is_safe() {
        let as_of = 30 * 60;
        let window = short_window(300, 11, 5 * 60 * 60);
        let samples = vec![
            sample(&window, 0, 10),
            sample(&window, 15 * 60, 10),
            sample(&window, as_of, 11),
        ];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, None);

        assert_eq!(pace.forecast_confidence, ForecastConfidence::Confirmed);
        assert_eq!(pace.recent_used_percent_points, Some(1.0));
        assert_eq!(pace.status, PaceStatus::Safe);
        assert_eq!(pace.projected_exhaustion_at, None);
        assert_eq!(pace.projected_end_percent, None);
    }

    #[test]
    fn flat_usage_at_the_limit_is_exhausted_even_without_a_forecast() {
        use crate::overlay_model::{percent_text, short_window_verdict};
        let now = 1800;
        let window = short_window(300, 100, now + 3600);
        let samples = [0, 900, now].map(|t| sample(&window, t, 100));
        let pace = calculate_window(&window, now, &PaceSettings::default(), &samples, None);
        assert_eq!(pace.projected_exhaustion_at, None);
        let verdict = short_window_verdict(&window, Some(&pace), Some(now), Language::Ko);
        assert_eq!(verdict.text, "소진");
        assert!(verdict.alert);
        assert_eq!(percent_text(Some(0.0)), "0%");
        assert_eq!(percent_text(Some(0.4)), "<1%");
        assert_eq!(percent_text(Some(1.0)), "1%");
    }

    #[test]
    fn failed_refresh_with_cached_risk_does_not_replay_the_forecast() {
        use crate::overlay_model::{
            build_lane_drawer, build_large_overlay, build_middle_overlay, build_small_overlay,
            peekable_window_ids, providers_with_exhaustion_risk, ClockContext,
        };
        let last = 1800;
        let window = short_window(300, 90, last + 1200);
        let samples = [
            sample(&window, 0, 60),
            sample(&window, 900, 75),
            sample(&window, last, 90),
        ];
        let mut view = usage(window.clone(), last);
        let pace = calculate_state(&view, &PaceSettings::default(), &samples);
        assert_eq!(pace.windows[0].projected_exhaustion_at, Some(last + 600));
        assert!(peekable_window_ids(&view).contains(&window.id));
        view.providers[0] = ProviderUsageState::failure_from(
            &view.providers[0],
            ConnectionState::Error,
            crate::usage::UsageIssueCode::Timeout,
            "timeout",
        );
        let clock = ClockContext::fixed((last + 2400) * 1000, 0);
        let ctx = HashMap::new();
        let small = build_small_overlay(&view, &pace, &ctx, clock, Language::Ko);
        let middle = build_middle_overlay(&view, &pace, &ctx, clock, Language::Ko);
        let large = build_large_overlay(
            &view,
            &pace,
            &ProviderId::REGISTERED,
            &ctx,
            clock,
            Language::Ko,
        );
        assert!(!small.cells[0].risk);
        assert!(!small.cells[0].sentence.contains("후 초기화"));
        let lane = middle.single.unwrap();
        assert_eq!(lane.value.as_deref(), Some("10%"));
        assert_eq!(lane.timing.as_deref(), Some("리셋 예정 시각 지남"));
        let crate::overlay_model::LargeRowModel::Window(row) = &large.sections[0].rows[0] else {
            panic!("missing lane")
        };
        assert_eq!(row.verdict.as_ref().unwrap().text, "새 값 대기");
        assert!(!row.peekable && !row.gauge.risk);
        assert!(providers_with_exhaustion_risk(&view, &pace).is_empty());
        assert!(peekable_window_ids(&view).is_empty());
        assert!(build_lane_drawer(&view, &pace, &window.id, clock, Language::Ko).is_none());
    }

    #[test]
    fn negative_short_window_change_returns_to_collecting() {
        let as_of = 30 * 60;
        let window = short_window(300, 8, 5 * 60 * 60);
        let samples = vec![
            sample(&window, 0, 10),
            sample(&window, 15 * 60, 9),
            sample(&window, as_of, 8),
        ];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, None);

        assert_eq!(pace.forecast_confidence, ForecastConfidence::Collecting);
        assert_eq!(pace.status, PaceStatus::Unavailable);
        assert_eq!(pace.recent_used_percent_points, None);
        assert_eq!(pace.projected_exhaustion_at, None);
    }

    #[test]
    fn short_window_samples_from_a_new_reset_generation_are_not_reused() {
        let as_of = 30 * 60;
        let resets_at = 5 * 60 * 60;
        let window = short_window(300, 20, resets_at);
        let old_generation = PaceSample {
            resets_at: resets_at - WINDOW_RESET_TOLERANCE_SECONDS - 1,
            ..sample(&window, 0, 0)
        };

        let pace = calculate_window(
            &window,
            as_of,
            &PaceSettings::default(),
            &[old_generation, sample(&window, as_of, 20)],
            None,
        );

        assert_eq!(pace.forecast_confidence, ForecastConfidence::Collecting);
        assert_eq!(pace.projected_exhaustion_at, None);
    }

    #[test]
    fn short_window_accepts_five_minutes_of_reset_jitter() {
        let as_of = 30 * 60;
        let resets_at = 5 * 60 * 60;
        let window = short_window(300, 20, resets_at);
        let samples = vec![
            PaceSample {
                resets_at: resets_at - WINDOW_RESET_TOLERANCE_SECONDS,
                ..sample(&window, 0, 0)
            },
            PaceSample {
                resets_at: resets_at - WINDOW_RESET_TOLERANCE_SECONDS,
                ..sample(&window, 15 * 60, 10)
            },
        ];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, None);

        assert_eq!(pace.forecast_confidence, ForecastConfidence::Confirmed);
        assert_eq!(pace.recent_used_percent_points, Some(20.0));
    }

    #[test]
    fn confirmed_short_window_risk_requires_sixty_seconds_before_notifying() {
        let as_of = 30 * 60;
        let resets_at = 5 * 60 * 60;
        let window = short_window(300, 80, resets_at);
        let usage = usage(window.clone(), as_of);
        let samples = vec![
            sample(&window, 0, 60),
            sample(&window, 15 * 60, 70),
            sample(&window, as_of, 80),
        ];
        let view = calculate_state(&usage, &PaceSettings::default(), &samples);
        let mut runtime = PaceRuntime::default();

        assert_eq!(view.windows[0].status, PaceStatus::ExhaustionRisk);
        assert_eq!(
            view.windows[0].forecast_confidence,
            ForecastConfidence::Confirmed
        );
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());

        let mut confirmed_usage = usage.clone();
        set_observed_at(
            &mut confirmed_usage,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        let notifications = advance_alerts(&mut runtime, &confirmed_usage, &view, true);
        assert_eq!(notifications.len(), 1);
        assert!(runtime.history.alerts[0].exhaustion_notified);
        assert!(!runtime.history.alerts[0].plan_notified);
    }

    #[test]
    fn history_pruning_keeps_only_the_last_twenty_five_hours() {
        let as_of = 30 * DAY_SECONDS;
        let mut history = PaceHistoryFile {
            schema_version: PACE_HISTORY_SCHEMA_VERSION,
            samples: vec![
                PaceSample {
                    window_id: "old".to_string(),
                    resets_at: as_of,
                    recorded_at: as_of - HISTORY_RETENTION_SECONDS - 1,
                    used_percent: 1.0,
                },
                PaceSample {
                    window_id: "current".to_string(),
                    resets_at: as_of,
                    recorded_at: as_of - HISTORY_RETENTION_SECONDS,
                    used_percent: 2.0,
                },
            ],
            alerts: vec![],
        };

        assert!(prune_history(&mut history, as_of));
        assert_eq!(history.samples.len(), 1);
        assert_eq!(history.samples[0].window_id, "current");
    }

    #[test]
    fn window_generation_uses_an_inclusive_five_minute_tolerance_without_chaining() {
        assert!(same_window_generation("weekly", 1_000, "weekly", 1_300));
        assert!(!same_window_generation("weekly", 1_000, "weekly", 1_301));
        assert!(!same_window_generation("weekly", 1_000, "other", 1_000));

        let mut history = PaceHistoryFile {
            schema_version: PACE_HISTORY_SCHEMA_VERSION,
            samples: vec![],
            alerts: vec![
                AlertRecord {
                    window_id: "weekly".to_string(),
                    resets_at: 1_000,
                    plan_notified: true,
                    exhaustion_notified: false,
                },
                AlertRecord {
                    window_id: "weekly".to_string(),
                    resets_at: 1_300,
                    plan_notified: false,
                    exhaustion_notified: true,
                },
                AlertRecord {
                    window_id: "weekly".to_string(),
                    resets_at: 1_600,
                    plan_notified: false,
                    exhaustion_notified: false,
                },
            ],
        };
        assert!(coalesce_alert_records(&mut history));
        assert_eq!(history.alerts.len(), 2);
        assert!(history.alerts[0].plan_notified);
        assert!(history.alerts[0].exhaustion_notified);
        assert_eq!(history.alerts[1].resets_at, 1_600);
    }

    #[test]
    fn sample_interval_and_recent_forecast_accept_small_reset_jitter() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 4 * DAY_SECONDS;
        let window = weekly_window(30, resets_at);
        let mut history = PaceHistoryFile {
            schema_version: PACE_HISTORY_SCHEMA_VERSION,
            samples: vec![PaceSample {
                window_id: window.id.clone(),
                resets_at: resets_at - WINDOW_RESET_TOLERANCE_SECONDS,
                recorded_at: as_of - MIN_RECENT_OBSERVATION_SECONDS,
                used_percent: 20.0,
            }],
            alerts: vec![],
        };

        let pace = calculate_window(
            &window,
            as_of,
            &PaceSettings::default(),
            &history.samples,
            Some(0),
        );
        assert_eq!(pace.forecast_basis, ForecastBasis::Recent);
        assert_eq!(pace.observed_seconds, Some(MIN_RECENT_OBSERVATION_SECONDS));
        assert_eq!(pace.projected_end_percent, Some(150.0));

        let first_usage = usage(window.clone(), as_of - MIN_RECENT_OBSERVATION_SECONDS + 60);
        assert!(!record_samples(
            &mut history,
            &first_usage,
            as_of - MIN_RECENT_OBSERVATION_SECONDS + 60
        ));
        let later = as_of - MIN_RECENT_OBSERVATION_SECONDS + SAMPLE_INTERVAL_SECONDS;
        assert!(record_samples(&mut history, &usage(window, later), later));
    }

    #[test]
    fn missing_duration_and_reset_leave_the_forecast_unavailable() {
        let window = UsageWindow {
            window_duration_mins: None,
            resets_at: None,
            ..weekly_window(10, 0)
        };
        let pace = calculate_window(&window, DAY_SECONDS, &PaceSettings::default(), &[], None);

        assert_eq!(pace.forecast_basis, ForecastBasis::Unavailable);
        assert_eq!(pace.status, PaceStatus::Unavailable);
        assert_eq!(pace.planned_used_percent, None);
    }

    #[test]
    fn plan_without_a_forecast_is_not_reported_as_safe() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(0, resets_at);
        let pace = calculate_window(&window, 0, &PaceSettings::default(), &[], Some(0));

        assert_eq!(pace.forecast_basis, ForecastBasis::Unavailable);
        assert!(pace.planned_used_percent.is_some());
        assert_eq!(pace.status, PaceStatus::Unavailable);
    }

    #[test]
    fn plan_exceeded_without_a_forecast_still_alerts() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 0;
        let usage = usage(weekly_window(20, resets_at), as_of);
        let view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();

        assert_eq!(view.windows[0].forecast_basis, ForecastBasis::Unavailable);
        assert_eq!(view.windows[0].status, PaceStatus::PlanExceeded);
        assert!(view.windows[0].projected_end_percent.is_none());
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        let mut confirmed_usage = usage.clone();
        set_observed_at(
            &mut confirmed_usage,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        let notifications = advance_alerts(&mut runtime, &confirmed_usage, &view, true);
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].title.contains("사용 계획 초과"));
        assert!(runtime.history.alerts[0].plan_notified);
        assert!(!runtime.history.alerts[0].exhaustion_notified);
    }

    #[test]
    fn exhaustion_exactly_at_reset_is_safe() {
        let resets_at = DAY_SECONDS;
        let as_of = DAY_SECONDS / 2;
        let window = UsageWindow {
            window_duration_mins: Some(24 * 60),
            resets_at: Some(resets_at),
            ..weekly_window(50, resets_at)
        };
        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &[], None);

        assert_eq!(pace.projected_exhaustion_at, Some(resets_at));
        assert_eq!(pace.projected_end_percent, Some(100.0));
        assert_eq!(pace.status, PaceStatus::Safe);
    }

    #[test]
    fn zero_recent_consumption_projects_the_current_total() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 2 * DAY_SECONDS;
        let window = weekly_window(10, resets_at);
        let samples = vec![PaceSample {
            window_id: window.id.clone(),
            resets_at,
            recorded_at: as_of - MIN_RECENT_OBSERVATION_SECONDS,
            used_percent: 10.0,
        }];

        let pace = calculate_window(&window, as_of, &PaceSettings::default(), &samples, Some(0));
        assert_eq!(pace.projected_end_percent, Some(10.0));
        assert_eq!(pace.projected_exhaustion_at, None);
    }

    #[test]
    fn default_weekly_plan_interpolates_each_reset_aligned_day() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(0, resets_at);
        let settings = PaceSettings::default();

        let first = planned_used_percent(&window, 0, &settings, Some(0)).unwrap();
        let first_midpoint =
            planned_used_percent(&window, DAY_SECONDS / 2, &settings, Some(0)).unwrap();
        let second = planned_used_percent(&window, DAY_SECONDS, &settings, Some(0)).unwrap();
        let third = planned_used_percent(&window, 2 * DAY_SECONDS, &settings, Some(0)).unwrap();
        let end = planned_used_percent(&window, resets_at, &settings, Some(0)).unwrap();
        assert_eq!(first, 0.0);
        assert!((first_midpoint - 7.15).abs() < 0.001);
        assert!((second - 14.3).abs() < 0.001);
        assert!((third - 28.6).abs() < 0.001);
        assert_eq!(end, 100.0);
    }

    #[test]
    fn default_weekly_plan_matches_a_representative_case() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(25, resets_at);
        let planned =
            planned_used_percent(&window, 132_543, &PaceSettings::default(), Some(0)).unwrap();
        assert!((planned - 21.937_093_75).abs() < 0.000_001);
    }

    #[test]
    fn weekly_plan_exposes_reset_aligned_segments_for_visualization() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(0, resets_at);
        let pace = calculate_window(
            &window,
            2 * DAY_SECONDS,
            &PaceSettings::default(),
            &[],
            Some(0),
        );
        let breakdown = pace.plan_breakdown.unwrap();

        assert_eq!(breakdown.kind, PacePlanBreakdownKind::Weekly);
        assert_eq!(breakdown.current_segment_index, 2);
        assert_eq!(breakdown.segments.len(), 7);
        assert_eq!(breakdown.segments[0].starts_at, 0);
        assert_eq!(breakdown.segments[0].ends_at, DAY_SECONDS);
        assert!((breakdown.segments[2].cumulative_percent - 42.9).abs() < 0.001);

        let short_window = UsageWindow {
            window_duration_mins: Some(300),
            resets_at: Some(300 * 60),
            ..weekly_window(0, 300 * 60)
        };
        let short_pace = calculate_window(&short_window, 0, &PaceSettings::default(), &[], None);
        assert!(short_pace.plan_breakdown.is_none());
    }

    #[test]
    fn current_segment_reports_headroom_or_borrowing_against_the_segment_end() {
        let resets_at = 7 * DAY_SECONDS;
        // Day 3 (index 2) midway: the segment ends at 3 days with 42.9% planned.
        let as_of = 2 * DAY_SECONDS + DAY_SECONDS / 2;
        let under = calculate_window(
            &weekly_window(30, resets_at),
            as_of,
            &PaceSettings::default(),
            &[],
            Some(0),
        );
        assert_eq!(under.current_segment_ends_at, Some(3 * DAY_SECONDS));
        assert!((under.current_segment_remaining_percent.unwrap() - 12.9).abs() < 0.001);

        let over = calculate_window(
            &weekly_window(46, resets_at),
            as_of,
            &PaceSettings::default(),
            &[],
            Some(0),
        );
        assert!((over.current_segment_remaining_percent.unwrap() + 3.1).abs() < 0.001);

        // A one-day window has a single segment that ends at reset with a 100% plan.
        let daily = UsageWindow {
            window_duration_mins: Some(24 * 60),
            ..weekly_window(40, DAY_SECONDS)
        };
        let daily_pace =
            calculate_window(&daily, DAY_SECONDS / 4, &PaceSettings::default(), &[], None);
        assert_eq!(daily_pace.current_segment_ends_at, Some(DAY_SECONDS));
        assert!((daily_pace.current_segment_remaining_percent.unwrap() - 60.0).abs() < 0.001);

        let short_window = UsageWindow {
            window_duration_mins: Some(300),
            ..weekly_window(10, 300 * 60)
        };
        let short = calculate_window(&short_window, 60, &PaceSettings::default(), &[], None);
        assert_eq!(short.current_segment_remaining_percent, None);
        assert_eq!(short.current_segment_ends_at, None);
    }

    #[test]
    fn projected_remaining_at_reset_is_zero_on_early_exhaustion_and_clamped_otherwise() {
        assert_eq!(
            projected_remaining_at_reset(40.0, Some(1_000), Some(130.0)),
            Some(0.0)
        );
        assert_eq!(
            projected_remaining_at_reset(40.0, None, Some(70.0)),
            Some(30.0)
        );
        // Never above what is left right now.
        assert_eq!(
            projected_remaining_at_reset(40.0, None, Some(20.0)),
            Some(60.0)
        );
        assert_eq!(projected_remaining_at_reset(40.0, None, None), None);

        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(50, resets_at);
        // Half the window elapsed at 50% used: period average lands exactly at 100%.
        let pace = calculate_window(
            &window,
            resets_at / 2,
            &PaceSettings::default(),
            &[],
            Some(0),
        );
        assert_eq!(pace.projected_remaining_at_reset, Some(0.0));
        let calm = calculate_window(
            &weekly_window(20, resets_at),
            resets_at / 2,
            &PaceSettings::default(),
            &[],
            Some(0),
        );
        assert!((calm.projected_remaining_at_reset.unwrap() - 60.0).abs() < 0.001);
    }

    #[test]
    fn weekday_weights_normalize_to_exact_tenths() {
        assert_eq!(
            normalized_weekday_allocations(&[5; 7]),
            [14.3, 14.3, 14.3, 14.3, 14.3, 14.3, 14.2]
        );
        assert_eq!(
            normalized_weekday_allocations(&[8, 8, 8, 8, 8, 5, 5]),
            [16.0, 16.0, 16.0, 16.0, 16.0, 10.0, 10.0]
        );
        assert_eq!(
            normalized_weekday_allocations(&[4, 4, 4, 4, 4, 10, 10]),
            [10.0, 10.0, 10.0, 10.0, 10.0, 25.0, 25.0]
        );
        assert_eq!(
            normalized_weekday_allocations(&[0; 7]),
            [14.3, 14.3, 14.3, 14.3, 14.3, 14.3, 14.2]
        );
    }

    #[test]
    fn weighted_plan_uses_the_weekday_at_the_window_start() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(0, resets_at);
        let settings = PaceSettings {
            weekday_weights: [1, 1, 2, 1, 2, 2, 1],
        };

        let first = planned_used_percent(&window, 0, &settings, Some(2)).unwrap();
        let first_midpoint =
            planned_used_percent(&window, DAY_SECONDS / 2, &settings, Some(2)).unwrap();
        let second = planned_used_percent(&window, DAY_SECONDS, &settings, Some(2)).unwrap();
        assert_eq!(first, 0.0);
        assert_eq!(first_midpoint, 10.0);
        assert_eq!(second, 20.0);
    }

    #[test]
    fn zero_allocation_keeps_the_weekly_plan_flat_for_that_segment() {
        let resets_at = 7 * DAY_SECONDS;
        let window = weekly_window(20, resets_at);
        let settings = PaceSettings {
            weekday_weights: [2, 0, 2, 2, 2, 1, 1],
        };

        let start = planned_used_percent(&window, DAY_SECONDS, &settings, Some(0)).unwrap();
        let midpoint =
            planned_used_percent(&window, DAY_SECONDS + DAY_SECONDS / 2, &settings, Some(0))
                .unwrap();
        let end = planned_used_percent(&window, 2 * DAY_SECONDS, &settings, Some(0)).unwrap();
        assert_eq!(start, 20.0);
        assert_eq!(midpoint, 20.0);
        assert_eq!(end, 20.0);
    }

    #[test]
    fn short_windows_omit_plan_while_one_day_windows_use_elapsed_percent() {
        let short = short_window(300, 20, 5 * 60 * 60);
        assert_eq!(
            planned_used_percent(&short, 2 * 60 * 60, &PaceSettings::default(), None),
            None
        );

        let one_day = UsageWindow {
            window_duration_mins: Some(24 * 60),
            resets_at: Some(DAY_SECONDS),
            ..weekly_window(20, DAY_SECONDS)
        };
        let planned =
            planned_used_percent(&one_day, DAY_SECONDS / 2, &PaceSettings::default(), None)
                .unwrap();
        assert_eq!(planned, 50.0);
    }

    #[test]
    fn weekly_plan_warning_matches_the_notification_threshold_and_precision() {
        use crate::overlay_model::{long_window_action, ClockContext, VerdictTone};
        let now = DAY_SECONDS / 2;
        let mut usage = usage(weekly_window(8, 7 * DAY_SECONDS), now);
        let mut view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();
        let clock = ClockContext::fixed(now * 1000, 0);
        let window = &usage.providers[0].windows[0];
        let p = &mut view.windows[0];
        p.forecast_confidence = ForecastConfidence::Confirmed;
        p.projected_exhaustion_at = None;
        p.projected_end_percent = Some(34.4);
        p.status = PaceStatus::Safe;
        p.plan_delta_percent_points = Some(1.0);
        p.current_segment_remaining_percent = Some(5.9);
        assert!(long_window_action(window, Some(p), clock, Language::Ko)
            .detail
            .is_none());
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        view.windows[0].plan_delta_percent_points = Some(1.25);
        view.windows[0].status = PaceStatus::PlanExceeded;
        let action = long_window_action(window, Some(&view.windows[0]), clock, Language::Ko);
        assert_eq!(action.tone, VerdictTone::Warn);
        assert_eq!(action.detail.as_deref(), Some("현재 계획 +1.3%p"));
        assert!(action.text.contains("5.9%p 여유"));
        set_observed_at(&mut usage, now + 60);
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        set_observed_at(&mut usage, now + 119);
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        set_observed_at(&mut usage, now + 120);
        let alerts = advance_alerts(&mut runtime, &usage, &view, true);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].body, "현재 계획보다 1.3%p 빠름");
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
    }

    #[test]
    fn alerts_require_two_confirmations_and_are_deduplicated() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let window = weekly_window(60, resets_at);
        let usage = usage(window, as_of);
        let view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        let mut too_soon = usage.clone();
        set_observed_at(
            &mut too_soon,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS - 1,
        );
        assert!(advance_alerts(&mut runtime, &too_soon, &view, true).is_empty());
        let mut confirmed_usage = usage.clone();
        set_observed_at(
            &mut confirmed_usage,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        assert_eq!(
            advance_alerts(&mut runtime, &confirmed_usage, &view, true).len(),
            1
        );
        assert!(advance_alerts(&mut runtime, &confirmed_usage, &view, true).is_empty());
        assert!(runtime.history.alerts[0].plan_notified);
        assert!(runtime.history.alerts[0].exhaustion_notified);
    }

    #[test]
    fn safe_observation_cancels_pending_alert_confirmation() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let usage = usage(weekly_window(60, resets_at), as_of);
        let risk_view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut safe_view = risk_view.clone();
        safe_view.windows[0].status = PaceStatus::Safe;
        safe_view.windows[0].plan_delta_percent_points = Some(0.0);
        safe_view.windows[0].projected_exhaustion_at = None;
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts(&mut runtime, &usage, &risk_view, true).is_empty());
        let mut safe_usage = usage.clone();
        set_observed_at(&mut safe_usage, as_of + 30);
        assert!(advance_alerts(&mut runtime, &safe_usage, &safe_view, true).is_empty());
        let mut risk_again = usage.clone();
        set_observed_at(&mut risk_again, as_of + 60);
        assert!(advance_alerts(&mut runtime, &risk_again, &risk_view, true).is_empty());
        set_observed_at(&mut risk_again, as_of + 120);
        assert_eq!(
            advance_alerts(&mut runtime, &risk_again, &risk_view, true).len(),
            1
        );
    }

    #[test]
    fn a_new_window_generation_restarts_alert_confirmation() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let usage = usage(weekly_window(60, resets_at), as_of);
        let view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        let mut new_generation = usage.clone();
        new_generation.providers[0].windows[0].resets_at =
            Some(resets_at + WINDOW_RESET_TOLERANCE_SECONDS + 1);
        set_observed_at(
            &mut new_generation,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        assert!(advance_alerts(&mut runtime, &new_generation, &view, true).is_empty());
        set_observed_at(
            &mut new_generation,
            as_of + 2 * ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        assert_eq!(
            advance_alerts(&mut runtime, &new_generation, &view, true).len(),
            1
        );
    }

    #[test]
    fn notification_toggle_and_plan_changes_reset_only_the_intended_pending_state() {
        let previous = PaceSettings::default();
        let mut runtime = PaceRuntime::default();
        runtime.alert_confirmations.insert(
            "codex/codex:weekly".to_string(),
            AlertConfirmationState {
                representative_resets_at: 1_000,
                plan_pending_since: Some(100),
                exhaustion_pending_since: Some(100),
            },
        );
        runtime.alert_confirmations.insert(
            "antigravity/gemini-weekly".to_string(),
            AlertConfirmationState {
                representative_resets_at: 1_000,
                plan_pending_since: Some(120),
                exhaustion_pending_since: Some(120),
            },
        );
        let mut changed_plan = previous.clone();
        changed_plan.weekday_weights[0] = 6;
        reset_confirmations_for_settings_change(&mut runtime, &previous, &changed_plan, &[]);
        let codex_confirmation = &runtime.alert_confirmations["codex/codex:weekly"];
        assert_eq!(codex_confirmation.plan_pending_since, None);
        assert_eq!(codex_confirmation.exhaustion_pending_since, Some(100));

        // Toggling Codex notifications clears only Codex pending state, preserving Antigravity.
        reset_confirmations_for_settings_change(
            &mut runtime,
            &changed_plan,
            &changed_plan,
            &[ProviderId::Codex],
        );
        assert!(!runtime
            .alert_confirmations
            .contains_key("codex/codex:weekly"));
        assert!(runtime
            .alert_confirmations
            .contains_key("antigravity/gemini-weekly"));
    }

    #[test]
    fn early_estimates_suppress_exhaustion_notifications() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = (7 * DAY_SECONDS) / 100;
        let usage = usage(weekly_window(2, resets_at), as_of);
        let view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();

        assert_eq!(
            view.windows[0].forecast_confidence,
            ForecastConfidence::Provisional
        );
        assert_eq!(view.windows[0].status, PaceStatus::ExhaustionRisk);
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        let mut later_usage = usage.clone();
        set_observed_at(
            &mut later_usage,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        assert!(advance_alerts(&mut runtime, &later_usage, &view, true).is_empty());
        assert!(!runtime.history.alerts[0].exhaustion_notified);
    }

    #[test]
    fn exhaustion_can_notify_once_after_an_existing_plan_warning() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let usage = usage(weekly_window(60, resets_at), as_of);
        let mut view = calculate_state(&usage, &PaceSettings::default(), &[]);
        view.windows[0].status = PaceStatus::PlanExceeded;
        view.windows[0].forecast_confidence = ForecastConfidence::Confirmed;
        view.windows[0].projected_exhaustion_at = None;
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        let mut later_usage = usage.clone();
        set_observed_at(
            &mut later_usage,
            as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        let plan = advance_alerts(&mut runtime, &later_usage, &view, true);
        assert_eq!(plan.len(), 1);
        assert!(plan[0].title.contains("사용 계획 초과"));

        view.windows[0].status = PaceStatus::ExhaustionRisk;
        view.windows[0].projected_exhaustion_at = Some(resets_at - 60);
        set_observed_at(
            &mut later_usage,
            as_of + 2 * ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        assert!(advance_alerts(&mut runtime, &later_usage, &view, true).is_empty());
        set_observed_at(
            &mut later_usage,
            as_of + 3 * ALERT_CONFIRMATION_INTERVAL_SECONDS,
        );
        let exhaustion = advance_alerts(&mut runtime, &later_usage, &view, true);
        assert_eq!(exhaustion.len(), 1);
        assert!(exhaustion[0].title.contains("초기화 전 소진 예상"));
        assert!(exhaustion[0]
            .body
            .contains("초기화보다 약 1분 먼저 소진 예상"));
        assert!(advance_alerts(&mut runtime, &later_usage, &view, true).is_empty());
    }

    #[test]
    fn notification_lead_duration_uses_readable_units() {
        assert_eq!(format_lead_duration(0, Language::Ko), "0분");
        assert_eq!(format_lead_duration(59, Language::Ko), "59분");
        assert_eq!(format_lead_duration(60, Language::Ko), "1시간");
        assert_eq!(format_lead_duration(90, Language::Ko), "1시간 30분");
        assert_eq!(format_lead_duration(24 * 60, Language::Ko), "1일");
        assert_eq!(format_lead_duration(25 * 60, Language::Ko), "1일 1시간");
        assert_eq!(
            format_lead_duration(25 * 60 + 30, Language::Ko),
            "1일 1시간"
        );
        assert_eq!(format_lead_duration(90, Language::En), "1h 30m");
    }

    #[test]
    fn notifications_use_the_selected_english_language() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let usage = usage(weekly_window(60, resets_at), as_of);
        let mut view = calculate_state(&usage, &PaceSettings::default(), &[]);
        view.windows[0].status = PaceStatus::PlanExceeded;
        view.windows[0].forecast_confidence = ForecastConfidence::Confirmed;
        view.windows[0].projected_exhaustion_at = None;
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts_with_language(
            &mut runtime,
            &usage.providers[0],
            &view,
            true,
            Language::En,
        )
        .is_empty());
        let mut confirmed = usage.clone();
        set_observed_at(&mut confirmed, as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS);
        let notifications = advance_alerts_with_language(
            &mut runtime,
            &confirmed.providers[0],
            &view,
            true,
            Language::En,
        );

        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].title.contains("usage is ahead of plan"));
        assert!(notifications[0].body.contains("ahead of the current plan"));
    }

    #[test]
    fn stale_state_does_not_advance_or_emit_alerts() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let mut usage = usage(weekly_window(60, resets_at), as_of);
        usage.providers[0].connection = ConnectionState::Stale;
        let view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        assert!(advance_alerts(&mut runtime, &usage, &view, true).is_empty());
        assert!(runtime.alert_confirmations.is_empty());
    }

    #[test]
    fn v1_history_without_version_migrates_to_v2_and_preserves_alert_dedupe() {
        let path = unique_history_test_path("v1-unversioned");
        let v1_json = r#"{
            "samples": [
                {
                    "windowId": "codex:primary",
                    "resetsAt": 2000000,
                    "recordedAt": 1990000,
                    "usedPercent": 42
                }
            ],
            "alerts": [
                {
                    "windowId": "codex:primary",
                    "resetsAt": 2000000,
                    "planNotified": true,
                    "exhaustionNotified": false
                }
            ]
        }"#;
        fs::write(&path, v1_json).unwrap();

        let migrated = load_and_migrate_history(&path);
        assert_eq!(migrated.schema_version, PACE_HISTORY_SCHEMA_VERSION);
        assert_eq!(migrated.samples.len(), 1);
        assert_eq!(migrated.samples[0].window_id, "codex/codex:primary");
        assert_eq!(migrated.samples[0].used_percent, 42.0);
        assert_eq!(migrated.alerts.len(), 1);
        assert_eq!(migrated.alerts[0].window_id, "codex/codex:primary");
        assert!(migrated.alerts[0].plan_notified);
        assert!(!migrated.alerts[0].exhaustion_notified);

        let persisted: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(persisted["schemaVersion"], PACE_HISTORY_SCHEMA_VERSION);
        assert_eq!(persisted["samples"][0]["windowId"], "codex/codex:primary");
        assert_eq!(persisted["alerts"][0]["windowId"], "codex/codex:primary");

        // Reloading the saved v2 file must be idempotent without double-prefixing.
        let reloaded = load_and_migrate_history(&path);
        assert_eq!(reloaded, migrated);
        assert_eq!(reloaded.samples[0].window_id, "codex/codex:primary");
        assert_eq!(reloaded.alerts[0].window_id, "codex/codex:primary");

        let _ = fs::remove_file(path);
    }

    #[test]
    fn v1_history_with_explicit_version_one_migrates_once() {
        let v1_json = r#"{
            "schemaVersion": 1,
            "samples": [
                {
                    "windowId": "codex:secondary",
                    "resetsAt": 3000000,
                    "recordedAt": 2990000,
                    "usedPercent": 15
                }
            ],
            "alerts": [
                {
                    "windowId": "codex:secondary",
                    "resetsAt": 3000000,
                    "planNotified": false,
                    "exhaustionNotified": true
                }
            ]
        }"#;

        let (history, migrated) = parse_and_migrate_history(v1_json).unwrap();
        assert!(migrated);
        assert_eq!(history.schema_version, PACE_HISTORY_SCHEMA_VERSION);
        assert_eq!(history.samples[0].window_id, "codex/codex:secondary");
        assert_eq!(history.samples[0].used_percent, 15.0);
        assert_eq!(history.alerts[0].window_id, "codex/codex:secondary");
        assert!(history.alerts[0].exhaustion_notified);
    }

    #[test]
    fn v2_history_relies_on_explicit_version_and_preserves_fractional_f64_samples() {
        let v2_json = r#"{
            "schemaVersion": 2,
            "samples": [
                {
                    "windowId": "antigravity/gemini-5h",
                    "resetsAt": 4000000,
                    "recordedAt": 3990000,
                    "usedPercent": 22.4
                }
            ],
            "alerts": [
                {
                    "windowId": "claude_code/five_hour",
                    "resetsAt": 4000000,
                    "planNotified": true,
                    "exhaustionNotified": true
                }
            ]
        }"#;

        let (history, migrated) = parse_and_migrate_history(v2_json).unwrap();
        assert!(!migrated);
        assert_eq!(history.schema_version, PACE_HISTORY_SCHEMA_VERSION);
        assert_eq!(history.samples[0].window_id, "antigravity/gemini-5h");
        assert_eq!(history.samples[0].used_percent, 22.4);
        assert_eq!(history.alerts[0].window_id, "claude_code/five_hour");
    }

    #[test]
    fn per_provider_notifications_work_independently_and_bundle_same_provider_alerts() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let codex_window = UsageWindow {
            observed_at: Some(as_of),
            ..weekly_window(60, resets_at)
        };
        let agy_gemini = UsageWindow {
            id: "antigravity/gemini-weekly".to_string(),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: Some("Gemini Models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(80.0),
            remaining_percent: Some(20.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: Some(as_of),
        };
        let agy_third_party = UsageWindow {
            id: "antigravity/3p-weekly".to_string(),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: Some("Claude and GPT models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(60.0),
            remaining_percent: Some(40.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: Some(as_of),
        };
        let codex_provider = ProviderUsageState {
            provider: ProviderId::Codex,
            enabled: true,
            connection: ConnectionState::Ready,
            windows: vec![codex_window.clone()],
            fallback_active: false,
            extra_usage: None,
            featured_window_id: Some(codex_window.id),
            last_successful_at: Some(as_of),
            issue_code: None,
            error_message: None,
        };
        let agy_provider = ProviderUsageState {
            provider: ProviderId::Antigravity,
            enabled: true,
            connection: ConnectionState::Ready,
            windows: vec![agy_gemini.clone(), agy_third_party],
            fallback_active: false,
            extra_usage: None,
            featured_window_id: Some(agy_gemini.id.clone()),
            last_successful_at: Some(as_of),
            issue_code: None,
            error_message: None,
        };
        let providers = vec![codex_provider.clone(), agy_provider.clone()];
        let layout = project_overlay_layout(&providers, &ProviderId::REGISTERED);
        let usage = UsageViewState {
            revision: 1,
            providers,
            layout,
        };
        let mut runtime = PaceRuntime::default();
        assert!(record_provider_samples(
            &mut runtime.history,
            &agy_provider,
            as_of
        ));
        assert_eq!(runtime.history.samples[0].window_id, agy_gemini.id);

        let view = calculate_state(&usage, &PaceSettings::default(), &runtime.history.samples);
        assert_eq!(
            view.updated_at_by_provider.get(&ProviderId::Antigravity),
            Some(&as_of)
        );

        // Start Codex pending confirmation at t = as_of.
        assert!(advance_alerts_with_language(
            &mut runtime,
            &codex_provider,
            &view,
            true,
            Language::Ko,
        )
        .is_empty());

        // Antigravity disabled notifications clear only Antigravity confirmations, not Codex.
        assert!(advance_alerts_with_language(
            &mut runtime,
            &agy_provider,
            &view,
            false,
            Language::Ko,
        )
        .is_empty());

        // Enable Antigravity notifications: first check starts 60s confirmation for both groups.
        assert!(advance_alerts_with_language(
            &mut runtime,
            &agy_provider,
            &view,
            true,
            Language::Ko,
        )
        .is_empty());

        // After 60s, both Antigravity windows confirm simultaneously and bundle into 1 notification.
        let mut agy_later = agy_provider.clone();
        agy_later.last_successful_at = Some(as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS);
        let agy_notifications =
            advance_alerts_with_language(&mut runtime, &agy_later, &view, true, Language::Ko);
        assert_eq!(agy_notifications.len(), 1);
        assert_eq!(
            agy_notifications[0].title,
            "QuotaPacer · Antigravity 2개 한도 경고"
        );
        assert!(agy_notifications[0].body.contains("Gemini Models 주간"));
        assert!(agy_notifications[0].body.contains("외 1개"));

        // Dedupe prevents re-sending either bundled Antigravity window.
        assert!(
            advance_alerts_with_language(&mut runtime, &agy_later, &view, true, Language::Ko)
                .is_empty()
        );

        // Codex still confirms and notifies cleanly after 60s with provider name in title.
        let mut codex_later = codex_provider;
        codex_later.last_successful_at = Some(as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS);
        let codex_notifications =
            advance_alerts_with_language(&mut runtime, &codex_later, &view, true, Language::Ko);
        assert_eq!(codex_notifications.len(), 1);
        assert!(codex_notifications[0].title.contains("Codex"));
    }

    #[test]
    fn english_same_provider_alert_bundling_uses_english_format() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let agy_a = UsageWindow {
            id: "antigravity/gemini-weekly".to_string(),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: Some("Gemini Models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(85.0),
            remaining_percent: Some(15.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: Some(as_of),
        };
        let agy_b = UsageWindow {
            id: "antigravity/3p-weekly".to_string(),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: Some("Claude and GPT models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(60.0),
            remaining_percent: Some(40.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: Some(as_of),
        };
        let agy_provider = ProviderUsageState {
            provider: ProviderId::Antigravity,
            enabled: true,
            connection: ConnectionState::Ready,
            windows: vec![agy_a.clone(), agy_b],
            fallback_active: false,
            extra_usage: None,
            featured_window_id: Some(agy_a.id),
            last_successful_at: Some(as_of),
            issue_code: None,
            error_message: None,
        };
        let providers = vec![agy_provider.clone()];
        let layout = project_overlay_layout(&providers, &ProviderId::REGISTERED);
        let usage = UsageViewState {
            revision: 1,
            providers,
            layout,
        };
        let view = calculate_state(&usage, &PaceSettings::default(), &[]);
        let mut runtime = PaceRuntime::default();

        assert!(advance_alerts_with_language(
            &mut runtime,
            &agy_provider,
            &view,
            true,
            Language::En,
        )
        .is_empty());
        let mut later = agy_provider;
        later.last_successful_at = Some(as_of + ALERT_CONFIRMATION_INTERVAL_SECONDS);
        let notifications =
            advance_alerts_with_language(&mut runtime, &later, &view, true, Language::En);
        assert_eq!(notifications.len(), 1);
        assert_eq!(
            notifications[0].title,
            "QuotaPacer · Antigravity 2 limit alerts"
        );
        assert!(notifications[0].body.contains("Gemini Models weekly"));
        assert!(notifications[0].body.contains("and 1 more"));
    }

    #[test]
    fn claude_model_scoped_window_includes_model_label_and_spend_managed_records_nothing() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let opus_weekly = UsageWindow {
            id: "claude_code/weekly:opus".to_string(),
            provider: ProviderId::ClaudeCode,
            scope: ScopeKind::Model,
            scope_label: Some("Opus".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(85.0),
            remaining_percent: Some(15.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::Confirmed,
            observed_at: Some(as_of),
        };
        assert_eq!(alert_window_label(&opus_weekly, Language::Ko), "Opus 주간");
        assert_eq!(
            alert_window_label(&opus_weekly, Language::En),
            "Opus weekly"
        );

        let spend_managed = ProviderUsageState::successful(
            ProviderId::ClaudeCode,
            Vec::new(),
            false,
            Some(crate::usage::ExtraUsageStatus::SpendManaged),
            None,
            as_of,
            None,
            None,
        );
        let layout = project_overlay_layout(
            std::slice::from_ref(&spend_managed),
            &ProviderId::REGISTERED,
        );
        let usage = UsageViewState {
            revision: 1,
            providers: vec![spend_managed.clone()],
            layout,
        };
        let mut runtime = PaceRuntime::default();
        assert!(!record_provider_samples(
            &mut runtime.history,
            &spend_managed,
            as_of
        ));
        assert!(runtime.history.samples.is_empty());
        let view = calculate_state(&usage, &PaceSettings::default(), &runtime.history.samples);
        assert!(view.windows.is_empty());
        assert!(advance_alerts_with_language(
            &mut runtime,
            &spend_managed,
            &view,
            true,
            Language::Ko
        )
        .is_empty());
    }

    #[test]
    fn session_reported_windows_withhold_confirmed_forecasts_alerts_and_unchanged_samples() {
        let resets_at = 7 * DAY_SECONDS;
        let as_of = 3 * DAY_SECONDS;
        let live_window = UsageWindow {
            id: "claude_code/seven_day".to_string(),
            provider: ProviderId::ClaudeCode,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(85.0),
            remaining_percent: Some(15.0),
            window_duration_mins: Some(WEEK_MINUTES),
            resets_at: Some(resets_at),
            freshness: Freshness::SessionReported,
            observed_at: Some(as_of),
        };
        let provider = ProviderUsageState::successful(
            ProviderId::ClaudeCode,
            vec![live_window.clone()],
            false,
            None,
            Some(live_window.id.clone()),
            as_of,
            Some(crate::usage::UsageIssueCode::OAuthConsentRequired),
            None,
        );
        let usage = UsageViewState {
            revision: 1,
            providers: vec![provider.clone()],
            layout: project_overlay_layout(
                std::slice::from_ref(&provider),
                &ProviderId::REGISTERED,
            ),
        };
        let mut runtime = PaceRuntime::default();

        // First observation records sample.
        assert!(record_provider_samples(
            &mut runtime.history,
            &provider,
            as_of
        ));
        assert_eq!(runtime.history.samples.len(), 1);

        // Re-sending the exact same percentage later (>5 min) must NOT record a duplicate sample.
        let mut same_later = provider.clone();
        same_later.last_successful_at = Some(as_of + 600);
        same_later.windows[0].observed_at = Some(as_of + 600);
        assert!(!record_provider_samples(
            &mut runtime.history,
            &same_later,
            as_of + 600
        ));
        assert_eq!(runtime.history.samples.len(), 1);

        // Changed percentage records a new sample.
        let mut changed_later = same_later.clone();
        changed_later.windows[0].used_percent = Some(88.0);
        changed_later.windows[0].remaining_percent = Some(12.0);
        assert!(record_provider_samples(
            &mut runtime.history,
            &changed_later,
            as_of + 600
        ));
        assert_eq!(runtime.history.samples.len(), 2);

        // Confirmed exhaustion forecast and OS notifications are withheld in SessionReported mode.
        let view = calculate_state(&usage, &PaceSettings::default(), &runtime.history.samples);
        assert_eq!(view.windows.len(), 1);
        assert_eq!(
            view.windows[0].forecast_confidence,
            ForecastConfidence::Unavailable
        );
        assert_ne!(view.windows[0].status, PaceStatus::ExhaustionRisk);
        assert!(
            advance_alerts_with_language(&mut runtime, &provider, &view, true, Language::Ko)
                .is_empty()
        );
        assert!(
            advance_alerts_with_language(&mut runtime, &same_later, &view, true, Language::Ko)
                .is_empty()
        );
    }

    fn unique_history_test_path(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "quota-pacer-pace-{label}-{}-{}.json",
            std::process::id(),
            nonce
        ))
    }
}
