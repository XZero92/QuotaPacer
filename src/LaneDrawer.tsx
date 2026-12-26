import { type PointerEvent, useId, useState } from "react";
import { text, useLanguage } from "./i18n";
import {
  allocationOverrunPieces,
  clampPercent,
  confidenceLabel,
  formatClockHour,
  formatLeadDuration,
  formatObservedDuration,
  formatSegmentRange,
  formatWeekdayTime,
  hasEarlyExhaustion,
  isShortWindow,
  paceDisplayStatus,
  planColorStage,
  planColorStageLabel,
  providerUpdatedAt,
  weekdayLabel,
} from "./pace";
import { cardStats } from "./paceStats";
import type {
  Language,
  PacePlanBreakdownView,
  PaceViewState,
  PaceWindowView,
  UsageViewState,
  UsageWindow,
} from "./types";
import {
  laneWindowLabel,
  providerDisplayName,
  sessionReportedLabel,
} from "./usage";

/**
 * Full C1 content for one Large lane, drawn by the lane-popover window right
 * under (or above) the clicked lane. It carries everything the lane itself does
 * not show — evidence tiles, the weekly allocation, the forecast basis and
 * pace, and the reset timeline (or the run-out box) — at one of four fixed
 * heights, so Rust can size and place the popover before it is shown:
 *
 *   short  = 20 + S66 + R18 + T28 + F18 + 3×8 = 174   (risk: K80 → 226)
 *   long   = 20 + S66 + A66 + B40 + T28 + F18 + 4×8 = 270   (risk: K80 → 322)
 *
 * Every block has a fixed CSS height; pending data renders muted, never shorter.
 */
export const LANE_DRAWER_HEIGHTS = {
  short: 174,
  shortRisk: 226,
  long: 270,
  longRisk: 322,
} as const;

export interface DrawerShape {
  /** Long (weekly) windows add the allocation and basis blocks. */
  long: boolean;
  /** Forecast to run out before reset: the timeline becomes the run-out box. */
  risk: boolean;
}

export function laneDrawerHeight({ long, risk }: DrawerShape) {
  if (long)
    return risk ? LANE_DRAWER_HEIGHTS.longRisk : LANE_DRAWER_HEIGHTS.long;
  return risk ? LANE_DRAWER_HEIGHTS.shortRisk : LANE_DRAWER_HEIGHTS.short;
}

interface DrawerTimeline {
  startsAt: number;
  resetsAt: number;
  updatedAt: number;
  nowAt: number;
  exhaustionAt: number | null;
  exhaustion: number | null;
}

function drawerTimeline(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
): DrawerTimeline | null {
  const durationSeconds = (window.windowDurationMins ?? 0) * 60;
  const resetsAt = window.resetsAt;
  if (resetsAt === null || durationSeconds <= 0 || updatedAt === null)
    return null;
  const startsAt = resetsAt - durationSeconds;
  const at = (timestamp: number) =>
    clampPercent(((timestamp - startsAt) / durationSeconds) * 100);
  const exhaustionAt =
    hasEarlyExhaustion(pace, resetsAt) && pace?.projectedExhaustionAt
      ? pace.projectedExhaustionAt
      : null;
  return {
    startsAt,
    resetsAt,
    updatedAt,
    nowAt: at(updatedAt),
    exhaustionAt,
    exhaustion: exhaustionAt === null ? null : at(exhaustionAt),
  };
}

export function drawerShape(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
): DrawerShape {
  return {
    long: !isShortWindow(window),
    risk: drawerTimeline(window, pace, updatedAt)?.exhaustionAt != null,
  };
}

/** Height of the drawer for one window id (0 when the window is gone). */
export function laneDrawerHeightFor(
  usage: UsageViewState,
  pace: PaceViewState,
  windowId: string,
) {
  for (const provider of usage.providers) {
    const window = provider.windows.find((item) => item.id === windowId);
    if (!window) continue;
    const paceWindow = pace.windows.find((item) => item.windowId === windowId);
    const updatedAt = providerUpdatedAt(provider, pace.updatedAtByProvider);
    return laneDrawerHeight(drawerShape(window, paceWindow, updatedAt));
  }
  return 0;
}

const stopPointer = (event: PointerEvent) => event.stopPropagation();

function usedPercentOf(window: UsageWindow) {
  return window.usedPercent ?? 100 - (window.remainingPercent ?? 100);
}

/** Forecast pace and period average in percentage points per hour. */
function drawerRates(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
) {
  const durationHours = (window.windowDurationMins ?? 0) / 60;
  const resetsAt = window.resetsAt;
  const used = usedPercentOf(window);
  const elapsedHours =
    resetsAt !== null && updatedAt !== null && durationHours > 0
      ? Math.max(0, durationHours - (resetsAt - updatedAt) / 3600)
      : null;
  const average =
    elapsedHours !== null && elapsedHours > 0.05 ? used / elapsedHours : null;
  const forecast =
    pace?.projectedEndPercent != null &&
    resetsAt !== null &&
    updatedAt !== null &&
    resetsAt > updatedAt
      ? Math.max(
          0,
          (pace.projectedEndPercent - used) / ((resetsAt - updatedAt) / 3600),
        )
      : null;
  return { forecast, average };
}

function formatRate(value: number | null, language: Language) {
  if (value === null) return "—";
  const digits = value < 1 ? 2 : 1;
  return text(
    language,
    `${value.toFixed(digits)}%p/h`,
    `${value.toFixed(digits)} pp/h`,
  );
}

/* ------------------------------------------------------------------ */

function StatsBlock({
  window,
  pace,
  sessionReported,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  sessionReported: boolean;
}) {
  const language = useLanguage();
  const stats = cardStats(
    pace,
    isShortWindow(window),
    sessionReported,
    language,
  );
  return (
    <dl className="drawer-block drawer-stats">
      {stats.map((stat) => (
        <div
          key={stat.label}
          className={`drawer-stat tone-${stat.tone ?? "neutral"}`}
        >
          <dt>{stat.label}</dt>
          <dd>
            <strong>{stat.value}</strong>
            <span>{stat.detail ?? " "}</span>
          </dd>
        </div>
      ))}
    </dl>
  );
}

function AllocationBlock({
  window,
  pace,
  breakdown,
}: {
  window: UsageWindow;
  pace: PaceWindowView;
  breakdown: PacePlanBreakdownView;
}) {
  const language = useLanguage();
  const usedPercent = clampPercent(usedPercentOf(window));
  const plannedPercent = pace.plannedUsedPercent ?? 0;
  const delta = pace.planDeltaPercentPoints ?? usedPercent - plannedPercent;
  const stage = planColorStage(delta, plannedPercent, breakdown);
  const overrun = allocationOverrunPieces(
    usedPercent,
    plannedPercent,
    breakdown,
  );
  const current = breakdown.segments[breakdown.currentSegmentIndex];
  const stageLabel = planColorStageLabel(stage, language);
  const summary = text(
    language,
    `누적 사용 · ${stageLabel}`,
    `Used · ${stageLabel}`,
  );
  return (
    <section className="drawer-block drawer-allocation">
      <header className="drawer-head">
        <span className={`drawer-verdict stage-${stage}`}>{summary}</span>
        {current && (
          <span className="drawer-range">
            {formatSegmentRange(current.startsAt, current.endsAt, language)}
          </span>
        )}
      </header>
      <div className="drawer-days" aria-hidden="true">
        {breakdown.segments.map((segment, index) => (
          <span
            key={segment.startsAt}
            className={
              index === breakdown.currentSegmentIndex
                ? "is-current"
                : index < breakdown.currentSegmentIndex
                  ? "is-past"
                  : ""
            }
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
        className="drawer-allocation-track"
        role="img"
        aria-label={text(
          language,
          `요일별 누적 사용 배분. ${Math.round(usedPercent)}% 사용, 계획선 ${Math.round(plannedPercent)}%, ${stageLabel}`,
          `Cumulative daily usage allocation. ${Math.round(usedPercent)}% used, plan line ${Math.round(plannedPercent)}%, ${stageLabel}`,
        )}
      >
        {breakdown.segments.map((segment, index) => (
          <span
            key={`${segment.startsAt}-segment`}
            className={`drawer-segment ${index < breakdown.currentSegmentIndex ? "is-past" : index === breakdown.currentSegmentIndex ? "is-current" : "is-future"}`}
            style={{
              left: `${segment.cumulativePercent - segment.allocationPercent}%`,
              width: `${segment.allocationPercent}%`,
            }}
          />
        ))}
        <span
          className="drawer-used"
          style={{ width: `${Math.min(usedPercent, plannedPercent)}%` }}
        />
        {overrun.map((piece, index) => (
          <span
            key={`${piece.stage}-${index}`}
            className={`drawer-overrun stage-${piece.stage}`}
            style={{ left: `${piece.left}%`, width: `${piece.width}%` }}
          />
        ))}
        {breakdown.segments.slice(0, -1).map((segment) => (
          <i
            key={`${segment.startsAt}-boundary`}
            className="drawer-boundary"
            style={{ left: `${segment.cumulativePercent}%` }}
          />
        ))}
        <i className="drawer-plan" style={{ left: `${plannedPercent}%` }} />
      </div>
    </section>
  );
}

/** Same footprint as the allocation when no weekly plan is available yet. */
function AllocationPending() {
  const language = useLanguage();
  return (
    <section className="drawer-block drawer-allocation is-pending">
      <header className="drawer-head">
        <span>{text(language, "요일별 배분", "Allocation by day")}</span>
      </header>
      <p>{text(language, "주간 계획 정보 대기 중", "Waiting for plan data")}</p>
    </section>
  );
}

function BasisBlock({
  window,
  pace,
  updatedAt,
  sessionReported,
  long,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  sessionReported: boolean;
  long: boolean;
}) {
  const language = useLanguage();
  const { forecast, average } = drawerRates(window, pace, updatedAt);
  const ratesLine = (
    <p className="drawer-line">
      <span className="drawer-key">{text(language, "예측", "Forecast")}</span>{" "}
      {sessionReported ? "—" : formatRate(forecast, language)}
      <span className="drawer-sep" aria-hidden="true">
        ·
      </span>
      <span className="drawer-key">
        {text(language, "누적 평균", "Average")}
      </span>{" "}
      {formatRate(average, language)}
    </p>
  );
  if (!long) {
    return <div className="drawer-block drawer-rates">{ratesLine}</div>;
  }
  const basis = sessionReported
    ? sessionReportedLabel(language)
    : pace?.forecastBasis === "recent"
      ? text(
          language,
          `최근 ${formatObservedDuration(pace.observedSeconds, language)} 관측`,
          `Last ${formatObservedDuration(pace.observedSeconds, language)} observed`,
        )
      : pace?.forecastBasis === "periodAverage"
        ? text(language, "누적 평균", "Period average")
        : text(language, "근거 없음", "No basis yet");
  return (
    <div className="drawer-block drawer-basis">
      <p className="drawer-line">
        <span className="drawer-key">
          {text(language, "예측 기준", "Basis")}
        </span>{" "}
        {basis}
        <span
          className={`drawer-confidence confidence-${pace?.forecastConfidence ?? "unavailable"}`}
        >
          {confidenceLabel(pace, language)}
        </span>
      </p>
      {ratesLine}
    </div>
  );
}

function TimelineBlock({
  window,
  timeline,
}: {
  window: UsageWindow;
  timeline: DrawerTimeline | null;
}) {
  const language = useLanguage();
  if (!timeline) {
    return (
      <div className="drawer-block drawer-timeline is-pending">
        <div className="drawer-track" />
        <div className="drawer-timeline-labels">
          <span>
            {text(language, "리셋 시각 대기 중", "Waiting for reset time")}
          </span>
        </div>
      </div>
    );
  }
  const clock = (timestamp: number) =>
    isShortWindow(window)
      ? formatClockHour(timestamp, language)
      : formatWeekdayTime(timestamp, language);
  const now = Math.round(timeline.nowAt);
  return (
    <div className="drawer-block drawer-timeline">
      <div
        className="drawer-track"
        role="img"
        aria-label={text(
          language,
          `${clock(timeline.startsAt)} 시작, 지금 ${now}% 지점, ${clock(timeline.resetsAt)} 리셋`,
          `Started ${clock(timeline.startsAt)}, now ${now}% through, resets ${clock(timeline.resetsAt)}`,
        )}
      >
        <span
          className="drawer-elapsed"
          style={{ width: `${timeline.nowAt}%` }}
        />
        <i className="drawer-now" style={{ left: `${timeline.nowAt}%` }} />
      </div>
      <div className="drawer-timeline-labels" aria-hidden="true">
        <span>{clock(timeline.startsAt)}</span>
        <span className="is-now">
          {text(language, `지금 ${now}%`, `Now ${now}%`)}
        </span>
        <span>
          {text(
            language,
            `${clock(timeline.resetsAt)} 리셋`,
            `Reset ${clock(timeline.resetsAt)}`,
          )}
        </span>
      </div>
    </div>
  );
}

function RiskBlock({
  window,
  pace,
  timeline,
  exhaustionAt,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  timeline: DrawerTimeline;
  exhaustionAt: number;
}) {
  const language = useLanguage();
  const tone =
    paceDisplayStatus(pace, window.resetsAt) === "earlyRisk"
      ? "warn"
      : "danger";
  // Short windows read best as clock times, long ones need the weekday.
  const clock = (timestamp: number) =>
    isShortWindow(window)
      ? formatWeekdayTime(timestamp, language).split(" ").slice(1).join(" ")
      : formatWeekdayTime(timestamp, language);
  const lead = formatLeadDuration(timeline.resetsAt - exhaustionAt, language);
  const exhaustion = timeline.exhaustion ?? timeline.nowAt;
  return (
    <div className={`drawer-block drawer-risk tone-${tone}`}>
      <ol
        className="drawer-milestones"
        aria-label={text(
          language,
          "현재, 소진 예상, 리셋 시각",
          "Now, expected run-out and reset",
        )}
      >
        <li>
          <span>{text(language, "현재", "Now")}</span>
          <strong>{clock(timeline.updatedAt)}</strong>
        </li>
        <li className="is-exhaustion">
          <span>{text(language, "소진 예상", "Runs out")}</span>
          <strong>{clock(exhaustionAt)}</strong>
        </li>
        <li>
          <span>{text(language, "리셋", "Reset")}</span>
          <strong>{clock(timeline.resetsAt)}</strong>
        </li>
      </ol>
      <p className="drawer-lead">
        {text(
          language,
          `리셋보다 ${lead} 일찍 소진`,
          `Runs out ${lead} before reset`,
        )}
      </p>
      <div className="drawer-track" aria-hidden="true">
        <span
          className="drawer-elapsed"
          style={{ width: `${timeline.nowAt}%` }}
        />
        <span
          className="drawer-runway"
          style={{
            left: `${timeline.nowAt}%`,
            width: `${Math.max(0, exhaustion - timeline.nowAt)}%`,
          }}
        />
        <i className="drawer-now" style={{ left: `${timeline.nowAt}%` }} />
        <i className="drawer-exhaustion" style={{ left: `${exhaustion}%` }} />
      </div>
    </div>
  );
}

function FooterBlock({
  updatedAt,
  sessionReported,
  long,
  onOpenWeeklyPlan,
}: {
  updatedAt: number | null;
  sessionReported: boolean;
  long: boolean;
  onOpenWeeklyPlan: () => void;
}) {
  const language = useLanguage();
  const legendId = useId();
  const [legendPinned, setLegendPinned] = useState(false);
  const [legendHovered, setLegendHovered] = useState(false);
  const legendOpen = legendPinned || legendHovered;
  const legend = [
    text(
      language,
      "게이지: 왼쪽 0% → 오른쪽 100% (남은 비율)",
      "Gauge: 0% left → 100% right (remaining)",
    ),
    text(language, "초록: 리셋 때 남을 몫", "Green: left at reset"),
    text(
      language,
      "빗금: 현재 속도의 예상 소모",
      "Hatched: projected use at this pace",
    ),
    text(
      language,
      "주황: 계획보다 당겨 쓴 폭",
      "Orange: borrowed ahead of plan",
    ),
    text(
      language,
      "세로선: 지금 계획상 위치",
      "Tick: where the plan is right now",
    ),
  ];
  return (
    <footer className="drawer-block drawer-footer">
      <span className="drawer-asof">
        {updatedAt === null
          ? text(language, "갱신 대기 중", "Waiting for data")
          : text(
              language,
              `${formatClockHour(updatedAt, language)} 기준`,
              `As of ${formatClockHour(updatedAt, language)}`,
            )}
      </span>
      {sessionReported && (
        <span
          className="drawer-badge"
          title={text(
            language,
            "Claude Code 상태줄이 보고한 값이라 예측하지 않습니다.",
            "Reported by the Claude Code status line, so no forecast is made.",
          )}
        >
          {sessionReportedLabel(language)}
        </span>
      )}
      <button
        type="button"
        className={`drawer-legend ${legendOpen ? "is-open" : ""}`}
        aria-label={text(language, "게이지 읽는 법", "How to read the gauge")}
        aria-expanded={legendOpen}
        aria-describedby={legendId}
        onPointerDown={stopPointer}
        onPointerEnter={() => setLegendHovered(true)}
        onPointerLeave={() => setLegendHovered(false)}
        onClick={() => setLegendPinned((pinned) => !pinned)}
      >
        ⓘ
      </button>
      <div
        id={legendId}
        role="tooltip"
        className="drawer-legend-bubble"
        hidden={!legendOpen}
      >
        {legend.map((line) => (
          <span key={line}>{line}</span>
        ))}
      </div>
      {long && (
        <button
          type="button"
          className="drawer-link"
          onPointerDown={stopPointer}
          onClick={onOpenWeeklyPlan}
        >
          {text(language, "주간 계획 설정 ↗", "Weekly plan ↗")}
        </button>
      )}
    </footer>
  );
}

export function LaneDrawer({
  window,
  pace,
  updatedAt,
  label,
  onOpenWeeklyPlan,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  label: string;
  onOpenWeeklyPlan: () => void;
}) {
  const language = useLanguage();
  const sessionReported = window.freshness === "sessionReported";
  const timeline = drawerTimeline(window, pace, updatedAt);
  const shape = drawerShape(window, pace, updatedAt);
  const breakdown =
    shape.long &&
    pace?.planBreakdown?.kind === "weekly" &&
    pace.plannedUsedPercent !== null
      ? pace.planBreakdown
      : null;
  return (
    <div
      className={`lane-drawer ${shape.long ? "is-long" : "is-short"} ${shape.risk ? "is-risk" : ""}`}
      role="region"
      aria-label={text(language, `${label} 자세히`, `${label} details`)}
      style={{ height: laneDrawerHeight(shape) }}
    >
      <StatsBlock
        window={window}
        pace={pace}
        sessionReported={sessionReported}
      />
      {shape.long &&
        (breakdown && pace ? (
          <AllocationBlock window={window} pace={pace} breakdown={breakdown} />
        ) : (
          <AllocationPending />
        ))}
      <BasisBlock
        window={window}
        pace={pace}
        updatedAt={updatedAt}
        sessionReported={sessionReported}
        long={shape.long}
      />
      {timeline && timeline.exhaustionAt !== null ? (
        <RiskBlock
          window={window}
          pace={pace}
          timeline={timeline}
          exhaustionAt={timeline.exhaustionAt}
        />
      ) : (
        <TimelineBlock window={window} timeline={timeline} />
      )}
      <FooterBlock
        updatedAt={updatedAt}
        sessionReported={sessionReported}
        long={shape.long}
        onOpenWeeklyPlan={onOpenWeeklyPlan}
      />
    </div>
  );
}

/** The drawer for one window id out of a usage snapshot (null when gone). */
export function LaneDrawerFor({
  usage,
  pace,
  windowId,
  onOpenWeeklyPlan,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  windowId: string;
  onOpenWeeklyPlan: () => void;
}) {
  const language = useLanguage();
  for (const provider of usage.providers) {
    const window = provider.windows.find((item) => item.id === windowId);
    if (!window) continue;
    return (
      <LaneDrawer
        window={window}
        pace={pace.windows.find((item) => item.windowId === windowId)}
        updatedAt={providerUpdatedAt(provider, pace.updatedAtByProvider)}
        label={`${providerDisplayName(provider.provider)} ${laneWindowLabel(window, language)}`}
        onOpenWeeklyPlan={onOpenWeeklyPlan}
      />
    );
  }
  return null;
}
