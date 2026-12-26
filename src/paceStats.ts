import { text } from "./i18n";
import {
  confidenceLabel,
  planPoints,
  PLAN_GRACE_PERCENT_POINTS,
  formatClockHour,
  formatObservedDuration,
} from "./pace";
import type { Language, PaceWindowView } from "./types";
import { sessionReportedLabel } from "./usage";

/** One evidence tile in the Large lane drawer (kept short: ~90px wide). */
export interface StatProps {
  label: string;
  value: string;
  detail?: string | null;
  tone?: "neutral" | "ok" | "warn" | "danger" | "muted";
}

function signedPoints(value: number, language: Language) {
  const rounded = Math.round(value * 10) / 10;
  const sign = rounded > 0 ? "+" : rounded < 0 ? "−" : "±";
  return text(
    language,
    `${sign}${Math.abs(rounded)}%p`,
    `${sign}${Math.abs(rounded)} pp`,
  );
}

/**
 * Always three evidence tiles so 5h and 7d cards line up:
 * - long windows: plan variance · segment headroom/overrun · at reset
 * - short windows: forecast basis · at reset · confidence
 */
export function cardStats(
  pace: PaceWindowView | undefined,
  short: boolean,
  sessionReported: boolean,
  language: Language,
): StatProps[] {
  const pending = (label: string): StatProps => ({
    label,
    value: "—",
    detail: sessionReported
      ? sessionReportedLabel(language)
      : text(language, "관측 중", "Observing"),
    tone: "muted",
  });

  const forecastReady =
    !sessionReported &&
    pace !== undefined &&
    pace.forecastConfidence !== "collecting" &&
    pace.forecastConfidence !== "unavailable";
  const atResetLabel = text(language, "리셋 때 예상", "At reset");
  let atReset: StatProps = pending(atResetLabel);
  const projectedRemaining = pace?.projectedRemainingAtReset;
  if (
    forecastReady &&
    projectedRemaining !== null &&
    projectedRemaining !== undefined
  ) {
    const projectedUsed =
      pace?.projectedEndPercent !== null &&
      pace?.projectedEndPercent !== undefined
        ? Math.min(100, pace.projectedEndPercent)
        : null;
    atReset = {
      label: atResetLabel,
      value: text(
        language,
        `${Math.round(projectedRemaining)}% 남음`,
        `${Math.round(projectedRemaining)}% left`,
      ),
      detail:
        projectedUsed !== null
          ? text(
              language,
              `사용률 ${Math.round(projectedUsed)}%`,
              `${Math.round(projectedUsed)}% used`,
            )
          : null,
      tone:
        pace?.forecastConfidence === "provisional"
          ? projectedRemaining <= 0
            ? "warn"
            : "muted"
          : projectedRemaining <= 0 && pace?.status === "exhaustionRisk"
            ? "danger"
            : "ok",
    };
  }

  if (short) {
    const basisReady =
      !sessionReported &&
      pace !== undefined &&
      pace.forecastConfidence !== "collecting" &&
      (pace.forecastBasis === "recent" ||
        pace.forecastBasis === "periodAverage");
    return [
      basisReady
        ? {
            label: text(language, "예측 근거", "Basis"),
            value:
              pace.forecastBasis === "recent"
                ? text(
                    language,
                    `최근 ${formatObservedDuration(pace.observedSeconds, language)}`,
                    `Last ${formatObservedDuration(pace.observedSeconds, language)}`,
                  )
                : text(language, "누적 평균", "Period average"),
            detail:
              pace.forecastBasis === "recent"
                ? text(language, "관측 속도 기준", "Observed pace")
                : text(language, "창 시작 이후 평균", "Since start"),
            tone: "neutral",
          }
        : pending(text(language, "예측 근거", "Basis")),
      atReset,
      {
        label: text(language, "신뢰도", "Confidence"),
        value: confidenceLabel(pace, language),
        detail:
          pace?.forecastConfidence === "confirmed"
            ? text(language, "충분히 관측됨", "Well observed")
            : pace?.forecastConfidence === "provisional"
              ? text(language, "관측 더 필요", "Needs more data")
              : null,
        tone:
          pace?.forecastConfidence === "confirmed"
            ? "ok"
            : pace?.forecastConfidence === "provisional"
              ? "warn"
              : "muted",
      },
    ];
  }

  const deltaLabel = text(language, "현재 계획 편차", "Plan variance now");
  const delta = pace?.planDeltaPercentPoints;
  const variance: StatProps =
    delta !== null && delta !== undefined && !sessionReported
      ? {
          label: deltaLabel,
          value: signedPoints(delta, language),
          detail:
            delta > PLAN_GRACE_PERCENT_POINTS
              ? text(language, "계획 초과", "Over plan")
              : delta < -PLAN_GRACE_PERCENT_POINTS
                ? text(language, "계획보다 여유", "Under plan")
                : text(language, "계획대로", "On plan"),
          tone:
            delta > PLAN_GRACE_PERCENT_POINTS
              ? "warn"
              : delta < -PLAN_GRACE_PERCENT_POINTS
                ? "ok"
                : "neutral",
        }
      : pending(deltaLabel);

  const segment = pace?.currentSegmentRemainingPercent;
  const segmentEndsAt = pace?.currentSegmentEndsAt;
  let segmentStat: StatProps = pending(
    text(language, "현재 구간 여유", "Segment left"),
  );
  if (
    segment !== null &&
    segment !== undefined &&
    segmentEndsAt !== null &&
    segmentEndsAt !== undefined &&
    !sessionReported
  ) {
    const clock = formatClockHour(segmentEndsAt, language);
    segmentStat =
      segment >= 0
        ? {
            label: text(language, "현재 구간 여유", "Segment left"),
            value: planPoints(segment, language),
            detail: text(language, `${clock}까지 여유`, `Until ${clock}`),
            tone: "ok",
          }
        : {
            label: text(language, "현재 구간 초과", "Segment over"),
            value: planPoints(Math.abs(segment), language),
            detail: text(language, "다음 구간 몫 사용", "From later days"),
            tone: "warn",
          };
  }
  return [variance, segmentStat, atReset];
}
