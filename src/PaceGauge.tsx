import { percentText } from "./usage";
import type { CSSProperties } from "react";
import { text, useLanguage } from "./i18n";
import { planColorStageLabel, type PaceGaugeModel } from "./pace";

export type PaceGaugeSize = "hair" | "thin" | "regular" | "large";

function pct(value: number) {
  return `${Math.round(value * 100) / 100}%`;
}

/**
 * Unified pace gauge on a single "remaining" axis (0% left → 100% right):
 *
 * - `[0 .. safe]` solid — what should still be left at reset at the current pace
 * - `[safe .. remaining]` hatched — what the current pace will consume before reset
 * - `[remaining .. planned]` tinted — how far usage runs ahead of the plan
 * - plan marker — where the plan says the remaining share should be right now
 *
 * The solid and hatched spans always add up to the current remaining percent.
 */
export function PaceGauge({
  model,
  size = "regular",
  label,
  className = "",
}: {
  model: PaceGaugeModel;
  size?: PaceGaugeSize;
  label?: string;
  className?: string;
}) {
  const language = useLanguage();
  const remaining = model.remaining ?? 0;
  const description = label ?? gaugeDescription(model, language);
  const classes = [
    "pace-gauge",
    `gauge-${size}`,
    `tone-${model.tone}`,
    model.hollow ? "is-hollow" : "",
    model.risk ? "is-risk" : "",
    model.remaining === null ? "is-unknown" : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={classes} role="img" aria-label={description}>
      <span className="gauge-track" aria-hidden="true">
        {model.borrow && (
          <span
            className={`gauge-borrow stage-${model.borrow.stage}`}
            style={{
              left: pct(model.borrow.from),
              width: pct(model.borrow.to - model.borrow.from),
            }}
          />
        )}
        {model.hollow ? (
          <span className="gauge-hollow" style={{ width: pct(remaining) }} />
        ) : (
          <>
            {model.safe > 0 && (
              <span className="gauge-safe" style={{ width: pct(model.safe) }} />
            )}
            {model.hatch && (
              <span
                className={`gauge-hatch hatch-${model.hatch.tone}`}
                style={{
                  left: pct(model.hatch.from),
                  width: pct(model.hatch.to - model.hatch.from),
                }}
              />
            )}
          </>
        )}
        {model.risk && <span className="gauge-risk-cap" />}
      </span>
      {model.plannedRemaining !== null && (
        <i
          className="gauge-plan"
          aria-hidden="true"
          style={{ "--plan-at": pct(model.plannedRemaining) } as CSSProperties}
        />
      )}
    </div>
  );
}

export function gaugeDescription(
  model: PaceGaugeModel,
  language: ReturnType<typeof useLanguage>,
) {
  if (model.remaining === null) {
    return text(language, "남은 사용량 알 수 없음", "Remaining usage unknown");
  }
  const parts = [
    text(
      language,
      `${percentText(model.remaining)} 남음`,
      `${percentText(model.remaining)} remaining`,
    ),
  ];
  if (model.hollow) {
    parts.push(text(language, "세션 보고값", "session reported"));
  } else if (model.risk) {
    parts.push(
      text(language, "초기화 전 소진 예상", "expected to run out before reset"),
    );
  } else if (model.hatch?.tone === "provisional") {
    parts.push(text(language, "초기 추정", "Early estimate"));
  } else if (model.hatch) {
    parts.push(
      text(
        language,
        `현재 속도면 초기화 때 ${Math.round(model.safe)}% 남음`,
        `${Math.round(model.safe)}% left at reset at this pace`,
      ),
    );
  }
  if (model.plannedRemaining !== null) {
    parts.push(
      text(
        language,
        `계획 기준 ${Math.round(model.plannedRemaining)}%`,
        `plan ${Math.round(model.plannedRemaining)}%`,
      ),
    );
  }
  if (model.borrow) {
    parts.push(planColorStageLabel(model.borrow.stage, language));
  }
  return parts.join(", ");
}
