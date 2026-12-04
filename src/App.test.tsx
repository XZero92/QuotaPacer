import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  PaceViewState,
  PaceWindowView,
  ProviderId,
  ProviderUsageState,
  UsageViewState,
  UsageWindow,
} from "./types";
import { makeUsageView } from "./layoutProjection";
import {
  CLI_MISSING_VIEW,
  CONSENT_VIEW,
  MAIN_PACE,
  MAIN_PROVIDERS,
  mainView,
  RESERVE_VIEW,
  MIXED_SMALL_PACE,
  MIXED_SMALL_VIEW,
  SESSION_PACE,
  SESSION_VIEW,
} from "./previewFixtures";
import App from "./App";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  open: vi.fn(),
  startDragging: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(
    (name: string, callback: (event: { payload: unknown }) => void) => {
      mocks.listeners.set(name, callback);
      return Promise.resolve(() => mocks.listeners.delete(name));
    },
  ),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ startDragging: mocks.startDragging }),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: mocks.open }));

/* ------------------------------------------------------------------ */
/* Single-provider Codex fixtures (independent of the preview clock)   */
/* ------------------------------------------------------------------ */

const UPDATED_AT = 649_216;

const weeklyWindow: UsageWindow = {
  id: "codex/codex:primary",
  provider: "codex",
  scope: "account",
  scopeLabel: null,
  role: "regular",
  usedPercent: 26,
  remainingPercent: 74,
  windowDurationMins: 10_080,
  resetsAt: 1_000_000,
  freshness: "confirmed",
  observedAt: UPDATED_AT,
};

const fiveHourWindow: UsageWindow = {
  ...weeklyWindow,
  id: "codex/codex:five-hours",
  usedPercent: 20,
  remainingPercent: 80,
  windowDurationMins: 300,
  resetsAt: UPDATED_AT + 3_600,
};

function codex(
  overrides: Partial<ProviderUsageState> = {},
): ProviderUsageState {
  return {
    provider: "codex",
    enabled: true,
    connection: "ready",
    windows: [weeklyWindow],
    fallbackActive: false,
    featuredWindowId: weeklyWindow.id,
    lastSuccessfulAt: UPDATED_AT,
    issueCode: null,
    errorMessage: null,
    ...overrides,
  };
}

const weeklyPaceEntry: PaceWindowView = {
  windowId: weeklyWindow.id,
  forecastBasis: "periodAverage",
  forecastConfidence: "confirmed",
  observedSeconds: 350_640,
  recentUsedPercentPoints: null,
  projectedExhaustionAt: null,
  projectedEndPercent: 52,
  plannedUsedPercent: 42.9,
  planDeltaPercentPoints: -16.9,
  planBreakdown: null,
  projectedRemainingAtReset: 48,
  currentSegmentRemainingPercent: 16.9,
  currentSegmentEndsAt: null,
  status: "safe",
};

const weeklyPace: PaceViewState = {
  windows: [weeklyPaceEntry],
  updatedAtByProvider: { codex: UPDATED_AT },
};

function shortPace(
  forecastConfidence: "collecting" | "provisional" | "confirmed",
  status: "safe" | "exhaustionRisk" | "unavailable",
  projectedExhaustionAt: number | null = null,
): PaceViewState {
  return {
    windows: [
      {
        windowId: fiveHourWindow.id,
        forecastBasis:
          forecastConfidence === "collecting" ? "unavailable" : "recent",
        forecastConfidence,
        observedSeconds: forecastConfidence === "collecting" ? 0 : 1_800,
        recentUsedPercentPoints: forecastConfidence === "collecting" ? null : 2,
        projectedExhaustionAt,
        projectedEndPercent: projectedExhaustionAt === null ? 40 : 120,
        plannedUsedPercent: null,
        planDeltaPercentPoints: null,
        planBreakdown: null,
        projectedRemainingAtReset: projectedExhaustionAt === null ? 60 : 0,
        status,
      },
    ],
    updatedAtByProvider: { codex: UPDATED_AT },
  };
}

const codexOnly = makeUsageView([codex()], ["codex"]);
const fiveHourOnly = makeUsageView(
  [codex({ windows: [fiveHourWindow], featuredWindowId: fiveHourWindow.id })],
  ["codex"],
);

function mockStartup({
  size = "middle",
  usage = codexOnly,
  pace = weeklyPace,
  saved = ["codex", "claude_code", "antigravity"],
  configuredCliPath = null,
  setProviderError = null,
  toggleResult,
}: {
  size?: "small" | "middle" | "large";
  usage?: UsageViewState;
  pace?: PaceViewState;
  saved?: ProviderId[];
  configuredCliPath?: string | null;
  setProviderError?: string | null;
  toggleResult?: (args: { provider: ProviderId; visible: boolean }) => unknown;
} = {}) {
  mocks.invoke.mockImplementation(
    (command: string, args?: Record<string, unknown>) => {
      switch (command) {
        case "get_usage_view":
          return Promise.resolve(usage);
        case "get_pace_state":
          return Promise.resolve(pace);
        case "get_overlay_size":
          return Promise.resolve(size);
        case "get_display_providers":
          return Promise.resolve(saved);
        case "get_effective_overlay_appearance":
          return Promise.resolve({
            appearance: { overlayOpacity: 100 },
            phase: "committed",
            updateId: 0,
          });
        case "get_provider_executable_preference":
          return Promise.resolve(configuredCliPath);
        case "set_provider_executable":
          return setProviderError
            ? Promise.reject(setProviderError)
            : Promise.resolve();
        case "set_display_provider_visible":
          return toggleResult
            ? Promise.resolve(
                toggleResult(
                  args as { provider: ProviderId; visible: boolean },
                ),
              )
            : Promise.resolve(saved);
        default:
          return Promise.resolve();
      }
    },
  );
}

function emit(name: string, payload: unknown) {
  act(() => mocks.listeners.get(name)?.({ payload }));
}

describe("QuotaPacer 오버레이", () => {
  beforeEach(() => {
    mocks.listeners.clear();
    mocks.invoke.mockReset();
    mocks.open.mockReset();
    mocks.startDragging.mockReset();
    mocks.startDragging.mockResolvedValue(undefined);
    mockStartup();
  });

  /* ---------------- Small ---------------- */

  it("Small N=1도 안 B 링 셀(아이콘·기간 레일 + 링 안 %)과 I자 계획 눈금을 쓴다", async () => {
    mockStartup({ size: "small" });
    const { container } = render(<App />);

    const capsule = await screen.findByRole("group", {
      name: /^Codex · 주간 제한 74% 남음, 현재 시각 계획 기준 57% 남음 · /,
    });
    expect(capsule).toHaveClass("small-card", "is-ring", "is-single");
    const cells = capsule.querySelectorAll(".small-ring-cell");
    expect(cells).toHaveLength(1);
    expect(
      cells[0].querySelector(".ring-rail svg.provider-icon"),
    ).toHaveAttribute("data-provider", "codex");
    expect(cells[0].querySelector(".ring-period")).toHaveTextContent("7d");
    expect(cells[0].querySelector(".ring-value")).toHaveTextContent("74%");
    const ring = cells[0].querySelector(".ring-gauge") as HTMLElement;
    expect(ring).toHaveStyle({
      "--remaining": "74",
      "--plan-remaining": "57.1",
    });
    expect(ring.querySelector(".ring-plan-tick")).toBeInTheDocument();
    expect(container.querySelector(".gauge-hatch")).toBeNull();
    // One width formula for every N ≥ 1: 12 + 72·N + 14.
    const overlay = container.querySelector("main.overlay") as HTMLElement;
    expect(overlay.style.getPropertyValue("--overlay-width")).toBe("98px");
    expect(overlay.style.getPropertyValue("--overlay-height")).toBe("56px");
    expect(
      getComputedStyle(screen.getByRole("button", { name: "더보기 메뉴" }))
        .opacity,
    ).toBe("0");
  });

  it("Small N=1 단기 위험은 ! 표시와 한·영 접근성 설명을 제공한다", async () => {
    mockStartup({
      size: "small",
      usage: fiveHourOnly,
      pace: shortPace("confirmed", "exhaustionRisk", UPDATED_AT + 13 * 60),
    });
    render(<App />);
    expect(
      await screen.findByLabelText(
        /80% 남았습니다.*1시간 후 초기화.*약 15분 후 소진 위험입니다/,
      ),
    ).toBeInTheDocument();
    expect(document.querySelector(".small-risk-icon")).toBeInTheDocument();
    emit("ui://language-changed", "en");
    expect(await screen.findByText("5h")).toBeInTheDocument();
    expect(
      screen.getByLabelText(
        /80% remaining.*Resets in 1h.*Risk of running out in about 15m/,
      ),
    ).toBeInTheDocument();
  });

  it("Small N≥2는 같은 링 셀을 나란히 놓고 폭은 12 + 72·N + 14다", async () => {
    mockStartup({ size: "small", usage: mainView(), pace: MAIN_PACE });
    const { container } = render(<App />);

    const group = await screen.findByRole("group", {
      name: "서비스별 남은 사용량",
    });
    const cells = group.querySelectorAll(".small-ring-cell");
    expect(cells).toHaveLength(3);
    // Official single-colour marks replace the CX/CL/AG codes; names stay in the label.
    expect(
      [...cells].map((cell) =>
        cell.querySelector("svg.provider-icon")?.getAttribute("data-provider"),
      ),
    ).toEqual(["codex", "claude_code", "antigravity"]);
    expect(
      [...cells].map((cell) => cell.querySelector(".ring-period")?.textContent),
    ).toEqual(["5h", "5h", "5h"]);
    expect(cells[0]).toHaveAccessibleName(/^Codex 5시간 70% 남음/);
    expect(cells[1]).toHaveAttribute(
      "title",
      expect.stringMatching(/^Claude Code 5시간 18% 남음 · 약 40분 후 소진/),
    );
    expect(cells[1]).toHaveClass("tone-danger");
    expect(cells[1].querySelector(".small-risk-icon")).toHaveTextContent("!");
    expect(cells[0].querySelector(".ring-value")).toHaveTextContent("70%");
    expect(cells[0].querySelector(".ring-gauge")).toHaveStyle({
      "--remaining": "70",
    });
    // Short windows carry no plan tick.
    expect(group.querySelector(".ring-plan-tick")).toBeNull();
    const overlay = container.querySelector("main.overlay") as HTMLElement;
    expect(overlay.style.getPropertyValue("--overlay-width")).toBe("242px");
    expect(overlay.style.getPropertyValue("--overlay-height")).toBe("56px");
    expect(
      within(group).getByRole("button", { name: "더보기 메뉴" }),
    ).toBeInTheDocument();
  });

  it("Small 링 셀은 100%·주간 전용·오류 셀을 구분하고 상태 액션은 링 안 버튼으로 실행한다", async () => {
    mockStartup({
      size: "small",
      usage: MIXED_SMALL_VIEW,
      pace: MIXED_SMALL_PACE,
    });
    const { unmount } = render(<App />);
    const group = await screen.findByRole("group", {
      name: "서비스별 남은 사용량",
    });
    const cells = group.querySelectorAll(".small-ring-cell");
    expect(cells[0]).toHaveClass("is-stale");
    expect(cells[0].querySelector(".ring-value")).toHaveClass("is-three-digit");
    expect(cells[0].querySelector(".ring-value")).toHaveTextContent("100%");
    expect(cells[0].querySelector(".ring-stale")).toBeInTheDocument();
    expect(cells[1].querySelector(".ring-period")).toHaveTextContent("7d");
    expect(cells[1].querySelector(".ring-plan-tick")).toBeInTheDocument();
    expect(cells[2]).toHaveClass("is-status", "tone-muted");
    expect(cells[2]).toHaveAccessibleName(/^Antigravity · /);
    expect(cells[2].querySelector(".ring-word")).toHaveTextContent("오류");
    unmount();

    mockStartup({ size: "small", usage: CONSENT_VIEW });
    const consent = render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /^동의 · / }));
    expect(mocks.invoke).toHaveBeenCalledWith("set_provider_oauth_consent", {
      provider: "claude_code",
      consented: true,
    });
    consent.unmount();

    mockStartup({ size: "small", usage: CLI_MISSING_VIEW });
    mocks.open.mockResolvedValue(null);
    render(<App />);
    const cli = await screen.findByRole("button", { name: "CLI 선택" });
    expect(cli).toHaveTextContent("CLI");
    fireEvent.click(cli);
    await waitFor(() => expect(mocks.open).toHaveBeenCalled());
  });

  /* ---------------- Middle ---------------- */

  it("Middle N=1은 300분 창을 대표로 통합 게이지·잔량·리셋 카운트다운과 7d 칩을 표시한다", async () => {
    mockStartup({
      usage: makeUsageView(
        [
          codex({
            windows: [
              { ...weeklyWindow, remainingPercent: 41, usedPercent: 59 },
              fiveHourWindow,
            ],
          }),
        ],
        ["codex"],
      ),
      pace: {
        windows: [weeklyPaceEntry, ...shortPace("confirmed", "safe").windows],
        updatedAtByProvider: { codex: UPDATED_AT },
      },
    });
    const { container } = render(<App />);

    expect(await screen.findByText("5시간")).toBeInTheDocument();
    expect(screen.getByText("80%")).toBeInTheDocument();
    expect(screen.getByText("충분")).toBeInTheDocument();
    expect(screen.getByText("1시간 후 초기화")).toBeInTheDocument();
    const chip = container.querySelector(".weekly-chip") as HTMLElement;
    expect(chip).toHaveTextContent("7d41%");
    expect(chip).toHaveClass("state-ok");
    const gauge = container.querySelector(".pace-gauge") as HTMLElement;
    expect(gauge.querySelector(".gauge-safe")).toHaveStyle({ width: "60%" });
    expect(gauge.querySelector(".gauge-hatch")).toHaveStyle({
      left: "60%",
      width: "20%",
    });
    expect(gauge.querySelector(".gauge-plan")).toBeNull();
  });

  it.each([
    ["collecting", "unavailable", null, "관측 중"],
    ["provisional", "unavailable", UPDATED_AT + 13 * 60, "추세 확인 중"],
    ["confirmed", "safe", null, "충분"],
    ["confirmed", "exhaustionRisk", UPDATED_AT + 13 * 60, "약 15분 후 소진"],
  ] as const)(
    "단기 창 %s/%s 상태는 Middle과 Large에서 같은 verdict를 쓴다",
    async (confidence, status, exhaustionAt, expected) => {
      for (const size of ["middle", "large"] as const) {
        mockStartup({
          size,
          usage: fiveHourOnly,
          pace: shortPace(confidence, status, exhaustionAt),
        });
        const view = render(<App />);
        expect(await screen.findByText(expected)).toBeInTheDocument();
        view.unmount();
      }
    },
  );

  it("Middle N=3은 36px 단일행 스트립으로 쌓고 위험한 7d 칩을 강조한다", async () => {
    mockStartup({ usage: mainView(), pace: MAIN_PACE });
    const { container } = render(<App />);
    const claude = await screen.findByRole("group", {
      name: /^Claude Code 5시간 18% 남음 · 약 40분 후 소진 · 3시간 5분 후 리셋/,
    });
    const strips = container.querySelectorAll(".middle-strip");
    expect(strips).toHaveLength(3);
    expect(claude.querySelector(".strip-period")).toHaveTextContent("5h");
    // Countdown is unambiguous (never "3:05").
    expect(claude.querySelector(".strip-countdown")).toHaveTextContent(
      "3시간 5분",
    );
    expect(claude.querySelector(".strip-value")).toHaveTextContent("!18%");
    expect(
      [...strips].map((strip) =>
        strip.querySelector("svg.provider-icon")?.getAttribute("data-provider"),
      ),
    ).toEqual(["codex", "claude_code", "antigravity"]);
    const overlay = container.querySelector("main.overlay") as HTMLElement;
    expect(overlay.style.getPropertyValue("--overlay-height")).toBe("120px");
    const chips = [...container.querySelectorAll(".weekly-chip")];
    expect(chips.map((chip) => chip.textContent)).toEqual([
      "7d41%",
      "7d25%!",
      "7d64%",
    ]);
    expect(chips[1]).toHaveClass("state-risk");
    expect(container.querySelector(".other-provider-risk-dot")).toBeNull();
  });

  it("Middle은 숨긴 provider에 확정 위험이 있을 때만 경고 점을 표시한다", async () => {
    mockStartup({
      usage: mainView(["codex"]),
      pace: MAIN_PACE,
      saved: ["codex"],
    });
    render(<App />);
    expect(
      await screen.findByRole("img", {
        name: "숨긴 서비스 소진 위험: Claude Code",
      }),
    ).toBeInTheDocument();
  });

  it("7d 창이 없는 provider는 같은 폭의 빈 칩 자리를 유지한다", async () => {
    mockStartup({ usage: fiveHourOnly, pace: shortPace("confirmed", "safe") });
    const { container } = render(<App />);
    await screen.findByText("충분");
    expect(container.querySelector(".weekly-chip")).toHaveClass(
      "is-placeholder",
    );
  });

  /* ---------------- Large ---------------- */

  it("Large는 켜진 provider가 2개 이상일 때 헤더 토글 칩을 보이고 클릭하면 표시 집합을 바꾼다", async () => {
    const toggle = vi.fn(({ provider, visible }) =>
      visible
        ? ["codex", "claude_code", "antigravity"]
        : ["codex", "claude_code", "antigravity"].filter(
            (id) => id !== provider,
          ),
    );
    mockStartup({
      size: "large",
      usage: mainView(),
      pace: MAIN_PACE,
      toggleResult: toggle,
    });
    render(<App />);

    const chips = await screen.findByRole("group", { name: "표시할 서비스" });
    const agy = within(chips).getByRole("button", {
      name: "Antigravity · 표시 중",
    });
    expect(agy).toHaveAttribute("title", "Antigravity · 표시 중");
    expect(agy.querySelector("svg.provider-icon")).toHaveAttribute(
      "aria-hidden",
      "true",
    );
    expect(agy).not.toHaveTextContent("AG");
    expect(agy).toHaveAttribute("aria-pressed", "true");
    fireEvent.pointerDown(agy);
    fireEvent.click(agy);
    expect(mocks.startDragging).not.toHaveBeenCalled();
    expect(mocks.invoke).toHaveBeenCalledWith("set_display_provider_visible", {
      provider: "antigravity",
      visible: false,
    });
    expect(
      await within(chips).findByRole("button", {
        name: "Antigravity · 숨김",
      }),
    ).toHaveAttribute("aria-pressed", "false");
  });

  it("마지막 표시 칩은 해제할 수 없고 숨긴 위험 provider 칩에는 위험 점을 단다", async () => {
    mockStartup({
      size: "large",
      usage: mainView(["codex"]),
      pace: MAIN_PACE,
      saved: ["codex"],
    });
    render(<App />);
    const chips = await screen.findByRole("group", { name: "표시할 서비스" });
    const locked = within(chips).getByRole("button", {
      name: "Codex · 표시 중 · 마지막 표시 서비스",
    });
    expect(locked).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(locked);
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "set_display_provider_visible",
      expect.anything(),
    );
    const claude = within(chips).getByRole("button", {
      name: "Claude Code · 숨김 · 소진 위험",
    });
    expect(claude.querySelector(".chip-risk-dot")).toBeInTheDocument();
  });

  it("트레이/메뉴에서 표시 집합이 바뀌면 칩 상태가 즉시 동기화된다", async () => {
    mockStartup({ size: "large", usage: mainView(), pace: MAIN_PACE });
    render(<App />);
    const chips = await screen.findByRole("group", { name: "표시할 서비스" });
    emit("ui://display-providers-changed", ["claude_code"]);
    expect(
      within(chips).getByRole("button", { name: "Codex · 숨김" }),
    ).toHaveAttribute("aria-pressed", "false");
  });

  it("Large Pace Board는 블록 헤더, 44px 2행 레인, 7일 행동 문구와 각주를 렌더한다", async () => {
    mockStartup({ size: "large", usage: mainView(), pace: MAIN_PACE });
    const { container } = render(<App />);

    await screen.findByRole("region", { name: "QuotaPacer 페이스 보드" });
    expect(
      [...container.querySelectorAll(".block-name")].map(
        (node) => node.textContent,
      ),
    ).toEqual(["Codex", "Claude Code", "Antigravity"]);
    expect(screen.getAllByText("21시까지 13%").length).toBeGreaterThan(0);
    // The run-out time stays in the verdict; how early moves to the right aside.
    expect(screen.getByText("금 11:00 소진")).toBeInTheDocument();
    const early = screen.getByText("1일 10시간 일찍");
    expect(early).toHaveClass("lane-aside", "tone-danger");
    expect(early.closest(".board-lane")).toHaveAccessibleName(
      "주간, 25% 남음. 금 11:00 소진 · 1일 10시간 일찍",
    );
    expect(screen.getAllByText("2시간 10분 후").length).toBeGreaterThan(0);
    expect(screen.getByText("약 40분 후 소진")).toBeInTheDocument();
    expect(screen.getByText("Luna Reserve 대기 · 90%")).toBeInTheDocument();
    expect(screen.getByText("Claude & GPT 모델 · 미사용")).toBeInTheDocument();
    expect(screen.getByText("Gemini · 5시간")).toBeInTheDocument();
    expect(screen.getByText("추가 사용량 활성")).toBeInTheDocument();
    expect(container.querySelectorAll(".board-lane")).toHaveLength(7);
    const overlay = container.querySelector("main.overlay") as HTMLElement;
    expect(overlay.style.getPropertyValue("--overlay-height")).toBe("474px");
  });

  it("borrowed 상태는 당겨쓴 %p와 주의 음영을 표시한다", async () => {
    const borrowedPace: PaceViewState = {
      windows: [
        {
          ...weeklyPaceEntry,
          plannedUsedPercent: 20,
          planDeltaPercentPoints: 6,
          currentSegmentRemainingPercent: -3.4,
          currentSegmentEndsAt: 700_000,
          status: "planExceeded",
        },
      ],
      updatedAtByProvider: { codex: UPDATED_AT },
    };
    mockStartup({ size: "large", pace: borrowedPace });
    const { container } = render(<App />);
    expect(await screen.findByText("3%p 당겨씀")).toBeInTheDocument();
    const borrow = container.querySelector(".gauge-borrow") as HTMLElement;
    expect(borrow).toHaveClass("stage-borrow1");
    expect(borrow).toHaveStyle({ left: "74%", width: "6%" });
  });

  it("단일 provider는 블록 헤더를 생략하고 메타를 상단 헤더로 승격하며 별도 상세 버튼은 두지 않는다", async () => {
    mockStartup({
      size: "large",
      usage: makeUsageView(
        [codex({ connection: "stale", lastSuccessfulAt: UPDATED_AT })],
        ["codex"],
      ),
    });
    const { container } = render(<App />);
    await screen.findByRole("region", { name: "QuotaPacer 페이스 보드" });
    expect(container.querySelector(".block-header")).toBeNull();
    expect(
      container.querySelector(".board-header .freshness.is-stale"),
    ).toBeInTheDocument();
    expect(container.querySelector(".provider-chips")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "페이스 상세 열기" }),
    ).not.toBeInTheDocument();
    expect(
      container.querySelectorAll(".board-header-actions button"),
    ).toHaveLength(1);
  });

  it("Reserve 활성 중에는 Reserve 레인과 소진된 일반 창 각주만 남긴다", async () => {
    mockStartup({ size: "large", usage: RESERVE_VIEW, pace: MAIN_PACE });
    const { container } = render(<App />);
    expect(await screen.findByText("Luna Reserve")).toBeInTheDocument();
    expect(container.querySelectorAll(".board-lane")).toHaveLength(1);
    expect(
      container.querySelectorAll(".footnote-regularExhausted"),
    ).toHaveLength(2);
    expect(screen.getByText(/^주간 소진 · 토 21:00 리셋$/)).toBeInTheDocument();
  });

  it("세션 보고값은 외곽선 게이지로 빗금 없이 표시한다", async () => {
    mockStartup({ size: "large", usage: SESSION_VIEW, pace: SESSION_PACE });
    const { container } = render(<App />);
    expect((await screen.findAllByText("세션 보고값")).length).toBe(2);
    expect(container.querySelectorAll(".pace-gauge.is-hollow")).toHaveLength(2);
    expect(container.querySelector(".gauge-hatch")).toBeNull();
    // Short chip text in the header; the full sentence is the tooltip and name.
    const hint = screen.getByText("상시 갱신 동의");
    expect(hint).toHaveAttribute("title", "동의하면 세션 밖에서도 갱신");
    expect(hint).toHaveAccessibleName("동의하면 세션 밖에서도 갱신");
  });

  it("추가 사용량 활성 상태에서 0% 창은 과금 계속 안내를 표시한다", async () => {
    mockStartup({
      size: "large",
      usage: makeUsageView(
        [
          {
            ...codex({ provider: "claude_code" }),
            extraUsage: "active",
            windows: [
              {
                ...fiveHourWindow,
                provider: "claude_code",
                id: "claude_code/five_hour",
                remainingPercent: 0,
                usedPercent: 100,
              },
            ],
          },
        ],
        ["claude_code"],
      ),
      pace: { windows: [], updatedAtByProvider: {} },
    });
    render(<App />);
    expect(
      await screen.findByText("추가 사용량으로 계속 사용 중(과금)"),
    ).toBeInTheDocument();
    expect(screen.getByText("추가 사용량 활성")).toBeInTheDocument();
  });

  it("Claude 동의 필요 상태 레인은 즉시 동의 IPC를 호출한다", async () => {
    mockStartup({ size: "large", usage: CONSENT_VIEW });
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "동의" }));
    expect(mocks.invoke).toHaveBeenCalledWith("set_provider_oauth_consent", {
      provider: "claude_code",
      consented: true,
    });
  });

  /* ---------------- CLI recovery ---------------- */

  it("CLI를 찾지 못하면 실행 파일을 고르고 실패를 표시한 뒤 자동 탐지로 되돌릴 수 있다", async () => {
    mockStartup({
      size: "large",
      usage: CLI_MISSING_VIEW,
      configuredCliPath: "C:\\bad\\codex.cmd",
      setProviderError: "선택한 파일은 Codex CLI가 아닙니다.",
    });
    mocks.open.mockResolvedValue("C:\\tools\\codex.cmd");
    render(<App />);

    fireEvent.click(
      await screen.findByRole("button", { name: "실행 파일 선택" }),
    );
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("set_provider_executable", {
        provider: "codex",
        path: "C:\\tools\\codex.cmd",
      }),
    );
    expect(
      await screen.findByText("선택한 파일은 Codex CLI가 아닙니다."),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "자동 탐지" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("clear_provider_executable", {
        provider: "codex",
      }),
    );
  });

  it("CLI 선택을 취소하면 저장 명령을 호출하지 않는다", async () => {
    mockStartup({ usage: CLI_MISSING_VIEW });
    mocks.open.mockResolvedValue(null);
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "CLI 선택" }));
    await waitFor(() => expect(mocks.open).toHaveBeenCalled());
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "set_provider_executable",
      expect.anything(),
    );
  });

  /* ---------------- Shell behaviour ---------------- */

  it.each(["small", "middle", "large"] as const)(
    "%s는 빈 안내 상태와 더보기 메뉴를 제공한다",
    async (size) => {
      mockStartup({
        size,
        usage: makeUsageView([
          { ...codex(), enabled: false, connection: "disabled", windows: [] },
        ]),
      });
      render(<App />);
      const button = await screen.findByRole("button", { name: "더보기 메뉴" });
      expect(button).toHaveAttribute("aria-haspopup", "menu");
      expect(
        screen.getByRole("button", { name: "설정 열기" }),
      ).toBeInTheDocument();
    },
  );

  it("더보기 버튼은 드래그하지 않고 버튼 아래에 네이티브 메뉴를 열며 우클릭도 메뉴를 연다", async () => {
    const { container } = render(<App />);
    const button = await screen.findByRole("button", { name: "더보기 메뉴" });
    fireEvent.pointerDown(button, { button: 0 });
    fireEvent.click(button);
    expect(mocks.startDragging).not.toHaveBeenCalled();
    expect(mocks.invoke).toHaveBeenCalledWith("show_overlay_context_menu", {
      position: expect.objectContaining({
        x: expect.any(Number),
        y: expect.any(Number),
      }),
    });
    fireEvent.contextMenu(container.querySelector("main") as HTMLElement);
    expect(mocks.invoke).toHaveBeenCalledWith("show_overlay_context_menu");
  });

  it("크기·표시 집합으로 창 크기가 바뀌면 Rust에 레이아웃 적용을 요청한다", async () => {
    mockStartup({ usage: mainView(), pace: MAIN_PACE });
    render(<App />);
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("set_overlay_layout", {
        size: "middle",
      }),
    );
    const calls = () =>
      mocks.invoke.mock.calls.filter(
        ([command]) => command === "set_overlay_layout",
      ).length;
    const before = calls();
    emit("usage://view-changed", mainView(["codex"]));
    await waitFor(() => expect(calls()).toBe(before + 1));
    emit("ui://overlay-size-changed", "small");
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("set_overlay_layout", {
        size: "small",
      }),
    );
  });

  it("초기 get_overlay_size가 준비 전 실패해도 기본 middle로 덮어쓰지 않고 재시도 후 실제 크기를 적용한다", async () => {
    let sizeCalls = 0;
    mocks.invoke.mockImplementation((command: string) => {
      switch (command) {
        case "get_language":
          return Promise.resolve("ko");
        case "get_usage_view":
          return Promise.resolve(mainView(["codex"]));
        case "get_pace_state":
          return Promise.resolve(MAIN_PACE);
        case "get_overlay_size":
          sizeCalls += 1;
          return sizeCalls === 1
            ? Promise.reject(new Error("state not managed"))
            : Promise.resolve("small");
        case "get_display_providers":
          return Promise.resolve(["codex"]);
        case "get_effective_overlay_appearance":
          return Promise.resolve({
            appearance: { overlayOpacity: 100 },
            phase: "committed",
            updateId: 0,
          });
        case "get_provider_executable_preference":
          return Promise.resolve(null);
        default:
          return Promise.resolve(null);
      }
    });
    const { container } = render(<App />);
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("set_overlay_layout", {
        size: "small",
      }),
    );
    expect(mocks.invoke).not.toHaveBeenCalledWith("set_overlay_layout", {
      size: "middle",
    });
    expect(container.querySelector("main")).toHaveClass("size-small");
  });

  it("외형 갱신은 최신 updateId만 투명도에 반영한다", async () => {
    const { container } = render(<App />);
    await screen.findByText("주간");
    emit("ui://overlay-appearance-updated", {
      appearance: { overlayOpacity: 60 },
      phase: "preview",
      updateId: 3,
    });
    emit("ui://overlay-appearance-updated", {
      appearance: { overlayOpacity: 90 },
      phase: "committed",
      updateId: 2,
    });
    const overlay = container.querySelector("main") as HTMLElement;
    expect(overlay.style.getPropertyValue("--overlay-opacity")).toBe("0.6");
    expect(overlay).toHaveClass("is-appearance-previewing");
  });

  it("선형 게이지의 I자 계획 눈금은 위치 변수만 덮어쓰고 --plan 색 토큰은 건드리지 않는다", async () => {
    mockStartup({ size: "large", usage: mainView(), pace: MAIN_PACE });
    const { container } = render(<App />);
    await screen.findAllByText("21시까지 13%");
    const ticks = container.querySelectorAll<HTMLElement>(".gauge-plan");
    expect(ticks.length).toBeGreaterThan(0);
    for (const tick of ticks) {
      // `--plan` is the tick colour token; shadowing it inline made the tick transparent.
      expect(tick.style.getPropertyValue("--plan")).toBe("");
      expect(tick.style.getPropertyValue("--plan-at")).toMatch(/%$/);
    }
  });

  it("언어 변경 이벤트로 Large 보드 문구를 영어로 전환한다", async () => {
    mockStartup({ size: "large", usage: mainView(), pace: MAIN_PACE });
    render(<App />);
    await screen.findAllByText("21시까지 13%");
    emit("ui://language-changed", "en");
    expect(
      await screen.findByRole("region", { name: "QuotaPacer pace board" }),
    ).toBeInTheDocument();
    expect(screen.getAllByText("13% till 9 PM").length).toBeGreaterThan(0);
    expect(
      screen.getByText("Claude & GPT models · unused"),
    ).toBeInTheDocument();
    expect(document.documentElement.lang).toBe("en");
  });

  it("fixture는 세 provider 모두 켜진 상태다", () => {
    expect(MAIN_PROVIDERS.every((provider) => provider.enabled)).toBe(true);
  });

  describe("Large 레인 서랍 (온전한 C1)", () => {
    function drawerToggles() {
      return screen.getAllByRole("button", { name: /자세히 보기$/ });
    }

    function toggleFor(name: string) {
      return screen.getAllByRole("button", {
        name: new RegExp(`^${name} 자세히 보기$`),
      })[0];
    }

    function overlayHeight(container: HTMLElement) {
      const overlay = container.querySelector("main") as HTMLElement;
      return Number.parseFloat(
        overlay.style.getPropertyValue("--overlay-height"),
      );
    }

    async function renderBoard(
      opacity = 100,
      usage = mainView(),
      pace = MAIN_PACE,
    ) {
      mockStartup({ size: "large", usage, pace });
      const base = mocks.invoke.getMockImplementation()!;
      mocks.invoke.mockImplementation(
        (command: string, args?: Record<string, unknown>) =>
          command === "get_effective_overlay_appearance"
            ? Promise.resolve({
                appearance: { overlayOpacity: opacity },
                phase: "committed",
                updateId: 0,
              })
            : base(command, args),
      );
      const view = render(<App />);
      await screen.findByRole("region", { name: "QuotaPacer 페이스 보드" });
      await waitFor(() =>
        expect(mocks.invoke).toHaveBeenCalledWith("set_overlay_layout", {
          size: "large",
        }),
      );
      return view;
    }

    it("유형별 고정 높이 4종(174/226/270/322)을 서랍과 Rust extraHeight에 똑같이 쓴다", async () => {
      // One provider keeps the board under the 520px cap, so every height shows.
      const { container } = await renderBoard(
        100,
        mainView(["codex", "claude_code"]),
      );
      const base = overlayHeight(container);
      const cases: Array<[HTMLElement, number]> = [
        [drawerToggles()[0], 174], // Codex 5h, on pace
        [drawerToggles()[1], 270], // Codex 7d, on pace
        [drawerToggles()[2], 226], // Claude 5h, runs out before reset
        [drawerToggles()[3], 322], // Claude 7d, runs out before reset
      ];
      for (const [toggle, height] of cases) {
        fireEvent.click(toggle);
        const drawer = container.querySelector(".lane-drawer") as HTMLElement;
        expect(drawer).toHaveStyle({ height: `${height}px` });
        expect(overlayHeight(container)).toBe(Math.min(base + height, 520));
        await waitFor(() =>
          expect(mocks.invoke).toHaveBeenCalledWith("set_overlay_layout", {
            size: "large",
            extraHeight: height,
          }),
        );
      }
      // Only one drawer is ever open; switching lanes never closes in between.
      expect(container.querySelectorAll(".lane-drawer")).toHaveLength(1);
      expect(mocks.invoke).not.toHaveBeenCalledWith(
        "set_overlay_layout",
        expect.objectContaining({ extraHeight: 0 }),
      );

      mocks.invoke.mockClear();
      fireEvent.click(drawerToggles()[3]);
      expect(container.querySelector(".lane-drawer")).toBeNull();
      await waitFor(() =>
        expect(mocks.invoke).toHaveBeenCalledWith("set_overlay_layout", {
          size: "large",
        }),
      );
    });

    it("위험 서랍은 현재·소진 예상·리셋 강조 상자를, 정상 서랍은 타임라인을 보여준다", async () => {
      const { container } = await renderBoard();
      fireEvent.click(toggleFor("주간"));
      const weekly = container.querySelector(".lane-drawer") as HTMLElement;
      expect(weekly.querySelector(".drawer-allocation")).not.toBeNull();
      expect(weekly.querySelector(".drawer-range")).toHaveTextContent(
        "수 21:00 – 목 21:00",
      );
      expect(weekly.querySelector(".drawer-basis")).toHaveTextContent(
        "예측 기준 최근 6시간 관측",
      );
      expect(weekly.querySelector(".drawer-timeline")).not.toBeNull();
      expect(
        [...weekly.querySelectorAll(".drawer-stat dt")].map(
          (node) => node.textContent,
        ),
      ).toEqual(["계획 편차", "현재 구간 여유", "리셋 때 예상"]);

      fireEvent.click(
        screen.getAllByRole("button", { name: /^5시간 자세히 보기$/ })[1],
      );
      const risky = container.querySelector(".lane-drawer") as HTMLElement;
      expect(risky).toHaveClass("is-risk");
      const milestones = within(
        risky.querySelector(".drawer-milestones") as HTMLElement,
      ).getAllByRole("listitem");
      expect(milestones.map((item) => item.firstChild?.textContent)).toEqual([
        "현재",
        "소진 예상",
        "리셋",
      ]);
      expect(risky.querySelector(".drawer-lead")).toHaveTextContent(
        /^리셋보다 .+ 일찍 소진$/,
      );
      // The risk box replaces the timeline; the third tile stays "at reset".
      expect(risky.querySelector(".drawer-timeline")).toBeNull();
      expect(
        [...risky.querySelectorAll(".drawer-stat dt")].map(
          (node) => node.textContent,
        ),
      ).toEqual(["예측 근거", "리셋 때 예상", "신뢰도"]);
      expect(risky.querySelector(".drawer-rates")).toHaveTextContent(
        /예측 .+%p\/h.*누적 평균 .+%p\/h/,
      );
    });

    it("푸터는 기준 시각과 ⓘ 게이지 범례를, 주간 서랍만 주간 계획 설정 링크를 둔다", async () => {
      const { container } = await renderBoard();
      fireEvent.click(drawerToggles()[0]);
      const footer = container.querySelector(".drawer-footer") as HTMLElement;
      expect(footer).toHaveTextContent("14시 20분 기준");
      const legend = within(footer).getByRole("img", {
        name: "게이지 읽는 법",
      });
      expect(legend).toHaveAttribute(
        "title",
        expect.stringContaining("리셋 때 남을 몫"),
      );
      const description = document.getElementById(
        legend.getAttribute("aria-describedby") ?? "",
      );
      expect(description).toHaveTextContent("계획보다 당겨 쓴 폭");
      expect(
        screen.queryByRole("button", { name: "주간 계획 설정 ↗" }),
      ).not.toBeInTheDocument();

      fireEvent.click(toggleFor("주간"));
      fireEvent.click(screen.getByRole("button", { name: "주간 계획 설정 ↗" }));
      expect(mocks.invoke).toHaveBeenCalledWith("show_pace_settings", {
        section: "weekly-plan",
      });
      // Opening settings is not a reason to close the drawer.
      expect(container.querySelector(".lane-drawer")).not.toBeNull();
    });

    it("세션 보고값 서랍은 같은 높이를 유지하고 값만 muted로 두며 배지에 설명을 단다", async () => {
      const { container } = await renderBoard(100, SESSION_VIEW, SESSION_PACE);
      fireEvent.click(toggleFor("주간"));
      const drawer = container.querySelector(".lane-drawer") as HTMLElement;
      expect(drawer).toHaveStyle({ height: "270px" });
      expect(drawer.querySelectorAll(".drawer-stat.tone-muted")).toHaveLength(
        3,
      );
      expect(drawer.querySelector(".drawer-badge")).toHaveAttribute(
        "title",
        expect.stringContaining("상태줄"),
      );
    });

    it("다른 창으로 포커스가 옮겨가도 서랍은 유지하고 Esc·크기 변경·숨김으로만 닫는다", async () => {
      const { container } = await renderBoard();
      fireEvent.click(drawerToggles()[0]);
      fireEvent.blur(window);
      expect(container.querySelector(".lane-drawer")).not.toBeNull();

      fireEvent.keyDown(window, { key: "Escape" });
      expect(container.querySelector(".lane-drawer")).toBeNull();

      fireEvent.click(drawerToggles()[0]);
      emit("ui://overlay-size-changed", "middle");
      emit("ui://overlay-size-changed", "large");
      expect(container.querySelector(".lane-drawer")).toBeNull();

      fireEvent.click(drawerToggles()[0]);
      Object.defineProperty(document, "hidden", {
        configurable: true,
        value: true,
      });
      fireEvent(document, new Event("visibilitychange"));
      expect(container.querySelector(".lane-drawer")).toBeNull();
      Object.defineProperty(document, "hidden", {
        configurable: true,
        value: false,
      });
    });

    it("서랍이 열려 있고 오버레이에 포커스가 있을 때만 불투명하게, blur 시 설정 투명도로 돌아간다", async () => {
      const { container } = await renderBoard(50);
      const overlay = container.querySelector("main") as HTMLElement;
      const opacity = () => overlay.style.getPropertyValue("--overlay-opacity");
      fireEvent.focus(window);
      expect(opacity()).toBe("0.5");

      fireEvent.click(drawerToggles()[0]);
      expect(opacity()).toBe("1");
      fireEvent.blur(window);
      expect(opacity()).toBe("0.5");
      expect(container.querySelector(".lane-drawer")).not.toBeNull();
      fireEvent.focus(window);
      expect(opacity()).toBe("1");

      fireEvent.click(drawerToggles()[0]);
      expect(opacity()).toBe("0.5");
    });
  });
});
