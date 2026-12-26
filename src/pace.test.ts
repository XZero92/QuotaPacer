import { describe, expect, it } from "vitest";
import { projectOverlayLayout } from "./layoutProjection";
import {
  formatClockHour,
  longWindowAction,
  verdictPhrase,
  paceGaugeModel,
  shortWindowVerdict,
  weeklyChipWindow,
} from "./pace";
import { MAIN_PACE, MAIN_PROVIDERS, NOW } from "./previewFixtures";
import type { PaceWindowView, ProviderUsageState, UsageWindow } from "./types";

const at = (day: number, hour: number, minute = 0) =>
  Math.floor(new Date(2026, 10, day, hour, minute).getTime() / 1000);

function window(overrides: Partial<UsageWindow> = {}): UsageWindow {
  return {
    id: "codex/weekly",
    provider: "codex",
    scope: "account",
    scopeLabel: null,
    role: "regular",
    usedPercent: 59,
    remainingPercent: 41,
    windowDurationMins: 10_080,
    resetsAt: at(28, 21),
    freshness: "confirmed",
    observedAt: NOW,
    ...overrides,
  };
}

function pace(overrides: Partial<PaceWindowView> = {}): PaceWindowView {
  return {
    windowId: "codex/weekly",
    forecastBasis: "recent",
    forecastConfidence: "confirmed",
    observedSeconds: 21_600,
    recentUsedPercentPoints: null,
    projectedExhaustionAt: null,
    projectedEndPercent: 87.5,
    plannedUsedPercent: 67.5,
    planDeltaPercentPoints: -8.5,
    planBreakdown: null,
    projectedRemainingAtReset: 12.5,
    currentSegmentRemainingPercent: 12.5,
    currentSegmentEndsAt: at(26, 21),
    status: "safe",
    ...overrides,
  };
}

describe("통합 Pace 게이지 모델", () => {
  it("낮은 잔량을 독립적인 위험 신호로 쓰지 않는다", () => {
    for (const remainingPercent of [1, 12, 19, 20, 50, 51]) {
      const w = window({ remainingPercent });
      expect(
        paceGaugeModel(w, pace({ projectedRemainingAtReset: 1 })).tone,
      ).toBe("normal");
      expect(paceGaugeModel(w, undefined).tone).toBe("muted");
    }
    expect(
      paceGaugeModel(window({ remainingPercent: 0 }), undefined).tone,
    ).toBe("danger");
  });

  it("주간 초기 추정은 구간 여유가 있어도 황색으로 표시하고 소진 시각은 감춘다", () => {
    const w = window({ remainingPercent: 90, usedPercent: 10 });
    const p = pace({
      forecastConfidence: "provisional",
      status: "exhaustionRisk",
      projectedExhaustionAt: at(27, 11),
      projectedRemainingAtReset: 0,
      currentSegmentRemainingPercent: 4.3,
      planDeltaPercentPoints: 8.2,
    });
    expect(paceGaugeModel(w, p)).toMatchObject({
      tone: "warning",
      risk: false,
      hatch: { tone: "provisional" },
    });
    expect(longWindowAction(w, p, "ko")).toEqual({
      tone: "warn",
      alert: false,
      text: "초기 추정 · 조기 소진 가능",
      detail: "현재 계획 +8.2%p",
    });
    expect(paceGaugeModel({ ...w, windowDurationMins: 300 }, p).tone).toBe(
      "muted",
    );
  });

  it("주간 편차는 1%p 초과부터 구간 여유와 분리한다", () => {
    const w = window();
    const p = pace({
      planDeltaPercentPoints: 1,
      currentSegmentRemainingPercent: 5.9,
    });
    expect(longWindowAction(w, p, "ko").detail).toBeUndefined();
    const ahead = longWindowAction(
      w,
      { ...p, planDeltaPercentPoints: 1.25, status: "planExceeded" },
      "ko",
    );
    expect(ahead).toMatchObject({
      tone: "warn",
      alert: false,
      detail: "현재 계획 +1.3%p",
      text: "21시까지 5.9%p 여유",
    });
  });

  it("실선과 빗금의 합은 항상 현재 잔량과 같고 계획 마커는 잔량 극성이다", () => {
    const model = paceGaugeModel(window(), pace());
    expect(model.remaining).toBe(41);
    expect(model.safe).toBe(12.5);
    expect(model.hatch).toEqual({ from: 12.5, to: 41, tone: "confirmed" });
    expect(model.safe + (model.hatch!.to - model.hatch!.from)).toBe(41);
    expect(model.plannedRemaining).toBe(32.5);
    expect(model.borrow).toBeNull();
    expect(model.risk).toBe(false);
  });

  it("관측 중·세션 보고값은 빗금이 없고, 초기 추정은 옅은 빗금이다", () => {
    expect(
      paceGaugeModel(window(), pace({ forecastConfidence: "collecting" }))
        .hatch,
    ).toBeNull();
    const session = paceGaugeModel(
      window({ freshness: "sessionReported" }),
      pace(),
    );
    expect(session.hollow).toBe(true);
    expect(session.hatch).toBeNull();
    expect(session.safe).toBe(41);
    expect(
      paceGaugeModel(window(), pace({ forecastConfidence: "provisional" }))
        .hatch?.tone,
    ).toBe("provisional");
  });

  it("조기 소진이면 잔량 전체가 위험 빗금이고 계획보다 당겨 쓴 폭을 채운다", () => {
    const model = paceGaugeModel(
      window({ usedPercent: 75, remainingPercent: 25 }),
      pace({
        status: "exhaustionRisk",
        projectedExhaustionAt: at(27, 11),
        projectedRemainingAtReset: 0,
        planDeltaPercentPoints: 7.5,
      }),
    );
    expect(model.risk).toBe(true);
    expect(model.tone).toBe("danger");
    expect(model.safe).toBe(0);
    expect(model.hatch).toEqual({ from: 0, to: 25, tone: "risk" });
    expect(model.borrow).toEqual({ from: 25, to: 32.5, stage: "borrow1" });
  });

  it("24시간 미만 창은 계획 마커와 당겨쓴 폭을 그리지 않는다", () => {
    const model = paceGaugeModel(
      window({
        windowDurationMins: 300,
        remainingPercent: 10,
        usedPercent: 90,
      }),
      pace({ plannedUsedPercent: 50 }),
    );
    expect(model.plannedRemaining).toBeNull();
    expect(model.borrow).toBeNull();
  });
});

describe("7일 창 1차 행동 문구", () => {
  it("구간 여유는 종료 시각까지의 몫, 초과는 당겨쓴 %p로 표시한다", () => {
    expect(longWindowAction(window(), pace(), "ko").text).toBe(
      "21시까지 12.5%p 여유",
    );
    expect(longWindowAction(window(), pace(), "en").text).toBe(
      "12.5 pp left till 9 PM",
    );
    const borrowed = pace({ currentSegmentRemainingPercent: -3.2 });
    expect(longWindowAction(window(), borrowed, "ko")).toMatchObject({
      text: "3.2%p 당겨씀",
      tone: "warn",
    });
    expect(longWindowAction(window(), borrowed, "en").text).toBe(
      "3.2 pp borrowed",
    );
  });

  it("확정 조기 소진은 위험 톤으로 소진 시각과 선행 시간을 강조한다", () => {
    const action = longWindowAction(
      window({ remainingPercent: 25, usedPercent: 75 }),
      pace({ status: "exhaustionRisk", projectedExhaustionAt: at(27, 11) }),
      "ko",
    );
    expect(action.tone).toBe("danger");
    expect(action.alert).toBe(true);
    expect(action.text).toBe("금 11:00 소진");
    expect(action.detail).toBe("1일 10시간 일찍");
    expect(verdictPhrase(action)).toBe("금 11:00 소진 · 1일 10시간 일찍");
  });

  it("시각 포맷은 정시와 분 단위를 구분한다", () => {
    expect(formatClockHour(at(26, 21), "ko")).toBe("21시");
    expect(formatClockHour(at(26, 21, 30), "ko")).toBe("21시 30분");
    expect(formatClockHour(at(26, 21), "en")).toBe("9 PM");
    expect(formatClockHour(at(26, 9, 30), "en")).toBe("9:30 AM");
  });
});

describe("5시간 창 verdict와 Middle 7d 칩", () => {
  it("관측 중/추세 확인 중/충분/소진 예상을 구분한다", () => {
    const short = window({ windowDurationMins: 300, resetsAt: NOW + 3600 });
    expect(
      shortWindowVerdict(
        short,
        pace({ forecastConfidence: "collecting" }),
        NOW,
        "ko",
      ).text,
    ).toBe("관측 중");
    expect(
      shortWindowVerdict(
        short,
        pace({ forecastConfidence: "provisional" }),
        NOW,
        "ko",
      ).text,
    ).toBe("추세 확인 중");
    expect(shortWindowVerdict(short, pace(), NOW, "ko").text).toBe("충분");
    expect(
      shortWindowVerdict(
        short,
        pace({
          status: "exhaustionRisk",
          projectedExhaustionAt: NOW + 38 * 60,
        }),
        NOW,
        "ko",
      ),
    ).toMatchObject({ text: "약 40분 후 소진", tone: "danger" });
  });

  it("7d 칩은 대표 창과 같은 모델 그룹의 주간 창을 고르고 미사용 그룹은 제외한다", () => {
    const agy = MAIN_PROVIDERS.find(
      (provider) => provider.provider === "antigravity",
    )!;
    const representative = agy.windows.find(
      (item) => item.id === "antigravity/gemini-5h",
    )!;
    expect(weeklyChipWindow(agy, representative)?.id).toBe(
      "antigravity/gemini-weekly",
    );
    const codexWithoutWeekly: ProviderUsageState = {
      ...MAIN_PROVIDERS[0],
      windows: [MAIN_PROVIDERS[0].windows[0]],
    };
    expect(
      weeklyChipWindow(codexWithoutWeekly, codexWithoutWeekly.windows[0]),
    ).toBeNull();
  });
});

describe("레이아웃 projection (Rust usage.rs 미러)", () => {
  it("Small·Middle·Large 크기와 블록 구성이 Rust 상수와 일치한다", () => {
    const all = projectOverlayLayout(MAIN_PROVIDERS);
    // Small: 12 + 72·N + 14 (one ring-cell grammar for every N ≥ 1).
    expect(all.small).toEqual({ width: 242, height: 56, laneHeight: 56 });
    expect(all.middle).toEqual({ width: 300, height: 120, laneHeight: 36 });
    const two = projectOverlayLayout(MAIN_PROVIDERS, ["codex", "claude_code"]);
    expect(two.middle.height).toBe(84);
    expect(two.small.width).toBe(170);
    const kinds = all.large.sections.map((section) =>
      section.rows.map((row) => row.kind),
    );
    expect(kinds).toEqual([
      ["short", "detail", "reserveWaiting"],
      ["short", "detail", "detail"],
      ["short", "detail", "unusedGroup"],
    ]);
    // 40 + (22+44+44+20) + (22+44×3) + (22+44+44+20) + 2×6 + 8
    expect(all.large.contentHeight).toBe(474);
    expect(all.large.height).toBe(474);

    const one = projectOverlayLayout(MAIN_PROVIDERS, ["claude_code"]);
    expect(one.displayProviders).toEqual(["claude_code"]);
    expect(one.small.width).toBe(98);
    expect(projectOverlayLayout([]).small.width).toBe(152);
    expect(one.middle.height).toBe(72);
    expect(one.large.sections[0].showHeader).toBe(false);
    expect(one.large.showProviderChips).toBe(true);
    expect(one.large.height).toBe(40 + 44 * 3 + 8);
    expect(MAIN_PACE.windows.length).toBeGreaterThan(0);
  });
});
