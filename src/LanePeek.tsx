import type { PointerEvent } from "react";
import { text, useLanguage } from "./i18n";
import {
  allocationOverrunPieces,
  clampPercent,
  formatClockHour,
  formatLeadDuration,
  formatWeekdayTime,
  hasEarlyExhaustion,
  isShortWindow,
  weekdayLabel,
} from "./pace";
import { cardStats, type StatProps } from "./paceStats";
import type {
  Language,
  PacePlanBreakdownView,
  PaceWindowView,
  UsageWindow,
} from "./types";

/**
 * C1-lite: a fixed-height quick peek under one Large lane — a compact visual
 * (7-day allocation or reset timeline), three key numbers and, on long windows,
 * a link to the weekly plan settings. Rust adds the same height to the window.
 */
export const LANE_PEEK_HEIGHT = 104;

const stopPointer = (event: PointerEvent) => event.stopPropagation();

function peekStats(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  short: boolean,
  language: Language,
): StatProps[] {
  const sessionReported = window.freshness === "sessionReported";
  const stats = cardStats(pace, short, sessionReported, language);
  const resetsAt = window.resetsAt;
  if (
    short ||
    sessionReported ||
    resetsAt === null ||
    !hasEarlyExhaustion(pace, resetsAt) ||
    !pace?.projectedExhaustionAt
  ) {
    return stats;
  }
  // Long window forecast to run out before reset: the run-out time matters more
  // than the remaining share at reset.
  return [
    stats[0],
    stats[1],
    {
      label: text(language, "소진 예상", "Runs out"),
      value: formatWeekdayTime(pace.projectedExhaustionAt, language),
      tone: "danger",
    },
  ];
}

function PeekAllocation({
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
  const overrun = allocationOverrunPieces(
    usedPercent,
    plannedPercent,
    breakdown,
  );
  return (
    <div
      className="peek-visual peek-allocation"
      role="img"
      aria-label={text(
        language,
        `요일별 배분. ${Math.round(usedPercent)}% 사용, 계획선 ${Math.round(plannedPercent)}%`,
        `Allocation by day. ${Math.round(usedPercent)}% used, plan line ${Math.round(plannedPercent)}%`,
      )}
    >
      <div className="peek-days" aria-hidden="true">
        {breakdown.segments.map((segment, index) => (
          <span
            key={segment.startsAt}
            className={
              index === breakdown.currentSegmentIndex ? "is-current" : ""
            }
            style={{ flexBasis: `${segment.allocationPercent}%` }}
          >
            {segment.allocationPercent > 0 && (
              <>
                <b>{weekdayLabel(segment.startsAt, language)}</b>{" "}
                {Math.round(segment.allocationPercent)}%
              </>
            )}
          </span>
        ))}
      </div>
      <div className="peek-track" aria-hidden="true">
        {breakdown.segments.map((segment, index) =>
          index === breakdown.currentSegmentIndex ? (
            <span
              key={segment.startsAt}
              className="peek-segment-current"
              style={{
                left: `${segment.cumulativePercent - segment.allocationPercent}%`,
                width: `${segment.allocationPercent}%`,
              }}
            />
          ) : null,
        )}
        <span
          className="peek-used"
          style={{ width: `${Math.min(usedPercent, plannedPercent)}%` }}
        />
        {overrun.map((piece, index) => (
          <span
            key={`${piece.stage}-${index}`}
            className={`peek-overrun stage-${piece.stage}`}
            style={{ left: `${piece.left}%`, width: `${piece.width}%` }}
          />
        ))}
        {breakdown.segments.slice(0, -1).map((segment) => (
          <i
            key={`${segment.startsAt}-boundary`}
            className="peek-boundary"
            style={{ left: `${segment.cumulativePercent}%` }}
          />
        ))}
        <i className="peek-plan" style={{ left: `${plannedPercent}%` }} />
      </div>
    </div>
  );
}

function PeekTimeline({
  window,
  pace,
  updatedAt,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
}) {
  const language = useLanguage();
  const durationSeconds = (window.windowDurationMins ?? 0) * 60;
  const resetsAt = window.resetsAt;
  if (resetsAt === null || durationSeconds <= 0 || updatedAt === null) {
    return <div className="peek-visual" />;
  }
  const startsAt = resetsAt - durationSeconds;
  const at = (timestamp: number) =>
    clampPercent(((timestamp - startsAt) / durationSeconds) * 100);
  const nowAt = at(updatedAt);
  const exhaustionAt =
    hasEarlyExhaustion(pace, resetsAt) && pace?.projectedExhaustionAt
      ? pace.projectedExhaustionAt
      : null;
  const exhaustion = exhaustionAt === null ? null : at(exhaustionAt);
  const clock = (timestamp: number) =>
    isShortWindow(window)
      ? formatClockHour(timestamp, language)
      : formatWeekdayTime(timestamp, language);
  return (
    <div
      className={`peek-visual peek-timeline ${exhaustion === null ? "" : "is-risk"}`}
      role="img"
      aria-label={
        exhaustionAt === null
          ? text(
              language,
              `지금 ${Math.round(nowAt)}% 지점, ${clock(resetsAt)} 리셋`,
              `Now ${Math.round(nowAt)}% through, resets ${clock(resetsAt)}`,
            )
          : text(
              language,
              `${clock(exhaustionAt)} 소진 예상, 리셋보다 ${formatLeadDuration(resetsAt - exhaustionAt, language)} 일찍`,
              `Runs out ${clock(exhaustionAt)}, ${formatLeadDuration(resetsAt - exhaustionAt, language)} before reset`,
            )
      }
    >
      <div className="peek-timeline-labels" aria-hidden="true">
        <span>{text(language, "지금", "Now")}</span>
        {exhaustionAt !== null && (
          <span className="is-exhaustion">
            {text(
              language,
              `${clock(exhaustionAt)} 소진`,
              `Out ${clock(exhaustionAt)}`,
            )}
          </span>
        )}
        <span>
          {text(
            language,
            `${clock(resetsAt)} 리셋`,
            `Reset ${clock(resetsAt)}`,
          )}
        </span>
      </div>
      <div className="peek-track" aria-hidden="true">
        <span className="peek-elapsed" style={{ width: `${nowAt}%` }} />
        {exhaustion !== null && (
          <span
            className="peek-runway"
            style={{
              left: `${nowAt}%`,
              width: `${Math.max(0, exhaustion - nowAt)}%`,
            }}
          />
        )}
        <i className="peek-now" style={{ left: `${nowAt}%` }} />
        {exhaustion !== null && (
          <i className="peek-exhaustion" style={{ left: `${exhaustion}%` }} />
        )}
      </div>
    </div>
  );
}

export function LanePeek({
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
  const short = isShortWindow(window);
  const breakdown =
    !short &&
    pace?.planBreakdown?.kind === "weekly" &&
    pace.plannedUsedPercent !== null
      ? pace.planBreakdown
      : null;
  const stats = peekStats(window, pace, short, language);
  return (
    <div
      className="lane-peek"
      role="region"
      aria-label={text(language, `${label} 간략히 보기`, `${label} quick peek`)}
      style={{ height: LANE_PEEK_HEIGHT }}
    >
      {breakdown && pace ? (
        <PeekAllocation window={window} pace={pace} breakdown={breakdown} />
      ) : (
        <PeekTimeline window={window} pace={pace} updatedAt={updatedAt} />
      )}
      <dl className="peek-stats">
        {stats.map((stat) => (
          <div
            key={stat.label}
            className={`peek-stat tone-${stat.tone ?? "neutral"}`}
          >
            <dt>{stat.label}</dt>
            <dd>{stat.value}</dd>
          </div>
        ))}
      </dl>
      {!short && (
        <button
          type="button"
          className="peek-link"
          onPointerDown={stopPointer}
          onClick={onOpenWeeklyPlan}
        >
          {text(language, "주간 계획 설정 ↗", "Weekly plan ↗")}
        </button>
      )}
    </div>
  );
}
