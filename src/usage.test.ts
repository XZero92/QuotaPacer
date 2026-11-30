import { describe, expect, it } from "vitest";
import type {
  PaceViewState,
  ProviderUsageState,
  UsageViewState,
  UsageWindow,
} from "./types";
import { projectOverlayLayout } from "./layoutProjection";
import {
  displayPercent,
  extraUsageBadgeLabel,
  extraUsageBilledNotice,
  formatCompactWindowDuration,
  formatWindowDuration,
  formatWindowLabel,
  localizedConnectionTitle,
  localizedIssueDetail,
  otherProvidersWithExhaustionRisk,
  effectiveDisplayProviders,
  hiddenProvidersWithExhaustionRisk,
  preferredCompactWindow,
  providerCode,
  providerDisplayName,
  providerShortName,
  shortGroupLabel,
  sortedLargeWindows,
  sortedWindows,
  spendManagedDetail,
  staleAgeLabel,
  staleLabel,
  staleReasonLabel,
  usageTone,
} from "./usage";

function window(overrides: Partial<UsageWindow>): UsageWindow {
  return {
    id: "codex/codex:primary",
    provider: "codex",
    scope: "account",
    scopeLabel: null,
    role: "regular",
    usedPercent: 20,
    remainingPercent: 80,
    windowDurationMins: 300,
    resetsAt: 2_000_000,
    freshness: "confirmed",
    observedAt: 1_000_000,
    ...overrides,
  };
}

function providerState(
  windows: UsageWindow[],
  overrides: Partial<ProviderUsageState> = {},
): ProviderUsageState {
  return {
    provider: "codex",
    enabled: true,
    connection: "ready",
    windows,
    fallbackActive: false,
    featuredWindowId: null,
    lastSuccessfulAt: 1,
    issueCode: null,
    errorMessage: null,
    ...overrides,
  };
}

function usageView(providers: ProviderUsageState[]): UsageViewState {
  return {
    revision: 1,
    providers,
    layout: projectOverlayLayout(providers),
  };
}

describe("사용량 표시 규칙", () => {
  it("남은 비율, 리셋, 지속시간, ID 순으로 창을 정렬한다", () => {
    const windows = [
      window({
        id: "z",
        remainingPercent: 20,
        resetsAt: 200,
        windowDurationMins: 60,
      }),
      window({
        id: "b",
        remainingPercent: 20,
        resetsAt: 100,
        windowDurationMins: 120,
      }),
      window({
        id: "a",
        remainingPercent: 20,
        resetsAt: 100,
        windowDurationMins: 120,
      }),
      window({ id: "most", remainingPercent: 70 }),
    ];
    expect(sortedWindows(windows).map(({ id }) => id)).toEqual([
      "a",
      "b",
      "z",
      "most",
    ]);
  });

  it("Compact는 주간 잔량과 관계없이 300분 창을 우선한다", () => {
    const weekly = window({
      id: "codex/weekly",
      remainingPercent: 5,
      windowDurationMins: 10_080,
    });
    const fiveHours = window({
      id: "codex/five-hours",
      remainingPercent: 98,
      windowDurationMins: 300,
    });
    expect(preferredCompactWindow(providerState([weekly, fiveHours]))?.id).toBe(
      "codex/five-hours",
    );
  });

  it("Large는 잔량과 무관하게 짧은 일반 창을 먼저 표시하고 Reserve를 뒤에 둔다", () => {
    const windows = [
      window({
        id: "weekly",
        remainingPercent: 1,
        windowDurationMins: 10_080,
      }),
      window({
        id: "five-hours-later",
        remainingPercent: 100,
        resetsAt: 200,
        windowDurationMins: 300,
      }),
      window({
        id: "five-hours-sooner",
        remainingPercent: 100,
        resetsAt: 100,
        windowDurationMins: 300,
      }),
      window({
        id: "one-hour",
        remainingPercent: 80,
        windowDurationMins: 60,
      }),
      window({
        id: "unknown-duration",
        remainingPercent: 0,
        windowDurationMins: null,
      }),
      window({
        id: "codex/gpt-reserve:primary",
        role: "fallbackReserve",
        remainingPercent: 0,
        windowDurationMins: 45,
      }),
    ];

    expect(sortedLargeWindows(windows).map(({ id }) => id)).toEqual([
      "one-hour",
      "five-hours-sooner",
      "five-hours-later",
      "weekly",
      "unknown-duration",
      "codex/gpt-reserve:primary",
    ]);
  });

  it("여러 300분 창은 기존 정렬 규칙을 사용하고 소멸 시 기존 대표 창으로 대체한다", () => {
    const weekly = window({
      id: "weekly",
      remainingPercent: 5,
      windowDurationMins: 10_080,
    });
    const later = window({
      id: "later",
      remainingPercent: 40,
      resetsAt: 200,
    });
    const sooner = window({
      id: "sooner",
      remainingPercent: 40,
      resetsAt: 100,
    });
    expect(
      preferredCompactWindow(providerState([weekly, later, sooner]))?.id,
    ).toBe("sooner");
    expect(preferredCompactWindow(providerState([weekly]))?.id).toBe("weekly");
    expect(preferredCompactWindow(providerState([weekly, later]))?.id).toBe(
      "later",
    );
  });

  it("Reserve 우선 표시에서는 남은 Luna Reserve 창을 Compact 대표로 선택한다", () => {
    const regular = window({
      id: "codex/codex:primary",
      remainingPercent: 0,
      windowDurationMins: 300,
    });
    const reserve = window({
      id: "codex/gpt-reserve:primary",
      role: "fallbackReserve",
      remainingPercent: 80,
      windowDurationMins: 10_080,
    });
    const reserveFiveHours = window({
      id: "codex/gpt-reserve:secondary",
      role: "fallbackReserve",
      remainingPercent: 60,
      windowDurationMins: 300,
    });

    expect(
      preferredCompactWindow(
        providerState([regular, reserve, reserveFiveHours], {
          fallbackActive: true,
        }),
      )?.id,
    ).toBe("codex/gpt-reserve:secondary");
    expect(
      preferredCompactWindow(
        providerState([{ ...regular, remainingPercent: 80 }, reserve]),
      )?.id,
    ).toBe("codex/codex:primary");
  });

  it("표시 집합은 고정 순서의 저장값∩켜진 provider이고, 겹침이 없으면 켜진 전부로 대체한다", () => {
    expect(
      effectiveDisplayProviders(
        ["antigravity", "codex"],
        ["antigravity", "claude_code", "codex"],
      ),
    ).toEqual(["codex", "antigravity"]);
    expect(
      effectiveDisplayProviders(["codex"], ["claude_code", "antigravity"]),
    ).toEqual(["claude_code", "antigravity"]);
    expect(effectiveDisplayProviders(["codex"], [])).toEqual([]);
    expect(providerDisplayName("claude_code")).toBe("Claude Code");
    expect(providerShortName("antigravity")).toBe("AGY");
    expect(providerShortName("codex")).toBe("Codex");
    expect(
      ["codex", "claude_code", "antigravity"].map((id) =>
        providerCode(id as "codex"),
      ),
    ).toEqual(["CX", "CL", "AG"]);
    expect(shortGroupLabel("Gemini Models")).toBe("Gemini");
    expect(shortGroupLabel("Claude and GPT models")).toBe("Claude & GPT");
  });

  it("다른 켜진 provider의 confirmed exhaustionRisk만 Middle 경고 대상으로 검출한다", () => {
    const codexWin = window({
      id: "codex/codex:weekly",
      provider: "codex",
      windowDurationMins: 10_080,
      resetsAt: 2_000_000,
    });
    const agyWin = window({
      id: "antigravity/gemini-weekly",
      provider: "antigravity",
      scope: "modelGroup",
      scopeLabel: "Gemini Models",
      windowDurationMins: 10_080,
      resetsAt: 2_000_000,
    });
    const view = usageView([
      providerState([codexWin], { provider: "codex", enabled: true }),
      providerState([agyWin], { provider: "antigravity", enabled: true }),
    ]);
    const confirmedPace: PaceViewState = {
      windows: [
        {
          windowId: agyWin.id,
          forecastBasis: "periodAverage",
          forecastConfidence: "confirmed",
          observedSeconds: 50_000,
          recentUsedPercentPoints: null,
          projectedExhaustionAt: 1_500_000,
          projectedEndPercent: 140,
          plannedUsedPercent: 40,
          planDeltaPercentPoints: 30,
          status: "exhaustionRisk",
        },
      ],
      updatedAtByProvider: { codex: 1_000_000, antigravity: 1_000_000 },
    };

    expect(
      otherProvidersWithExhaustionRisk(view, confirmedPace, "codex"),
    ).toEqual(["antigravity"]);
    expect(
      otherProvidersWithExhaustionRisk(view, confirmedPace, "antigravity"),
    ).toEqual([]);

    const provisionalPace: PaceViewState = {
      ...confirmedPace,
      windows: [
        { ...confirmedPace.windows[0], forecastConfidence: "provisional" },
      ],
    };
    expect(
      otherProvidersWithExhaustionRisk(view, provisionalPace, "codex"),
    ).toEqual([]);
    expect(
      hiddenProvidersWithExhaustionRisk(view, confirmedPace, ["codex"]),
    ).toEqual(["antigravity"]);
    expect(
      hiddenProvidersWithExhaustionRisk(view, confirmedPace, [
        "codex",
        "antigravity",
      ]),
    ).toEqual([]);
  });

  it("고정 및 동적 지속시간과 Antigravity 모델 그룹 라벨을 만든다", () => {
    expect(formatWindowDuration(300)).toBe("5시간");
    expect(formatWindowDuration(10_080)).toBe("주간");
    expect(formatWindowDuration(90)).toBe("90분");
    expect(formatWindowDuration(2_880)).toBe("2일");
    expect(formatWindowDuration(null)).toBe("사용량 한도");
    expect(formatWindowDuration(10_080, "en")).toBe("Weekly");
    expect(formatWindowDuration(90, "en")).toBe("90 min");

    const agyGroup = window({
      id: "antigravity/gemini-5h",
      provider: "antigravity",
      scope: "modelGroup",
      scopeLabel: "Gemini Models",
      windowDurationMins: 300,
    });
    expect(formatWindowLabel(agyGroup, "ko")).toBe("Gemini Models · 5시간");
    expect(formatWindowLabel(agyGroup, "en")).toBe("Gemini Models · 5 hours");

    const claudeModel = window({
      id: "claude_code/weekly:opus",
      provider: "claude_code",
      scope: "model",
      scopeLabel: "Opus",
      windowDurationMins: 10_080,
    });
    expect(formatWindowLabel(claudeModel, "ko")).toBe("Opus · 주간");
    expect(formatWindowLabel(claudeModel, "en")).toBe("Opus · Weekly");
  });

  it("Claude 동의, 추가 사용량 배지, 토큰 만료 사유를 한/영으로 제공한다", () => {
    expect(
      localizedConnectionTitle("claude_code", "consent_required", "ko"),
    ).toBe("동의 필요");
    expect(
      localizedConnectionTitle("claude_code", "consent_required", "en"),
    ).toBe("Consent required");
    expect(extraUsageBadgeLabel("active", "ko")).toBe("추가 사용량 활성");
    expect(extraUsageBadgeLabel("limitReached", "ko")).toBe(
      "추가 사용량 한도 도달",
    );
    expect(extraUsageBadgeLabel("spendManaged", "ko")).toBe("지출 한도 계정");
    expect(extraUsageBadgeLabel(null, "ko")).toBeNull();
    expect(extraUsageBilledNotice("ko")).toBe(
      "추가 사용량으로 계속 사용 중(과금)",
    );
    expect(extraUsageBilledNotice("en")).toBe(
      "Continuing with extra usage (billed)",
    );
    expect(spendManagedDetail("ko")).toContain("지출 한도로 관리되는 계정");
    expect(staleReasonLabel("tokenRefreshOnNextRun", "ko")).toBe(
      "다음 Claude 실행 때 갱신",
    );
    expect(staleReasonLabel("insufficientScope", "en")).toBe(
      "Missing usage scope",
    );
  });

  it("소수 퍼센트 반올림과 null 안전 처리를 제공한다", () => {
    expect(displayPercent(77.658)).toBe(78);
    expect(displayPercent(22.341)).toBe(22);
    expect(displayPercent(null)).toBeNull();
    expect(displayPercent(Number.NaN)).toBeNull();
  });

  it("issueCode 기준으로 한/영 오류 문구를 선택하고 없을 때만 fallback한다", () => {
    expect(
      localizedIssueDetail(
        "antigravity",
        "unsupported_auth",
        "apiKeyAuthUnsupported",
        "fallback raw",
        "en",
      ),
    ).toContain("API key auth");
    expect(
      localizedIssueDetail(
        "codex",
        "login_required",
        "loginRequired",
        "fallback raw",
        "en",
      ),
    ).toContain("codex login");
    expect(
      localizedIssueDetail("codex", "error", null, "custom fallback", "ko"),
    ).toBe("custom fallback");
  });

  it("Small용 지속시간은 영어 단위를 한 줄 축약형으로 만든다", () => {
    expect(formatCompactWindowDuration(300)).toBe("5시간");
    expect(formatCompactWindowDuration(45)).toBe("45분");
    expect(formatCompactWindowDuration(300, "en")).toBe("5h");
    expect(formatCompactWindowDuration(45, "en")).toBe("45m");
  });

  it("색상 임계치를 경계값까지 적용한다", () => {
    expect(usageTone(51)).toBe("normal");
    expect(usageTone(50)).toBe("warning");
    expect(usageTone(20)).toBe("warning");
    expect(usageTone(19)).toBe("danger");
    expect(usageTone(null)).toBe("normal");
  });

  it("stale 경과 시간의 전체 라벨과 축약 라벨을 같은 기준으로 만든다", () => {
    const now = 180_000;

    expect(staleAgeLabel(180, now)).toBe("0분 전");
    expect(staleLabel(180, now)).toBe("업데이트 지연 · 0분 전");
    expect(staleAgeLabel(60, now)).toBe("2분 전");
    expect(staleLabel(60, now)).toBe("업데이트 지연 · 2분 전");
    expect(staleAgeLabel(null, now)).toBeNull();
    expect(staleLabel(null, now)).toBe("업데이트 지연");
  });
});
