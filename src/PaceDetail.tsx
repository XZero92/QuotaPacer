import { useState } from "react";
import { text, useLanguage } from "./i18n";
import {
  allocationOverrunPieces,
  clampPercent,
  confidenceLabel,
  formatClockHour,
  formatLeadDuration,
  formatObservedDuration,
  formatPlanDifference,
  formatSegmentRange,
  formatWeekdayTime,
  hasEarlyExhaustion,
  isShortWindow,
  isUntouchedWindow,
  paceDisplayStatus,
  paceGaugeModel,
  planColorStage,
  planColorStageLabel,
  providerUpdatedAt,
  resetCountdown,
  weekdayLabel,
  windowVerdict,
  type PaceDisplayStatus,
  type Verdict,
} from "./pace";
import { PaceGauge } from "./PaceGauge";
import { VerdictText } from "./Overlay";
import { ProviderIcon } from "./ProviderIcon";
import type {
  Language,
  PacePlanBreakdownView,
  PaceViewState,
  PaceWindowView,
  ProviderId,
  ProviderUsageState,
  UsageViewState,
  UsageWindow,
} from "./types";
import {
  displayPercent,
  enabledProviders,
  extraUsageBadgeLabel,
  formatWindowDuration,
  isLunaReserve,
  localizedConnectionTitle,
  localizedIssueDetail,
  providerDisplayName,
  sessionReportedLabel,
  shortGroupLabel,
  sortedLargeWindows,
  staleLabel,
} from "./usage";

function percent(value: number | null | undefined) {
  const display = displayPercent(value);
  return display === null ? "—" : `${display}%`;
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

function detailWindowTitle(window: UsageWindow, language: Language) {
  const duration = formatWindowDuration(window.windowDurationMins, language);
  if (isLunaReserve(window)) return `Luna Reserve · ${duration}`;
  if (
    (window.scope === "modelGroup" || window.scope === "model") &&
    window.scopeLabel
  ) {
    return `${shortGroupLabel(window.scopeLabel)} · ${duration}`;
  }
  return duration;
}

/* ------------------------------------------------------------------ */

function GaugeLegend() {
  const language = useLanguage();
  return (
    <ul
      className="gauge-legend"
      aria-label={text(language, "게이지 읽는 법", "How to read the gauge")}
    >
      <li>
        <i className="swatch swatch-safe" aria-hidden="true" />
        {text(language, "리셋 때 남을 몫", "Left at reset")}
      </li>
      <li>
        <i className="swatch swatch-hatch" aria-hidden="true" />
        {text(language, "현재 속도의 예상 소모", "Projected use at this pace")}
      </li>
      <li>
        <i className="swatch swatch-borrow" aria-hidden="true" />
        {text(language, "계획보다 당겨 쓴 폭", "Borrowed ahead of plan")}
      </li>
      <li>
        <i className="swatch swatch-plan" aria-hidden="true" />
        {text(language, "지금 계획상 남아야 할 양", "Plan for right now")}
      </li>
    </ul>
  );
}

function Stat({
  label,
  value,
  detail,
  tone = "neutral",
}: {
  label: string;
  value: string;
  detail?: string | null;
  tone?: "neutral" | "ok" | "warn" | "danger" | "muted";
}) {
  return (
    <div className={`detail-stat tone-${tone}`}>
      <span className="detail-stat-label">{label}</span>
      <strong className="detail-stat-value">{value}</strong>
      {detail && <span className="detail-stat-detail">{detail}</span>}
    </div>
  );
}

function WeeklyAllocationGauge({
  window,
  pace,
  breakdown,
}: {
  window: UsageWindow;
  pace: PaceWindowView;
  breakdown: PacePlanBreakdownView;
}) {
  const language = useLanguage();
  const usedPercent = clampPercent(
    window.usedPercent ?? 100 - (window.remainingPercent ?? 100),
  );
  const plannedPercent = pace.plannedUsedPercent ?? 0;
  const delta = pace.planDeltaPercentPoints ?? usedPercent - plannedPercent;
  const stage = planColorStage(delta, plannedPercent, breakdown);
  const overrun = allocationOverrunPieces(
    usedPercent,
    plannedPercent,
    breakdown,
  );
  const current = breakdown.segments[breakdown.currentSegmentIndex];
  const range = current
    ? formatSegmentRange(current.startsAt, current.endsAt, language)
    : null;

  return (
    <section className="allocation">
      <header className="detail-subhead">
        <span>
          {text(language, "요일별 주간 배분", "Weekly allocation by day")}
        </span>
        {range && (
          <span className="allocation-range">
            {text(language, `현재 구간 ${range}`, `Current segment ${range}`)}
          </span>
        )}
      </header>
      <div className="allocation-days" aria-hidden="true">
        {breakdown.segments.map((segment, index) => (
          <span
            key={segment.startsAt}
            className={`allocation-day ${index === breakdown.currentSegmentIndex ? "is-current" : ""} ${index < breakdown.currentSegmentIndex ? "is-past" : ""}`}
            style={{ flexBasis: `${segment.allocationPercent}%` }}
          >
            {segment.allocationPercent > 0 && (
              <>
                <b>{weekdayLabel(segment.startsAt, language)}</b>
                <small>{Math.round(segment.allocationPercent)}%</small>
              </>
            )}
          </span>
        ))}
      </div>
      <div
        className="allocation-track"
        role="img"
        aria-label={text(
          language,
          `요일별 계획 배분. 지금까지 ${Math.round(usedPercent)}% 사용, 현재 계획선 ${Math.round(plannedPercent)}%, ${formatPlanDifference(delta, language)}, ${planColorStageLabel(stage, language)}`,
          `Plan allocation by day. ${Math.round(usedPercent)}% used so far, current plan line ${Math.round(plannedPercent)}%, ${formatPlanDifference(delta, language)}, ${planColorStageLabel(stage, language)}`,
        )}
      >
        {breakdown.segments.map((segment, index) => {
          const left =
            index === 0 ? 0 : breakdown.segments[index - 1].cumulativePercent;
          return (
            <span
              key={`${segment.startsAt}-segment`}
              className={`allocation-segment ${index < breakdown.currentSegmentIndex ? "is-past" : index === breakdown.currentSegmentIndex ? "is-current" : "is-future"}`}
              style={{
                left: `${left}%`,
                width: `${segment.allocationPercent}%`,
              }}
            />
          );
        })}
        <span
          className="allocation-used"
          style={{ width: `${Math.min(usedPercent, plannedPercent)}%` }}
        />
        {overrun.map((piece, index) => (
          <span
            key={`${piece.stage}-${index}`}
            className={`allocation-overrun stage-${piece.stage}`}
            style={{ left: `${piece.left}%`, width: `${piece.width}%` }}
          />
        ))}
        {breakdown.segments.slice(0, -1).map((segment) => (
          <i
            key={`${segment.startsAt}-boundary`}
            className="allocation-boundary"
            style={{ left: `${segment.cumulativePercent}%` }}
          />
        ))}
        <i className="allocation-plan" style={{ left: `${plannedPercent}%` }} />
      </div>
      <div className="allocation-scale" aria-hidden="true">
        <span>{text(language, "누적 사용 0%", "Used 0%")}</span>
        <span className={`allocation-verdict stage-${stage}`}>
          {formatPlanDifference(delta, language)} ·{" "}
          {planColorStageLabel(stage, language)}
        </span>
        <span>100%</span>
      </div>
    </section>
  );
}

function ForecastTimeline({
  window,
  pace,
  updatedAt,
  status,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  status: PaceDisplayStatus;
}) {
  const language = useLanguage();
  const durationSeconds = (window.windowDurationMins ?? 0) * 60;
  const resetsAt = window.resetsAt;
  if (resetsAt === null || durationSeconds <= 0 || updatedAt === null)
    return null;
  const startsAt = resetsAt - durationSeconds;
  const position = (timestamp: number) =>
    clampPercent(((timestamp - startsAt) / durationSeconds) * 100);
  const nowAt = position(updatedAt);
  const exhaustionAt =
    hasEarlyExhaustion(pace, resetsAt) && pace?.projectedExhaustionAt
      ? pace.projectedExhaustionAt
      : null;
  const exhaustion = exhaustionAt !== null ? position(exhaustionAt) : null;
  const tone =
    status === "exhaustionRisk"
      ? "danger"
      : status === "earlyRisk"
        ? "warn"
        : "ok";
  const timeFormat = (timestamp: number) =>
    isShortWindow(window)
      ? formatClockHour(timestamp, language)
      : formatWeekdayTime(timestamp, language);
  const clockFormat = (timestamp: number) =>
    isShortWindow(window)
      ? formatWeekdayTime(timestamp, language).split(" ").slice(1).join(" ")
      : formatWeekdayTime(timestamp, language);

  const track = (
    <div className={`timeline tone-${tone}`}>
      <div
        className="timeline-track"
        role="img"
        aria-label={
          exhaustionAt !== null
            ? text(
                language,
                `지금부터 ${timeFormat(exhaustionAt)} 소진 예상, ${timeFormat(resetsAt)} 초기화`,
                `From now, expected to run out ${timeFormat(exhaustionAt)}, resets ${timeFormat(resetsAt)}`,
              )
            : text(
                language,
                `${timeFormat(startsAt)} 시작, 지금 ${Math.round(nowAt)}% 지점, ${timeFormat(resetsAt)} 초기화`,
                `Started ${timeFormat(startsAt)}, now ${Math.round(nowAt)}% through, resets ${timeFormat(resetsAt)}`,
              )
        }
      >
        <span className="timeline-elapsed" style={{ width: `${nowAt}%` }} />
        {exhaustion !== null && (
          <span
            className="timeline-runway"
            style={{
              left: `${nowAt}%`,
              width: `${Math.max(0, exhaustion - nowAt)}%`,
            }}
          />
        )}
        <i className="timeline-now" style={{ left: `${nowAt}%` }} />
        {exhaustion !== null && (
          <i
            className="timeline-exhaustion"
            style={{ left: `${exhaustion}%` }}
          />
        )}
      </div>
      <div className="timeline-labels" aria-hidden="true">
        <span>{timeFormat(startsAt)}</span>
        <span className="timeline-now-label" style={{ left: `${nowAt}%` }}>
          {text(language, "지금", "Now")}
        </span>
        {exhaustionAt !== null && exhaustion !== null && (
          <span
            className="timeline-exhaustion-label"
            style={{ left: `${exhaustion}%` }}
          >
            {text(
              language,
              `${timeFormat(exhaustionAt)} 소진`,
              `Out ${timeFormat(exhaustionAt)}`,
            )}
          </span>
        )}
        <span>
          {text(
            language,
            `${timeFormat(resetsAt)} 리셋`,
            `Reset ${timeFormat(resetsAt)}`,
          )}
        </span>
      </div>
    </div>
  );

  if (exhaustionAt === null) return track;

  // Run-out before reset: lift the three moments into a highlighted box.
  const lead = formatLeadDuration(resetsAt - exhaustionAt, language);
  return (
    <div className={`timeline-risk tone-${tone}`}>
      <ol
        className="timeline-milestones"
        aria-label={text(
          language,
          "현재, 소진 예상, 리셋 시각",
          "Now, expected run-out and reset",
        )}
      >
        <li>
          <span>{text(language, "현재", "Now")}</span>
          <strong>{clockFormat(updatedAt)}</strong>
        </li>
        <li className="is-exhaustion">
          <span>{text(language, "소진 예상", "Runs out")}</span>
          <strong>{clockFormat(exhaustionAt)}</strong>
          <small>
            {text(language, `리셋보다 ${lead} 일찍`, `${lead} before reset`)}
          </small>
        </li>
        <li>
          <span>{text(language, "리셋", "Reset")}</span>
          <strong>{clockFormat(resetsAt)}</strong>
        </li>
      </ol>
      {track}
    </div>
  );
}

type StatProps = Parameters<typeof Stat>[0];

/**
 * Always three evidence tiles so 5h and 7d cards line up:
 * - long windows: plan variance · segment headroom/overrun · at reset
 * - short windows: forecast basis · at reset · confidence
 */
function cardStats(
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
        projectedRemaining <= 0
          ? "danger"
          : projectedRemaining < 15
            ? "warn"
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
                : text(language, "창 시작 이후 평균", "Since the window began"),
            tone: "neutral",
          }
        : pending(text(language, "예측 근거", "Basis")),
      atReset,
      {
        label: text(language, "신뢰도", "Confidence"),
        value: confidenceLabel(pace, language),
        detail:
          pace?.forecastConfidence === "confirmed"
            ? text(language, "충분히 관측됨", "Enough observations")
            : pace?.forecastConfidence === "provisional"
              ? text(language, "관측이 더 필요함", "Needs more data")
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

  const deltaLabel = text(language, "계획 편차", "Plan variance");
  const delta = pace?.planDeltaPercentPoints;
  const variance: StatProps =
    delta !== null && delta !== undefined && !sessionReported
      ? {
          label: deltaLabel,
          value: signedPoints(delta, language),
          detail: formatPlanDifference(delta, language),
          tone: delta > 1 ? "warn" : delta < -1 ? "ok" : "neutral",
        }
      : pending(deltaLabel);

  const segment = pace?.currentSegmentRemainingPercent;
  const segmentEndsAt = pace?.currentSegmentEndsAt;
  let segmentStat: StatProps = pending(
    text(language, "현재 구간 여유", "Segment headroom"),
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
      segment > -0.5
        ? {
            label: text(language, "현재 구간 여유", "Segment headroom"),
            value: `${Math.max(0, Math.round(segment))}%`,
            detail: text(
              language,
              `${clock}까지 쓸 수 있는 몫`,
              `Usable until ${clock}`,
            ),
            tone: "ok",
          }
        : {
            label: text(language, "현재 구간 초과", "Segment overrun"),
            value: text(
              language,
              `${Math.round(Math.abs(segment))}%p`,
              `${Math.round(Math.abs(segment))} pp`,
            ),
            detail: text(
              language,
              "다음 구간에서 당겨 씀",
              "Borrowed from later segments",
            ),
            tone: "warn",
          };
  }
  return [variance, segmentStat, atReset];
}

function WindowCard({
  window,
  pace,
  updatedAt,
  fallbackActive = false,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  fallbackActive?: boolean;
}) {
  const language = useLanguage();
  const short = isShortWindow(window);
  const reserve = isLunaReserve(window);
  const model = paceGaugeModel(window, pace);
  const status = paceDisplayStatus(pace, window.resetsAt);
  const verdict: Verdict = reserve
    ? {
        text: fallbackActive
          ? text(language, "Luna 전용 · 지금 사용 중", "Luna only · in use now")
          : text(
              language,
              "Luna 전용 · 일반 한도 소진 후 사용",
              "Luna only · used after regular limits run out",
            ),
        tone: "muted" as const,
        alert: false,
      }
    : windowVerdict(window, pace, updatedAt, language);
  const remaining = window.remainingPercent;
  const reset =
    window.resetsAt === null
      ? text(language, "리셋 시각 미정", "Reset time unknown")
      : short
        ? resetCountdown(window.resetsAt, updatedAt, language)
        : text(
            language,
            `${formatWeekdayTime(window.resetsAt, language)} 리셋`,
            `Resets ${formatWeekdayTime(window.resetsAt, language)}`,
          );
  const sessionReported = window.freshness === "sessionReported";

  const stats = reserve
    ? []
    : cardStats(pace, short, sessionReported, language);

  const durationHours = (window.windowDurationMins ?? 0) / 60;
  const elapsedHours =
    window.resetsAt !== null && updatedAt !== null && durationHours > 0
      ? Math.max(0, durationHours - (window.resetsAt - updatedAt) / 3600)
      : null;
  const usedPercent =
    window.usedPercent ?? (remaining === null ? null : 100 - remaining);
  const averageRate =
    elapsedHours !== null && elapsedHours > 0.05 && usedPercent !== null
      ? usedPercent / elapsedHours
      : null;
  const forecastRate =
    pace?.projectedEndPercent !== null &&
    pace?.projectedEndPercent !== undefined &&
    window.resetsAt !== null &&
    updatedAt !== null &&
    window.resetsAt > updatedAt &&
    usedPercent !== null
      ? (pace.projectedEndPercent - usedPercent) /
        ((window.resetsAt - updatedAt) / 3600)
      : null;
  const rate = (value: number) =>
    text(
      language,
      `시간당 ${value.toFixed(value < 1 ? 2 : 1)}%p`,
      `${value.toFixed(value < 1 ? 2 : 1)} pp/h`,
    );
  const basisText =
    pace?.forecastBasis === "recent"
      ? text(
          language,
          `최근 ${formatObservedDuration(pace.observedSeconds, language)} 관측 속도`,
          `Pace over the last ${formatObservedDuration(pace.observedSeconds, language)}`,
        )
      : pace?.forecastBasis === "periodAverage"
        ? text(
            language,
            "창 시작 이후 누적 평균 속도",
            "Average pace since the window started",
          )
        : text(language, "예측 근거 없음", "No forecast basis yet");

  return (
    <article
      className={`detail-card status-${status} ${sessionReported ? "is-session" : ""}`}
    >
      <header className="detail-card-head">
        <div className="detail-card-title">
          <h3>{detailWindowTitle(window, language)}</h3>
          <VerdictText verdict={verdict} withDetail />
        </div>
        <div className="detail-card-value">
          <strong className={`tone-text-${model.tone}`}>
            {percent(remaining)}
          </strong>
          <span>{text(language, "남음", "left")}</span>
        </div>
      </header>
      <PaceGauge model={model} size="large" />
      <div className="detail-card-reset">
        <span>{reset}</span>
        {sessionReported && (
          <span className="detail-badge">{sessionReportedLabel(language)}</span>
        )}
      </div>
      {stats.length > 0 && (
        <div className="detail-stats">
          {stats.map((stat) => (
            <Stat key={stat.label} {...stat} />
          ))}
        </div>
      )}
      {!reserve &&
        pace?.planBreakdown?.kind === "weekly" &&
        pace.plannedUsedPercent !== null && (
          <WeeklyAllocationGauge
            window={window}
            pace={pace}
            breakdown={pace.planBreakdown}
          />
        )}
      {!reserve && window.resetsAt !== null && (
        <section className="forecast">
          <header className="detail-subhead">
            <span>
              {text(
                language,
                "예측 근거와 타임라인",
                "Forecast basis and timeline",
              )}
            </span>
            <span
              className={`confidence confidence-${pace?.forecastConfidence ?? "unavailable"}`}
            >
              {confidenceLabel(pace, language)}
            </span>
          </header>
          <dl className="forecast-facts">
            {!short && (
              <div>
                <dt>{text(language, "예측 기준", "Basis")}</dt>
                <dd>
                  {sessionReported ? sessionReportedLabel(language) : basisText}
                </dd>
              </div>
            )}
            {forecastRate !== null && !sessionReported && (
              <div>
                <dt>{text(language, "예측 속도", "Forecast pace")}</dt>
                <dd>{rate(Math.max(0, forecastRate))}</dd>
              </div>
            )}
            {averageRate !== null && (
              <div>
                <dt>{text(language, "누적 평균", "Period average")}</dt>
                <dd>{rate(averageRate)}</dd>
              </div>
            )}
          </dl>
          <ForecastTimeline
            window={window}
            pace={pace}
            updatedAt={updatedAt}
            status={status}
          />
        </section>
      )}
    </article>
  );
}

function ProviderDetail({
  providerState,
  pace,
  onOpenSettings,
}: {
  providerState: ProviderUsageState;
  pace: PaceViewState;
  onOpenSettings: () => void;
}) {
  const language = useLanguage();
  const updatedAt = providerUpdatedAt(providerState, pace.updatedAtByProvider);
  const paceByWindow = new Map(
    pace.windows.map((window) => [window.windowId, window]),
  );
  const windows = sortedLargeWindows(providerState.windows).filter(
    (window) => window.remainingPercent !== null,
  );
  const active = windows.filter((window) => !isUntouchedWindow(window));
  const untouched = windows.filter(isUntouchedWindow);
  const extraLabel = extraUsageBadgeLabel(providerState.extraUsage, language);
  const healthy =
    providerState.connection === "ready" ||
    providerState.connection === "stale";

  return (
    <section className={`detail-provider provider-${providerState.provider}`}>
      <header className="detail-provider-head">
        <h2>
          <ProviderIcon provider={providerState.provider} size={18} />
          {providerDisplayName(providerState.provider)}
        </h2>
        <div className="detail-provider-meta">
          {extraLabel && (
            <span
              className={`extra-usage-chip status-${providerState.extraUsage}`}
            >
              {extraLabel}
            </span>
          )}
          {providerState.connection === "stale" ? (
            <span className="detail-freshness is-stale">
              {staleLabel(
                providerState.lastSuccessfulAt,
                updatedAt ? updatedAt * 1000 : undefined,
                language,
              )}
            </span>
          ) : updatedAt !== null && healthy ? (
            <span className="detail-freshness">
              {text(
                language,
                `${formatClockHour(updatedAt, language)} 기준`,
                `As of ${formatClockHour(updatedAt, language)}`,
              )}
            </span>
          ) : null}
        </div>
      </header>
      {!healthy || windows.length === 0 ? (
        <div className="detail-status">
          <strong>
            {localizedConnectionTitle(
              providerState.provider,
              providerState.connection,
              language,
            )}
          </strong>
          <p>
            {localizedIssueDetail(
              providerState.provider,
              providerState.connection,
              providerState.issueCode,
              providerState.errorMessage,
              language,
            )}
          </p>
          <button
            type="button"
            className="soft-button"
            onClick={onOpenSettings}
          >
            {text(language, "설정에서 확인", "Review in Settings")}
          </button>
        </div>
      ) : (
        <div className="detail-cards">
          {active.map((window) => (
            <WindowCard
              key={window.id}
              window={window}
              pace={paceByWindow.get(window.id)}
              updatedAt={updatedAt}
              fallbackActive={providerState.fallbackActive}
            />
          ))}
          {untouched.length > 0 && (
            <p className="detail-untouched">
              {text(
                language,
                `${[...new Set(untouched.map((window) => shortGroupLabel(window.scopeLabel ?? "")))].join(", ")} 모델 · 미사용 (100%, 리셋 대기 없음)`,
                `${[...new Set(untouched.map((window) => shortGroupLabel(window.scopeLabel ?? "")))].join(", ")} models · unused (100%, no reset pending)`,
              )}
            </p>
          )}
        </div>
      )}
    </section>
  );
}

export function PaceDetailView({
  usage,
  pace,
  onOpenSettings,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  onOpenSettings: () => void;
}) {
  const language = useLanguage();
  const providers = enabledProviders(usage);
  const [filter, setFilter] = useState<ProviderId | "all">("all");
  const activeFilter =
    filter !== "all" && providers.some((item) => item.provider === filter)
      ? filter
      : "all";
  const shown =
    activeFilter === "all"
      ? providers
      : providers.filter((item) => item.provider === activeFilter);
  return (
    <div className="pace-detail">
      <header className="pace-detail-header">
        <div>
          <h1>{text(language, "페이스 상세", "Pace details")}</h1>
          <p>
            {text(
              language,
              "서비스별 창마다 남은 양, 계획 대비 위치, 예측 근거를 보여줍니다.",
              "Remaining usage, position against your plan, and forecast basis for every window.",
            )}
          </p>
        </div>
        <button
          type="button"
          className="primary-button"
          onClick={onOpenSettings}
        >
          {text(language, "페이스 설정 열기", "Open pace settings")}
        </button>
      </header>
      {providers.length >= 2 && (
        <nav
          className="detail-filter"
          aria-label={text(language, "서비스 필터", "Service filter")}
        >
          <button
            type="button"
            className={`detail-filter-tab ${activeFilter === "all" ? "is-active" : ""}`}
            aria-pressed={activeFilter === "all"}
            onClick={() => setFilter("all")}
          >
            {text(language, "전체", "All")}
            <small aria-hidden="true">{providers.length}</small>
          </button>
          {providers.map((item) => (
            <button
              key={item.provider}
              type="button"
              className={`detail-filter-tab ${activeFilter === item.provider ? "is-active" : ""}`}
              aria-pressed={activeFilter === item.provider}
              onClick={() => setFilter(item.provider)}
            >
              <ProviderIcon provider={item.provider} size={16} />
              {providerDisplayName(item.provider)}
            </button>
          ))}
        </nav>
      )}
      <GaugeLegend />
      {providers.length === 0 ? (
        <div className="detail-empty">
          <strong>
            {text(
              language,
              "연결된 서비스가 없습니다",
              "No connected services",
            )}
          </strong>
          <p>
            {text(
              language,
              "설정에서 AI 서비스를 켜면 이곳에 창별 페이스가 표시됩니다.",
              "Turn on an AI service in Settings to see per-window pace here.",
            )}
          </p>
        </div>
      ) : (
        shown.map((providerState) => (
          <ProviderDetail
            key={providerState.provider}
            providerState={providerState}
            pace={pace}
            onOpenSettings={onOpenSettings}
          />
        ))
      )}
    </div>
  );
}
