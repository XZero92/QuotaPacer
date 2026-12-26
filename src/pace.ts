import { localDateFormatter } from "./dateFormatting";
import { text } from "./i18n";
import type {
  Language,
  PacePlanBreakdownView,
  PaceWindowView,
  PaceViewState,
  ProviderUsageState,
  UsageWindow,
} from "./types";
import { isLunaReserve, percentText, isExhausted } from "./usage";

/* ------------------------------------------------------------------ */
/* Duration and time formatting                                        */
/* ------------------------------------------------------------------ */

const formatWeekday = localDateFormatter({ weekday: "short" });
const formatHour = localDateFormatter({ hour: "numeric" });
const formatClockTime = localDateFormatter({
  hour: "numeric",
  minute: "2-digit",
  hour12: true,
});
const format24HourTime = localDateFormatter({
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

export function formatObservedDuration(
  seconds: number | null | undefined,
  language: Language,
) {
  const totalMinutes = Math.max(0, Math.round((seconds ?? 0) / 60));
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours > 0 && minutes > 0) {
    return text(language, `${hours}시간 ${minutes}분`, `${hours}h ${minutes}m`);
  }
  if (hours > 0) return text(language, `${hours}시간`, `${hours}h`);
  return text(language, `${minutes}분`, `${minutes}m`);
}

export function formatRelativeDuration(seconds: number, language: Language) {
  const totalMinutes = Math.max(0, Math.ceil(seconds / 60));
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours > 0 && minutes > 0) {
    return text(language, `${hours}시간 ${minutes}분`, `${hours}h ${minutes}m`);
  }
  if (hours > 0) return text(language, `${hours}시간`, `${hours}h`);
  return text(language, `${minutes}분`, `${minutes}m`);
}

/** Lead durations use days once they cross 24h, matching OS notifications. */
export function formatLeadDuration(seconds: number, language: Language) {
  const totalMinutes = Math.max(0, Math.ceil(seconds / 60));
  const days = Math.floor(totalMinutes / (24 * 60));
  const hours = Math.floor((totalMinutes % (24 * 60)) / 60);
  const minutes = totalMinutes % 60;
  if (days > 0) {
    if (hours > 0)
      return text(language, `${days}일 ${hours}시간`, `${days}d ${hours}h`);
    if (minutes > 0)
      return text(language, `${days}일 ${minutes}분`, `${days}d ${minutes}m`);
    return text(language, `${days}일`, `${days}d`);
  }
  return formatRelativeDuration(totalMinutes * 60, language);
}

export function formatApproximateDuration(seconds: number, language: Language) {
  const roundedMinutes = Math.max(0, Math.round(seconds / (5 * 60)) * 5);
  const duration = formatRelativeDuration(roundedMinutes * 60, language);
  return text(language, `약 ${duration}`, `about ${duration}`);
}

export function resetCountdown(
  resetsAt: number | null,
  updatedAt: number | null,
  language: Language,
) {
  if (resetsAt === null || updatedAt === null) {
    return text(language, "초기화 시각 미정", "Reset time unknown");
  }
  const duration = formatRelativeDuration(resetsAt - updatedAt, language);
  return text(language, `${duration} 후 초기화`, `Resets in ${duration}`);
}

/** "21시" / "21시 30분" in Korean, "9 PM" / "9:30 PM" in English. */
export function formatClockHour(timestamp: number, language: Language) {
  const date = new Date(timestamp * 1_000);
  const minutes = date.getMinutes();
  if (language === "ko") {
    const hours = date.getHours();
    return minutes === 0 ? `${hours}시` : `${hours}시 ${minutes}분`;
  }
  return minutes === 0
    ? formatHour(date, language)
    : formatClockTime(date, language);
}

/** Both chip locales use a 24-hour clock to fit the weekday. */
export function compactWeekdayTime(timestamp: number, language: Language) {
  const date = new Date(timestamp * 1000);
  return formatWeekday(date, language) + " " + format24HourTime(date, "ko");
}

/** "토 21:00" / "Sat 9:00 PM". */
export function formatWeekdayTime(timestamp: number, language: Language) {
  const date = new Date(timestamp * 1_000);
  const weekday = formatWeekday(date, language);
  const time =
    language === "ko"
      ? format24HourTime(date, language)
      : formatClockTime(date, language);
  return `${weekday} ${time}`;
}

/** "월 21:00 – 화 21:00" for a reset-aligned plan segment. */
export function formatSegmentRange(
  startsAt: number,
  endsAt: number,
  language: Language,
) {
  return `${formatWeekdayTime(startsAt, language)} – ${formatWeekdayTime(endsAt, language)}`;
}

export function weekdayLabel(timestamp: number, language: Language) {
  return formatWeekday(new Date(timestamp * 1_000), language);
}

/* ------------------------------------------------------------------ */
/* Window classification                                               */
/* ------------------------------------------------------------------ */

export function isShortWindow(window: UsageWindow) {
  return (
    window.windowDurationMins !== null &&
    window.windowDurationMins > 0 &&
    window.windowDurationMins < 24 * 60
  );
}

export function isWeeklyWindow(window: UsageWindow) {
  return window.windowDurationMins === 10_080;
}

export function isUntouchedWindow(window: UsageWindow) {
  return window.resetsAt === null && (window.remainingPercent ?? 0) >= 100;
}

export function plannedRemainingPercent(pace: PaceWindowView | undefined) {
  if (
    pace?.plannedUsedPercent === null ||
    pace?.plannedUsedPercent === undefined ||
    !Number.isFinite(pace.plannedUsedPercent)
  ) {
    return null;
  }
  return clampPercent(100 - pace.plannedUsedPercent);
}

export function clampPercent(value: number) {
  return Math.max(0, Math.min(100, value));
}

/** True only for a confirmed forecast that runs out before the reset. */
export function hasConfirmedEarlyExhaustion(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
) {
  return (
    pace?.status === "exhaustionRisk" &&
    pace.forecastConfidence === "confirmed" &&
    pace.projectedExhaustionAt !== null &&
    resetsAt !== null &&
    pace.projectedExhaustionAt < resetsAt
  );
}

export function hasEarlyExhaustion(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
) {
  return (
    pace?.status === "exhaustionRisk" &&
    pace.projectedExhaustionAt !== null &&
    resetsAt !== null &&
    pace.projectedExhaustionAt < resetsAt
  );
}

export type ShortPaceStatus = "collecting" | "provisional" | "safe" | "risk";

export function shortPaceStatus(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
): ShortPaceStatus {
  if (pace?.forecastConfidence === "provisional") return "provisional";
  if (pace?.forecastConfidence !== "confirmed") return "collecting";
  return hasConfirmedEarlyExhaustion(pace, resetsAt) ? "risk" : "safe";
}

export type PaceDisplayStatus =
  | "safe"
  | "planExceeded"
  | "collecting"
  | "earlyRisk"
  | "exhaustionRisk"
  | "unavailable";

export function paceDisplayStatus(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
): PaceDisplayStatus {
  if (!pace) return "unavailable";
  if (hasEarlyExhaustion(pace, resetsAt)) {
    return pace.forecastConfidence === "provisional"
      ? "earlyRisk"
      : "exhaustionRisk";
  }
  if (pace.status === "planExceeded") return "planExceeded";
  if (pace.forecastConfidence === "collecting") return "collecting";
  if (
    pace.forecastBasis !== "unavailable" &&
    (pace.projectedEndPercent !== null || pace.projectedExhaustionAt !== null)
  ) {
    return "safe";
  }
  return "unavailable";
}

/* ------------------------------------------------------------------ */
/* Unified pace gauge model                                            */
/* ------------------------------------------------------------------ */

export type PlanColorStage =
  "reserve" | "near" | "borrow1" | "borrow2" | "borrow3";

export const PLAN_GRACE_PERCENT_POINTS = 1;

export function planPoints(value: number, language: Language) {
  const amount = Math.round(value * 10) / 10;
  return text(language, `${amount}%p`, `${amount} pp`);
}

function overPlan(pace: PaceWindowView | undefined) {
  const delta = pace?.planDeltaPercentPoints;
  return delta != null && delta > PLAN_GRACE_PERCENT_POINTS ? delta : null;
}

export function paceTone(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
): PaceGaugeModel["tone"] {
  if (window.freshness === "stale") return "muted";
  if (isExhausted(window)) return "danger";
  if (isLunaReserve(window)) return "normal";
  if (window.freshness === "sessionReported") return "muted";
  if (hasConfirmedEarlyExhaustion(pace, window.resetsAt)) return "danger";
  if (
    !isShortWindow(window) &&
    (paceDisplayStatus(pace, window.resetsAt) === "earlyRisk" ||
      overPlan(pace) !== null)
  )
    return "warning";
  return pace?.forecastConfidence === "confirmed" &&
    pace.projectedEndPercent != null
    ? "normal"
    : "muted";
}

export type HatchTone = "provisional" | "confirmed" | "risk";

export interface PaceGaugeModel {
  /** Current remaining percent (0–100), or null when unknown. */
  remaining: number | null;
  /** Solid "safe" span `[0 .. safe]`. */
  safe: number;
  /** Hatched projected-consumption span `[safe .. remaining]`. */
  hatch: { from: number; to: number; tone: HatchTone } | null;
  /** Confirmed exhaustion before reset: whole remainder is at risk. */
  risk: boolean;
  /** Plan marker position on the remaining axis (≥24h windows only). */
  plannedRemaining: number | null;
  /** Borrowed span `[remaining .. plannedRemaining]` when ahead of the plan. */
  borrow: { from: number; to: number; stage: PlanColorStage } | null;
  /** Session-reported values render as an outlined bar without forecasts. */
  hollow: boolean;
  tone: "normal" | "warning" | "danger" | "muted";
}

export function paceGaugeModel(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  options: { showPlan?: boolean } = {},
): PaceGaugeModel {
  const remaining =
    window.remainingPercent === null ||
    !Number.isFinite(window.remainingPercent)
      ? null
      : clampPercent(window.remainingPercent);
  const hollow = window.freshness === "sessionReported";
  const tone = paceTone(window, pace);
  const showPlan = options.showPlan ?? true;
  const planned =
    showPlan && !isShortWindow(window) && !isLunaReserve(window)
      ? plannedRemainingPercent(pace)
      : null;

  if (remaining === null) {
    return {
      remaining: null,
      safe: 0,
      hatch: null,
      risk: false,
      plannedRemaining: planned,
      borrow: null,
      hollow,
      tone,
    };
  }

  const confidence = pace?.forecastConfidence ?? "unavailable";
  const forecasting =
    !hollow && (confidence === "provisional" || confidence === "confirmed");
  const risk =
    forecasting && hasConfirmedEarlyExhaustion(pace, window.resetsAt);
  const early =
    forecasting &&
    !isShortWindow(window) &&
    paceDisplayStatus(pace, window.resetsAt) === "earlyRisk";
  let safe = remaining;
  let hatch: PaceGaugeModel["hatch"] = null;
  if (risk || early) {
    safe = 0;
    hatch =
      remaining > 0
        ? { from: 0, to: remaining, tone: early ? "provisional" : "risk" }
        : null;
  } else if (
    forecasting &&
    pace?.projectedRemainingAtReset !== null &&
    pace?.projectedRemainingAtReset !== undefined &&
    Number.isFinite(pace.projectedRemainingAtReset)
  ) {
    safe = Math.min(remaining, clampPercent(pace.projectedRemainingAtReset));
    hatch =
      remaining - safe > 0.05
        ? {
            from: safe,
            to: remaining,
            tone: confidence === "confirmed" ? "confirmed" : "provisional",
          }
        : null;
  }

  const borrow =
    planned !== null && remaining < planned - 0.05
      ? {
          from: remaining,
          to: planned,
          stage: planColorStage(
            pace?.planDeltaPercentPoints ?? planned - remaining,
            pace?.plannedUsedPercent ?? 100 - planned,
            pace?.planBreakdown,
          ),
        }
      : null;

  return {
    remaining,
    safe,
    hatch,
    risk,
    plannedRemaining: planned,
    borrow,
    hollow,
    tone,
  };
}

/* ------------------------------------------------------------------ */
/* Plan borrowing stages                                               */
/* ------------------------------------------------------------------ */

export function futurePlanAllocations(
  plannedPercent: number,
  breakdown: PacePlanBreakdownView,
) {
  const currentSegment = breakdown.segments[breakdown.currentSegmentIndex];
  if (!currentSegment) return [];
  const currentRemaining = Math.max(
    0,
    currentSegment.cumulativePercent - plannedPercent,
  );
  return [
    currentRemaining,
    ...breakdown.segments
      .slice(breakdown.currentSegmentIndex + 1)
      .map((segment) => segment.allocationPercent),
  ];
}

export function planColorStage(
  delta: number,
  plannedPercent: number,
  breakdown: PacePlanBreakdownView | null | undefined,
): PlanColorStage {
  if (delta < -PLAN_GRACE_PERCENT_POINTS) return "reserve";
  if (delta <= PLAN_GRACE_PERCENT_POINTS) return "near";
  if (!breakdown) return "borrow1";
  let remaining = delta;
  let borrowedSegments = 0;
  for (const allocation of futurePlanAllocations(plannedPercent, breakdown)) {
    if (allocation <= 0) continue;
    borrowedSegments += 1;
    if (remaining <= allocation) break;
    remaining -= allocation;
  }
  if (borrowedSegments <= 1) return "borrow1";
  if (borrowedSegments === 2) return "borrow2";
  return "borrow3";
}

export function planColorStageLabel(stage: PlanColorStage, language: Language) {
  switch (stage) {
    case "reserve":
      return text(language, "계획상 여유", "Under plan");
    case "near":
      return text(language, "계획 범위", "On plan");
    case "borrow1":
      return text(language, "다음 구간 몫 사용", "Using the next segment");
    case "borrow2":
      return text(language, "두 번째 구간 몫 사용", "Using the second segment");
    case "borrow3":
      return text(
        language,
        "세 번째 이후 구간 몫 사용",
        "Using the third or later segment",
      );
  }
}

/** Overrun pieces used by the weekly allocation bar, in used-percent space. */
export function allocationOverrunPieces(
  usedPercent: number,
  plannedUsedPercent: number,
  breakdown: PacePlanBreakdownView,
) {
  const pieces: Array<{
    left: number;
    width: number;
    stage: "borrow1" | "borrow2" | "borrow3";
  }> = [];
  let left = plannedUsedPercent;
  let remaining = Math.max(0, usedPercent - plannedUsedPercent);
  let borrowedSegments = 0;
  for (const allocation of futurePlanAllocations(
    plannedUsedPercent,
    breakdown,
  )) {
    if (remaining <= 0) break;
    if (allocation <= 0) continue;
    borrowedSegments += 1;
    const width = Math.min(allocation, remaining);
    pieces.push({
      left,
      width,
      stage:
        borrowedSegments === 1
          ? "borrow1"
          : borrowedSegments === 2
            ? "borrow2"
            : "borrow3",
    });
    left += allocation;
    remaining -= width;
  }
  return pieces;
}

export function formatPlanDifference(delta: number, language: Language) {
  const rounded = Math.round(Math.abs(delta));
  if (delta > PLAN_GRACE_PERCENT_POINTS)
    return text(
      language,
      `계획보다 ${rounded}%p 많이 씀`,
      `${rounded} pp over plan`,
    );
  if (delta < -PLAN_GRACE_PERCENT_POINTS)
    return text(
      language,
      `계획보다 ${rounded}%p 여유`,
      `${rounded} pp under plan`,
    );
  return text(language, "계획대로 사용 중", "On plan");
}

/* ------------------------------------------------------------------ */
/* Verdicts and action phrases                                         */
/* ------------------------------------------------------------------ */

export type VerdictTone = "ok" | "muted" | "warn" | "danger";

/** Leading mark: ✓ enough · … observing · ↗ borrowed · ! attention. */
export type VerdictGlyph = "check" | "observe" | "borrow" | "alert" | "none";

export interface Verdict {
  text: string;
  tone: VerdictTone;
  /** Prefix an attention mark (`!`). */
  alert: boolean;
  /** Secondary fact shown apart from the verdict (e.g. how early a run-out is). */
  detail?: string;
  glyph?: VerdictGlyph;
}

/** The verdict as one phrase, for accessible names and single-line surfaces. */
export function verdictPhrase(verdict: Verdict) {
  return verdict.detail ? `${verdict.text} · ${verdict.detail}` : verdict.text;
}

export function verdictGlyph(verdict: Verdict): VerdictGlyph {
  if (verdict.glyph) return verdict.glyph;
  if (verdict.alert) return "alert";
  if (verdict.tone === "ok") return "check";
  if (verdict.tone === "muted") return "observe";
  return "none";
}

export function observedVerdict(
  window: UsageWindow,
  language: Language,
): Verdict | null {
  if (window.freshness === "stale")
    return {
      text: text(language, "새 값 대기", "Awaiting update"),
      tone: "muted",
      alert: false,
      glyph: "none",
    };
  if (isExhausted(window))
    return {
      text:
        window.freshness === "sessionReported"
          ? text(language, "소진 · 세션 보고값", "Exhausted · Session reported")
          : text(language, "소진", "Exhausted"),
      tone: "danger",
      alert: true,
    };
  return null;
}

export function shortWindowVerdict(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
  language: Language,
): Verdict {
  const observation = observedVerdict(window, language);
  if (observation) return observation;
  if (window.freshness === "sessionReported") {
    return {
      text: text(language, "세션 보고값", "Session reported"),
      tone: "muted",
      alert: false,
      glyph: "none",
    };
  }
  const status = shortPaceStatus(pace, window.resetsAt);
  if (
    status === "safe" &&
    pace?.projectedEndPercent == null &&
    pace?.recentUsedPercentPoints != null
  )
    return {
      text: text(language, "최근 변화 작음", "Little recent change"),
      tone: "muted",
      alert: false,
      glyph: "none",
    };
  if (status === "collecting")
    return {
      text: text(language, "관측 중", "Observing"),
      tone: "muted",
      alert: false,
    };
  if (status === "provisional")
    return {
      text: text(language, "추세 확인 중", "Checking trend"),
      tone: "muted",
      alert: false,
    };
  if (
    status === "risk" &&
    pace?.projectedExhaustionAt !== null &&
    pace?.projectedExhaustionAt !== undefined &&
    updatedAt !== null
  ) {
    const duration = formatApproximateDuration(
      pace.projectedExhaustionAt - updatedAt,
      language,
    );
    return {
      text: text(language, `${duration} 후 소진`, `Runs out in ${duration}`),
      tone: "danger",
      alert: true,
    };
  }
  return { text: text(language, "충분", "Enough"), tone: "ok", alert: false };
}

/**
 * Primary action phrase for windows of a day or longer:
 * `21시까지 9%p 여유` (headroom in the current segment), `3%p 당겨씀` (borrowed from
 * later segments), or the exhaustion time when a confirmed early run-out is forecast.
 */
export function longWindowAction(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  language: Language,
): Verdict {
  const observation = observedVerdict(window, language);
  if (observation) return observation;
  if (window.freshness === "sessionReported") {
    return {
      text: text(language, "세션 보고값", "Session reported"),
      tone: "muted",
      alert: false,
      glyph: "none",
    };
  }
  if (
    hasConfirmedEarlyExhaustion(pace, window.resetsAt) &&
    pace?.projectedExhaustionAt !== null &&
    pace?.projectedExhaustionAt !== undefined &&
    window.resetsAt !== null
  ) {
    const at = formatWeekdayTime(pace.projectedExhaustionAt, language);
    const lead = formatLeadDuration(
      window.resetsAt - pace.projectedExhaustionAt,
      language,
    );
    return {
      text: text(language, `${at} 소진`, `Out ${at}`),
      detail: text(language, `${lead} 일찍`, `${lead} early`),
      tone: "danger",
      alert: true,
    };
  }
  const status = paceDisplayStatus(pace, window.resetsAt);
  const delta = overPlan(pace);
  const amount = delta === null ? null : planPoints(delta, language);
  const detail = amount
    ? text(language, `현재 계획 +${amount}`, `+${amount} vs plan now`)
    : undefined;
  if (status === "earlyRisk")
    return {
      text: text(
        language,
        "초기 추정 · 조기 소진 가능",
        "May run out early (estimate)",
      ),
      tone: "warn",
      alert: false,
      detail,
    };
  const left = pace?.currentSegmentRemainingPercent;
  const end = pace?.currentSegmentEndsAt;
  if (left != null && Number.isFinite(left) && end != null) {
    const points = planPoints(Math.abs(left), language);
    if (left < 0)
      return {
        text: text(language, `${points} 당겨씀`, `${points} borrowed`),
        tone: "warn",
        alert: false,
        detail,
        glyph: "borrow",
      };
    const clock = formatClockHour(end, language);
    return {
      text: text(
        language,
        `${clock}까지 ${points} 여유`,
        `${points} left till ${clock}`,
      ),
      tone: detail
        ? "warn"
        : paceTone(window, pace) === "normal" && status === "safe"
          ? "ok"
          : "muted",
      alert: false,
      detail,
    };
  }
  if (detail) return { text: detail, tone: "warn", alert: false };
  switch (status) {
    case "collecting":
      return {
        text: text(language, "관측 중", "Observing"),
        tone: "muted",
        alert: false,
      };
    case "planExceeded":
      return {
        text: text(language, "계획 초과", "Over plan"),
        tone: "warn",
        alert: false,
      };
    case "safe":
      return paceTone(window, pace) === "normal"
        ? { text: text(language, "충분", "Enough"), tone: "ok", alert: false }
        : {
            text: text(language, "초기 추정", "Early estimate"),
            tone: "muted",
            alert: false,
            glyph: "none",
          };
    default:
      return {
        text: text(language, "예측 준비 중", "Preparing forecast"),
        tone: "muted",
        alert: false,
      };
  }
}

export function windowVerdict(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
  language: Language,
) {
  return isShortWindow(window)
    ? shortWindowVerdict(window, pace, updatedAt, language)
    : longWindowAction(window, pace, language);
}

/* ------------------------------------------------------------------ */
/* Provider-level helpers                                              */
/* ------------------------------------------------------------------ */

export function providerUpdatedAt(
  provider: ProviderUsageState,
  updatedAtByProvider: Partial<Record<string, number>>,
) {
  return (
    updatedAtByProvider[provider.provider] ?? provider.lastSuccessfulAt ?? null
  );
}

/**
 * The weekly window shown in the Middle `7d` chip. Prefers the weekly window of the
 * same model group as the lane's representative window, then the most constrained one.
 */
export function weeklyChipWindow(
  provider: ProviderUsageState,
  representative: UsageWindow | null,
): UsageWindow | null {
  const weekly = provider.windows.filter(
    (window) =>
      !isLunaReserve(window) &&
      isWeeklyWindow(window) &&
      !isUntouchedWindow(window) &&
      window.remainingPercent !== null,
  );
  if (weekly.length === 0) return null;
  const sameGroup = representative?.scopeLabel
    ? weekly.find((window) => window.scopeLabel === representative.scopeLabel)
    : undefined;
  if (sameGroup) return sameGroup;
  return [...weekly].sort(
    (left, right) =>
      (left.remainingPercent ?? 100) - (right.remainingPercent ?? 100),
  )[0];
}

export function forecastBasisLabel(
  pace: PaceWindowView | undefined,
  language: Language,
) {
  if (!pace || pace.forecastBasis === "unavailable") return null;
  if (pace.forecastConfidence === "collecting") {
    return text(
      language,
      `관측 ${formatObservedDuration(pace.observedSeconds, language)}`,
      `Observing ${formatObservedDuration(pace.observedSeconds, language)}`,
    );
  }
  if (pace.forecastBasis === "recent") {
    return text(
      language,
      `최근 ${formatObservedDuration(pace.observedSeconds, language)} 속도`,
      `Last ${formatObservedDuration(pace.observedSeconds, language)} pace`,
    );
  }
  return text(language, "누적 평균 속도", "Period-average pace");
}

export function confidenceLabel(
  pace: PaceWindowView | undefined,
  language: Language,
) {
  switch (pace?.forecastConfidence) {
    case "confirmed":
      return text(language, "확정", "Confirmed");
    case "provisional":
      return text(language, "초기 추정", "Early estimate");
    case "collecting":
      return text(language, "관측 중", "Observing");
    default:
      return text(language, "예측 불가", "Unavailable");
  }
}

export function otherWeeklyWarning(
  provider: ProviderUsageState,
  featured: UsageWindow,
  pace: PaceViewState,
  language: Language,
) {
  if (provider.fallbackActive) return "";
  for (const w of provider.windows) {
    if (
      w.freshness === "stale" ||
      w.id === featured.id ||
      w.windowDurationMins !== 10080 ||
      isLunaReserve(w)
    )
      continue;
    const pw = pace.windows.find((item) => item.windowId === w.id);
    if (
      w.remainingPercent !== 0 &&
      !hasConfirmedEarlyExhaustion(pw, w.resetsAt)
    )
      continue;
    const value = percentText(w.remainingPercent);
    const action = verdictPhrase(longWindowAction(w, pw, language));
    return text(
      language,
      ` · 주간 ${value} 남음 · ${action}`,
      ` · Weekly ${value} remaining · ${action}`,
    );
  }
  return "";
}
