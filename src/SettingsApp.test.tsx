import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type {
  EditableSettings,
  ProviderDiscoveryInfo,
  StatusLineProfileView,
} from "./types";
import SettingsApp, { normalizeWeekdayWeights } from "./SettingsApp";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  open: vi.fn(),
  isPermissionGranted: vi.fn(),
  requestPermission: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  sessionId: 0,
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
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: mocks.open }));
vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: mocks.isPermissionGranted,
  requestPermission: mocks.requestPermission,
}));

const savedSettings: EditableSettings = {
  paceSettings: {
    weekdayWeights: [5, 5, 5, 5, 5, 5, 5],
  },
  providers: [
    {
      provider: "codex",
      enabled: true,
      executablePath: null,
      notificationsEnabled: false,
      oauthConsent: false,
      hiddenScopes: [],
    },
    {
      provider: "claude_code",
      enabled: false,
      executablePath: null,
      notificationsEnabled: false,
      oauthConsent: false,
      hiddenScopes: [],
    },
    {
      provider: "antigravity",
      enabled: false,
      executablePath: null,
      notificationsEnabled: false,
      oauthConsent: false,
      hiddenScopes: [],
    },
  ],
  overlayOpacity: 100,
  language: "ko",
};

const defaultDiscovery: ProviderDiscoveryInfo[] = [
  {
    provider: "codex",
    initialScanCompleted: true,
    detected: true,
    compatible: true,
    version: "codex-cli 0.144.6",
    detectedPath: "C:\\tools\\codex.cmd",
    connection: "ready",
    issueCode: null,
    errorMessage: null,
  },
  {
    provider: "claude_code",
    initialScanCompleted: true,
    detected: false,
    compatible: false,
    version: null,
    detectedPath: null,
    connection: "disabled",
    issueCode: null,
    errorMessage: null,
  },
  {
    provider: "antigravity",
    initialScanCompleted: true,
    detected: false,
    compatible: false,
    version: null,
    detectedPath: null,
    connection: "disabled",
    issueCode: null,
    errorMessage: null,
  },
];

async function renderLoadedSettings() {
  render(<SettingsApp />);
  const slider = await screen.findByLabelText("오버레이 투명도");
  await waitFor(() => expect(slider).toBeEnabled());
  return slider;
}

describe("요일별 강도 계산", () => {
  it("0.1% 최대 나머지 방식으로 정확히 100%를 배분한다", () => {
    expect(normalizeWeekdayWeights([5, 5, 5, 5, 5, 5, 5])).toEqual([
      14.3, 14.3, 14.3, 14.3, 14.3, 14.3, 14.2,
    ]);
    expect(normalizeWeekdayWeights([8, 8, 8, 8, 8, 5, 5])).toEqual([
      16, 16, 16, 16, 16, 10, 10,
    ]);
    expect(normalizeWeekdayWeights([4, 4, 4, 4, 4, 10, 10])).toEqual([
      10, 10, 10, 10, 10, 25, 25,
    ]);
    expect(normalizeWeekdayWeights([0, 0, 0, 0, 0, 0, 0])).toEqual([
      14.3, 14.3, 14.3, 14.3, 14.3, 14.3, 14.2,
    ]);
  });
});

describe("설정 창", () => {
  beforeEach(() => {
    mocks.invoke.mockReset();
    mocks.open.mockReset();
    mocks.isPermissionGranted.mockReset();
    mocks.requestPermission.mockReset();
    mocks.listeners.clear();
    mocks.sessionId = 0;
    mocks.isPermissionGranted.mockResolvedValue(false);
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) =>
      window.setTimeout(() => callback(performance.now()), 0),
    );
    vi.stubGlobal("cancelAnimationFrame", (id: number) =>
      window.clearTimeout(id),
    );
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          mocks.sessionId += 1;
          return Promise.resolve({
            sessionId: mocks.sessionId,
            settings: savedSettings,
            launchAtLogin: false,
            providerDiscovery: defaultDiscovery,
          });
        }
        if (command === "save_editable_settings") {
          mocks.sessionId += 1;
          return Promise.resolve({
            sessionId: mocks.sessionId,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: defaultDiscovery,
          });
        }
        return Promise.resolve();
      },
    );
  });

  it("단독 렌더에도 base.css가 적용되고 서비스 카드 제목에 공식 단색 아이콘을 둔다", async () => {
    await renderLoadedSettings();
    // Frameless 520×660 window: its own drag header with eyebrow, title and ×.
    const header = document.querySelector(".settings-page > header");
    expect(header).toHaveAttribute("data-tauri-drag-region");
    expect(header?.querySelector("p")).toHaveTextContent("QuotaPacer");
    expect(
      screen.getByRole("heading", { level: 1, name: "설정" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "설정 닫기" }),
    ).toBeInTheDocument();
    // P0 regression: the lazily loaded settings window once rendered without
    // root sizing, so the save footer fell outside the window.
    expect(getComputedStyle(document.documentElement).height).toBe("100%");
    expect(getComputedStyle(document.body).margin).toBe("0px");
    expect(
      getComputedStyle(document.querySelector(".settings-page") as Element)
        .boxSizing,
    ).toBe("border-box");
    expect(getComputedStyle(document.documentElement).fontFamily).toContain(
      "Pretendard",
    );
    expect(
      getComputedStyle(document.documentElement).getPropertyValue("--safe"),
    ).toContain("#5fe0a6");
    // The overlay stylesheet never leaks into the settings window.
    const styles = [...document.querySelectorAll("style")]
      .map((style) => style.textContent ?? "")
      .join("\n");
    expect(styles).not.toContain(".board-lane");
    expect(document.querySelector(".settings-content")).toHaveClass(
      "qp-scroll",
    );
    expect(screen.getByRole("button", { name: "저장" })).toBeInTheDocument();
    const codexHeading = screen.getByRole("heading", { name: "Codex" });
    expect(
      codexHeading.querySelector("svg.provider-icon[aria-hidden='true']"),
    ).toHaveAttribute("data-provider", "codex");
    expect(
      document.getElementById("settings-section-weekly-plan"),
    ).not.toBeNull();
    expect(document.getElementById("settings-section-services")).not.toBeNull();
  });
  it("오버레이 딥링크(take_settings_section, ui://settings-focus)로 해당 섹션까지 스크롤한다", async () => {
    const scrollIntoView = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scrollIntoView;
    onTestFinished(() => {
      Element.prototype.scrollIntoView = original;
    });
    const base = mocks.invoke.getMockImplementation();
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) =>
        command === "take_settings_section"
          ? Promise.resolve("weekly-plan")
          : base?.(command, args),
    );
    await renderLoadedSettings();
    await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(1));
    expect(scrollIntoView.mock.contexts[0]).toBe(
      document.getElementById("settings-section-weekly-plan"),
    );

    mocks.listeners.get("ui://settings-focus")?.({ payload: "services" });
    await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(2));
    expect(scrollIntoView.mock.contexts[1]).toBe(
      document.getElementById("settings-section-services"),
    );
    mocks.listeners.get("ui://settings-focus")?.({ payload: "claude" });
    await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(3));
    expect(scrollIntoView.mock.contexts[2]).toBe(
      document.getElementById("settings-section-claude"),
    );
    // Unknown sections are ignored.
    mocks.listeners.get("ui://settings-focus")?.({ payload: "nope" });
    await new Promise((resolve) => window.setTimeout(resolve, 10));
    expect(scrollIntoView).toHaveBeenCalledTimes(3);
  });

  it("계획 모드와 숫자 입력 없이 요일별 강도 이퀄라이저를 표시한다", async () => {
    await renderLoadedSettings();

    expect(
      screen.queryByRole("radiogroup", { name: "계획 모드" }),
    ).not.toBeInTheDocument();
    expect(screen.queryAllByRole("spinbutton")).toHaveLength(0);
    expect(
      screen.getAllByRole("slider", { name: /요일 상대 사용 강도$/ }),
    ).toHaveLength(7);
    expect(screen.getByLabelText("월요일 상대 사용 강도")).toHaveValue("5");
    expect(screen.getByText("합계 100.0%")).toBeInTheDocument();
    expect(screen.getAllByText("14.3%")).toHaveLength(6);
    expect(screen.getByText("14.2%")).toBeInTheDocument();
  });

  it("Large 계획 표시 방식은 설정 화면에서 제공하지 않는다", async () => {
    await renderLoadedSettings();

    expect(
      screen.queryByRole("radiogroup", { name: "Large 모드 7일 계획 표시" }),
    ).not.toBeInTheDocument();
  });

  it("연속된 투명도 변경은 최신 값 하나로 미리보기한다", async () => {
    const slider = await renderLoadedSettings();

    fireEvent.change(slider, { target: { value: "70" } });
    fireEvent.change(slider, { target: { value: "65" } });

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("preview_overlay_opacity", {
        sessionId: 1,
        revision: 1,
        overlayOpacity: 65,
      }),
    );
    expect(
      mocks.invoke.mock.calls.filter(
        ([command]) => command === "preview_overlay_opacity",
      ),
    ).toHaveLength(1);
  });

  it("투명도 슬라이더를 1% 단위로 조절한다", async () => {
    const slider = await renderLoadedSettings();

    expect(slider).toHaveAttribute("step", "1");
    fireEvent.change(slider, { target: { value: "99" } });

    expect(slider).toHaveValue("99");
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("preview_overlay_opacity", {
        sessionId: 1,
        revision: 1,
        overlayOpacity: 99,
      }),
    );
  });

  it("한 요일의 강도만 바꾸고 실제 배분 합계를 100%로 유지한다", async () => {
    await renderLoadedSettings();
    const sliders = screen.getAllByRole("slider", {
      name: /요일 상대 사용 강도$/,
    });
    fireEvent.change(sliders[0], { target: { value: "10" } });

    expect(sliders[0]).toHaveValue("10");
    sliders.slice(1).forEach((slider) => expect(slider).toHaveValue("5"));
    expect(screen.getByText("25.0%")).toBeInTheDocument();
    expect(screen.getAllByText("12.5%")).toHaveLength(6);
    expect(
      screen.getByText(/막대는 자동으로 움직이지 않습니다/),
    ).toBeInTheDocument();
  });

  it("요일 강도와 투명도 슬라이더에 현재 값의 채움 비율을 제공한다", async () => {
    const opacitySlider = await renderLoadedSettings();
    const weekdaySlider = screen.getByLabelText("월요일 상대 사용 강도");

    expect(weekdaySlider).toHaveStyle({ "--range-progress": "50%" });
    fireEvent.change(weekdaySlider, { target: { value: "10" } });
    expect(weekdaySlider).toHaveStyle({ "--range-progress": "100%" });
    fireEvent.change(weekdaySlider, { target: { value: "0" } });
    expect(weekdaySlider).toHaveStyle({ "--range-progress": "0%" });

    expect(opacitySlider).toHaveStyle({ "--range-progress": "100%" });
    fireEvent.change(opacitySlider, { target: { value: "70" } });
    expect(opacitySlider).toHaveStyle({ "--range-progress": "50%" });
    fireEvent.change(opacitySlider, { target: { value: "40" } });
    expect(opacitySlider).toHaveStyle({ "--range-progress": "0%" });
  });

  it("프리셋으로 평일 중심과 주말 중심 강도를 적용한다", async () => {
    await renderLoadedSettings();
    fireEvent.click(screen.getByRole("button", { name: "평일 중심" }));
    expect(screen.getByLabelText("월요일 상대 사용 강도")).toHaveValue("8");
    expect(screen.getByLabelText("토요일 상대 사용 강도")).toHaveValue("5");
    expect(screen.getAllByText("16.0%")).toHaveLength(5);
    expect(screen.getAllByText("10.0%")).toHaveLength(2);

    fireEvent.click(screen.getByRole("button", { name: "주말 중심" }));
    expect(screen.getByLabelText("월요일 상대 사용 강도")).toHaveValue("4");
    expect(screen.getByLabelText("토요일 상대 사용 강도")).toHaveValue("10");
    expect(screen.getAllByText("10.0%")).toHaveLength(5);
    expect(screen.getAllByText("25.0%")).toHaveLength(2);
  });

  it("모든 요일이 0이 되는 마지막 조작을 막는다", async () => {
    await renderLoadedSettings();
    const sliders = screen.getAllByRole("slider", {
      name: /요일 상대 사용 강도$/,
    });
    sliders.slice(0, 6).forEach((slider) => {
      fireEvent.change(slider, { target: { value: "0" } });
    });
    fireEvent.change(sliders[6], { target: { value: "0" } });

    sliders.slice(0, 6).forEach((slider) => expect(slider).toHaveValue("0"));
    expect(sliders[6]).toHaveValue("5");
    expect(
      screen.getByText(/최소 한 요일의 사용 강도는 1 이상/),
    ).toBeInTheDocument();
  });

  it("잘못된 요일별 강도 초안은 균등 배분으로 복구한다", async () => {
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "begin_settings_session") {
        return Promise.resolve({
          sessionId: 1,
          settings: {
            ...savedSettings,
            paceSettings: {
              ...savedSettings.paceSettings,
              weekdayWeights: [0, 0, 0, 0, 0, 0, 0],
            },
          },
        });
      }
      if (command === "save_editable_settings") {
        return Promise.resolve({ sessionId: 2, settings: savedSettings });
      }
      return Promise.resolve();
    });
    await renderLoadedSettings();

    expect(
      screen.getAllByRole("slider", { name: /요일 상대 사용 강도$/ }),
    ).toHaveLength(7);
    expect(screen.getByLabelText("월요일 상대 사용 강도")).toHaveValue("5");
    expect(
      screen.getAllByText(/잘못된 요일별 강도 초안을 균등 배분으로 복구/)
        .length,
    ).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "저장" })).toBeEnabled();
  });

  it("투명도 헤더에 현재 수치를 상시 표시하고 슬라이더 조작 중에만 툴팁을 표시한다", async () => {
    const slider = await renderLoadedSettings();
    expect(screen.getByText("100%")).toBeInTheDocument();
    expect(screen.queryByTestId("opacity-tooltip")).not.toBeInTheDocument();

    fireEvent.pointerDown(slider);
    expect(screen.getByTestId("opacity-tooltip")).toHaveTextContent("100%");
    fireEvent.change(slider, { target: { value: "65" } });
    expect(screen.getByTestId("opacity-tooltip")).toHaveTextContent("65%");

    fireEvent.pointerUp(slider);
    expect(screen.queryByTestId("opacity-tooltip")).not.toBeInTheDocument();
    expect(screen.getByText("65%")).toBeInTheDocument();
  });

  it("평일 전용 프리셋, 숨긴 오버레이 미리보기 안내, 주간 리셋 기준 예시를 표시한다", async () => {
    const resetSample = Math.floor(
      new Date(2026, 11, 26, 21, 0, 0).getTime() / 1_000,
    );
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "begin_settings_session") {
        return Promise.resolve({
          sessionId: 1,
          settings: savedSettings,
          launchAtLogin: false,
          providerDiscovery: defaultDiscovery,
          overlayVisible: false,
          weeklyResets: [
            ["codex", resetSample],
            ["claude_code", resetSample + 3600],
          ],
        });
      }
      return Promise.resolve();
    });
    await renderLoadedSettings();

    expect(
      screen.getByText("오버레이가 숨겨져 있어 미리보기가 보이지 않습니다."),
    ).toBeInTheDocument();
    expect(screen.getByText(/Codex · 21시/)).toBeInTheDocument();
    expect(screen.getByText(/Claude Code · 22시/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "평일 전용" }));
    expect(screen.getByLabelText("토요일 상대 사용 강도")).toHaveValue("0");
    expect(screen.getByLabelText("일요일 상대 사용 강도")).toHaveValue("0");
    expect(screen.getByLabelText("월요일 상대 사용 강도")).toHaveValue("8");
  });

  it("강도, provider별 알림 활성화와 투명도를 전역 저장으로 한 번에 확정한다", async () => {
    mocks.requestPermission.mockResolvedValue("granted");
    const slider = await renderLoadedSettings();

    fireEvent.click(screen.getByLabelText("Codex OS 경고 알림"));
    await waitFor(() => expect(mocks.requestPermission).toHaveBeenCalled());
    fireEvent.click(screen.getByRole("button", { name: "평일 중심" }));
    fireEvent.change(slider, { target: { value: "65" } });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: expect.objectContaining({
          overlayOpacity: 65,
          paceSettings: expect.objectContaining({
            weekdayWeights: [8, 8, 8, 8, 8, 5, 5],
          }),
          providers: expect.arrayContaining([
            expect.objectContaining({
              provider: "codex",
              notificationsEnabled: true,
            }),
          ]),
        }),
        launchAtLogin: false,
      }),
    );
    expect(screen.getByRole("button", { name: "저장" })).toBeDisabled();
  });

  it("로그인 시 자동 실행을 저장 전 초안으로 유지하고 함께 확정한다", async () => {
    await renderLoadedSettings();
    const launchAtLogin = screen.getByLabelText("로그인 시 자동 실행 사용");

    expect(launchAtLogin).not.toBeChecked();
    fireEvent.click(launchAtLogin);
    expect(screen.getByRole("button", { name: "저장" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "저장" }));

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: savedSettings,
        launchAtLogin: true,
      }),
    );
    expect(launchAtLogin).toBeChecked();
    expect(screen.getByRole("button", { name: "저장" })).toBeDisabled();
  });

  it("로그인 시 자동 실행 초안을 폐기하면 기존 상태로 복원한다", async () => {
    await renderLoadedSettings();
    const launchAtLogin = screen.getByLabelText("로그인 시 자동 실행 사용");

    fireEvent.click(launchAtLogin);
    fireEvent.click(screen.getByRole("button", { name: "설정 닫기" }));
    fireEvent.click(screen.getByRole("button", { name: "변경사항 폐기" }));

    await waitFor(() => expect(launchAtLogin).not.toBeChecked());
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "save_editable_settings",
      expect.anything(),
    );
  });

  it("알림 권한 거부 시 인라인 경고를 유지한다고 안내한다", async () => {
    mocks.requestPermission.mockResolvedValue("denied");
    await renderLoadedSettings();
    fireEvent.click(screen.getByLabelText("Codex OS 경고 알림"));

    expect(
      await screen.findByText(/인라인 경고는 계속 표시됩니다/),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Codex OS 경고 알림")).not.toBeChecked();
  });

  it("미저장 닫기에서 계속 편집하거나 변경사항을 폐기할 수 있다", async () => {
    const slider = await renderLoadedSettings();
    fireEvent.change(slider, { target: { value: "65" } });
    fireEvent.click(screen.getByRole("button", { name: "설정 닫기" }));

    expect(
      screen.getByRole("alertdialog", { name: "변경사항을 저장할까요?" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "계속 편집" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(mocks.invoke).not.toHaveBeenCalledWith("close_settings_window");

    fireEvent.click(screen.getByRole("button", { name: "설정 닫기" }));
    fireEvent.click(screen.getByRole("button", { name: "변경사항 폐기" }));

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("cancel_settings_session", {
        sessionId: 1,
      }),
    );
    expect(slider).toHaveValue("100");
    expect(mocks.invoke).toHaveBeenCalledWith("close_settings_window");
  });

  it("네이티브 닫기와 Esc도 동일한 미저장 확인 흐름을 사용한다", async () => {
    const slider = await renderLoadedSettings();
    fireEvent.change(slider, { target: { value: "65" } });

    mocks.listeners.get("ui://settings-close-requested")?.({
      payload: undefined,
    });
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
  });

  it("닫기 확인에서 저장하면 새 세션을 정리한 뒤 창을 파괴한다", async () => {
    const slider = await renderLoadedSettings();
    fireEvent.change(slider, { target: { value: "65" } });
    fireEvent.click(screen.getByRole("button", { name: "설정 닫기" }));
    fireEvent.click(screen.getAllByRole("button", { name: "저장" })[1]);

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("cancel_settings_session", {
        sessionId: 2,
      }),
    );
    expect(mocks.invoke).toHaveBeenCalledWith("close_settings_window");
  });

  it("마운트 레이아웃 커밋 시 settings_window_ready를 호출한다", async () => {
    await renderLoadedSettings();
    expect(mocks.invoke).toHaveBeenCalledWith("settings_window_ready");
  });

  it("설정 창을 다시 열면 미저장 초안 대신 최신 저장값을 불러온다", async () => {
    const slider = await renderLoadedSettings();
    fireEvent.change(slider, { target: { value: "65" } });
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 2,
            settings: {
              ...savedSettings,
              overlayOpacity: 80,
            },
          });
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({ sessionId: 3, settings: args?.settings });
        }
        return Promise.resolve();
      },
    );

    mocks.listeners.get("ui://settings-opened")?.({ payload: undefined });

    await waitFor(() => expect(slider).toHaveValue("80"));
    expect(screen.getByRole("button", { name: "저장" })).toBeDisabled();
  });

  it("설정 열기 요청이 초기 로드와 겹치면 세션 시작을 직렬화한다", async () => {
    let resolveFirst:
      | ((value: { sessionId: number; settings: EditableSettings }) => void)
      | undefined;
    let beginCalls = 0;
    mocks.invoke.mockImplementation((command: string) => {
      if (command !== "begin_settings_session") return Promise.resolve();
      beginCalls += 1;
      if (beginCalls === 1) {
        return new Promise((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve({
        sessionId: 2,
        settings: { ...savedSettings, overlayOpacity: 80 },
      });
    });
    render(<SettingsApp />);
    await waitFor(() => expect(resolveFirst).toBeDefined());

    mocks.listeners.get("ui://settings-opened")?.({ payload: undefined });
    expect(beginCalls).toBe(1);
    resolveFirst?.({ sessionId: 1, settings: savedSettings });

    await waitFor(() => expect(beginCalls).toBe(2));
    expect(await screen.findByLabelText("오버레이 투명도")).toHaveValue("80");
  });

  it("권한 허용 후 변경사항을 폐기하면 앱 알림 값만 복원한다", async () => {
    mocks.requestPermission.mockResolvedValue("granted");
    await renderLoadedSettings();
    fireEvent.click(screen.getByLabelText("Codex OS 경고 알림"));
    await waitFor(() =>
      expect(screen.getByLabelText("Codex OS 경고 알림")).toBeChecked(),
    );

    fireEvent.click(screen.getByRole("button", { name: "설정 닫기" }));
    fireEvent.click(screen.getByRole("button", { name: "변경사항 폐기" }));

    await waitFor(() =>
      expect(screen.getByLabelText("Codex OS 경고 알림")).not.toBeChecked(),
    );
    expect(screen.getByText(/허용됨/)).toBeInTheDocument();
  });

  it("최근 이력 삭제는 확인 대화상자를 거쳐 실행하고 설정을 dirty로 만들지 않는다", async () => {
    await renderLoadedSettings();
    expect(
      screen.getByText(/최근 사용률 이력과 알림 중복 방지 상태를 최대 25시간/),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "이력 삭제" }));
    const confirmDialog = screen.getByRole("alertdialog", {
      name: "최근 이력을 삭제할까요?",
    });
    fireEvent.click(
      within(confirmDialog).getByRole("button", { name: "취소" }),
    );
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(mocks.invoke).not.toHaveBeenCalledWith("clear_pace_history");

    fireEvent.click(screen.getByRole("button", { name: "이력 삭제" }));
    const confirmAgain = screen.getByRole("alertdialog", {
      name: "최근 이력을 삭제할까요?",
    });
    fireEvent.click(within(confirmAgain).getByRole("button", { name: "삭제" }));

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("clear_pace_history"),
    );
    expect(
      await screen.findByText("최근 페이스 이력과 알림 상태를 삭제했습니다."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "저장" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "설정 닫기" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("close_settings_window"),
    );
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("꺼진 서비스 카드는 접혀 있고, 변경 시 푸터에 미저장 안내를 표시하며 Ctrl+S로 저장한다", async () => {
    await renderLoadedSettings();
    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    expect(claudeCard).toHaveClass("is-collapsed");
    expect(
      within(claudeCard).queryByLabelText("Claude Code 사용량 조회 동의"),
    ).toBeNull();

    fireEvent.click(within(claudeCard).getByLabelText("Claude Code 사용"));
    expect(claudeCard).not.toHaveClass("is-collapsed");
    expect(
      within(claudeCard).getByLabelText("Claude Code 사용량 조회 동의"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("저장되지 않은 변경사항이 있습니다."),
    ).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith(
        "save_editable_settings",
        expect.anything(),
      ),
    );
  });

  it("영어를 선택해 설정 화면을 전환하고 언어 값을 저장한다", async () => {
    await renderLoadedSettings();

    const koreanCombobox = screen.getByRole("combobox", {
      name: "표시 언어",
    });
    expect(koreanCombobox).toHaveTextContent("한국어");
    expect(koreanCombobox).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(koreanCombobox);
    const listbox = screen.getByRole("listbox", { name: "표시 언어 선택" });
    expect(within(listbox).getAllByRole("option")).toHaveLength(2);
    expect(
      within(listbox).getByRole("option", { name: "한국어" }),
    ).toHaveAttribute("aria-selected", "true");
    fireEvent.click(within(listbox).getByRole("option", { name: "English" }));

    expect(mocks.invoke).toHaveBeenCalledWith("preview_language", {
      sessionId: 1,
      revision: 1,
      language: "en",
    });

    expect(
      screen.getByRole("heading", { name: "Settings" }),
    ).toBeInTheDocument();
    const weeklyPlanHeading = screen
      .getByText("Weekly usage plan")
      .closest(".weekly-plan-heading");
    const weeklyPlanHelp = screen.getByText(/allocation is normalized to 100%/);
    expect(weeklyPlanHeading).toContainElement(weeklyPlanHelp);
    expect(getComputedStyle(weeklyPlanHeading as HTMLElement).display).toBe(
      "grid",
    );
    expect(getComputedStyle(weeklyPlanHelp).gridColumn).toBe("1 / -1");
    const weekdayBoundaryHelp = screen.getByText(
      /Daily shares apply to all services/,
    );
    expect(getComputedStyle(weekdayBoundaryHelp).margin).toBe("0px");
    expect(getComputedStyle(weekdayBoundaryHelp).paddingTop).toBe("20px");
    expect(
      screen.getByRole("combobox", { name: "Display language" }),
    ).toHaveTextContent("English");
    expect(
      screen.getAllByRole("slider", { name: /relative usage intensity$/ }),
    ).toHaveLength(7);
    for (const label of ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]) {
      expect(screen.getByText(label)).toBeInTheDocument();
    }

    fireEvent.click(screen.getByRole("combobox", { name: "Display language" }));
    fireEvent.click(screen.getByRole("option", { name: "한국어" }));
    expect(mocks.invoke).toHaveBeenCalledWith("preview_language", {
      sessionId: 1,
      revision: 2,
      language: "ko",
    });
    expect(
      screen.getAllByRole("slider", { name: /요일 상대 사용 강도$/ }),
    ).toHaveLength(7);

    fireEvent.click(screen.getByRole("combobox", { name: "표시 언어" }));
    fireEvent.click(screen.getByRole("option", { name: "English" }));
    expect(mocks.invoke).toHaveBeenCalledWith("preview_language", {
      sessionId: 1,
      revision: 3,
      language: "en",
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: expect.objectContaining({ language: "en" }),
        launchAtLogin: false,
      }),
    );
    expect(document.documentElement).toHaveAttribute("lang", "en");
  });

  it("언어 listbox를 키보드로 탐색하고 선택 없이 닫는다", async () => {
    await renderLoadedSettings();
    const combobox = screen.getByRole("combobox", { name: "표시 언어" });

    fireEvent.keyDown(combobox, { key: "ArrowDown" });
    expect(combobox).toHaveAttribute("aria-expanded", "true");
    expect(combobox).toHaveAttribute(
      "aria-activedescendant",
      "display-language-option-ko",
    );
    fireEvent.keyDown(combobox, { key: "End" });
    expect(combobox).toHaveAttribute(
      "aria-activedescendant",
      "display-language-option-en",
    );
    fireEvent.keyDown(combobox, { key: "Home" });
    fireEvent.keyDown(combobox, { key: "ArrowDown" });
    fireEvent.keyDown(combobox, { key: "Enter" });

    expect(mocks.invoke).toHaveBeenCalledWith("preview_language", {
      sessionId: 1,
      revision: 1,
      language: "en",
    });
    const englishCombobox = screen.getByRole("combobox", {
      name: "Display language",
    });
    expect(englishCombobox).toHaveTextContent("English");

    fireEvent.keyDown(englishCombobox, { key: " " });
    fireEvent.keyDown(englishCombobox, { key: "Home" });
    fireEvent.keyDown(englishCombobox, { key: "Escape" });
    expect(englishCombobox).toHaveAttribute("aria-expanded", "false");
    expect(englishCombobox).toHaveTextContent("English");
    expect(mocks.invoke).not.toHaveBeenCalledWith("close_settings_window");

    fireEvent.keyDown(englishCombobox, { key: "Enter" });
    fireEvent.keyDown(englishCombobox, { key: "Tab" });
    expect(englishCombobox).toHaveAttribute("aria-expanded", "false");

    fireEvent.keyDown(englishCombobox, { key: "ArrowUp" });
    fireEvent.pointerDown(document.body);
    expect(englishCombobox).toHaveAttribute("aria-expanded", "false");

    fireEvent.keyDown(englishCombobox, { key: "ArrowDown" });
    fireEvent.scroll(document.querySelector(".settings-content") as Element);
    expect(englishCombobox).toHaveAttribute("aria-expanded", "false");
  });

  it("탐지된 CLI가 없으면 선택한 실행 파일 검증 후 서비스만 초안에서 켠다", async () => {
    const settings = {
      ...savedSettings,
      providers: savedSettings.providers.map((p) => ({
        ...p,
        enabled: false,
        executablePath: null,
      })),
    };
    const discovery = defaultDiscovery.map((p) => ({
      ...p,
      detected: false,
      compatible: false,
      detectedPath: null,
      version: null,
    }));
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "begin_settings_session")
        return Promise.resolve({
          sessionId: 1,
          settings,
          providerDiscovery: discovery,
        });
      if (command === "inspect_provider_cli")
        return Promise.resolve({ version: "2.0" });
      return Promise.resolve();
    });
    await renderLoadedSettings();
    expect(screen.getByText(/CLI를 찾지 못했습니다/)).toBeInTheDocument();
    const choose = screen.getByRole("button", {
      name: "Codex 실행 파일 선택 후 켜기",
    });
    mocks.open.mockResolvedValueOnce(null);
    fireEvent.click(choose);
    expect(screen.getByLabelText("Codex 사용")).not.toBeChecked();
    mocks.open.mockResolvedValueOnce("C:/local/codex.exe");
    fireEvent.click(choose);
    expect(await screen.findByText("C:/local/codex.exe")).toBeInTheDocument();
    expect(screen.getByText("저장 전")).toBeInTheDocument();
    expect(screen.getByLabelText("Codex 사용")).toBeChecked();
    expect(screen.getByLabelText("Claude Code 사용")).not.toBeChecked();
    expect(
      mocks.invoke.mock.calls.some(
        ([command]) => command === "save_editable_settings",
      ),
    ).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "계획 펼치기" }));
    expect(
      screen.getByRole("button", { name: "평일 전용" }),
    ).toBeInTheDocument();
  });

  it("서비스 연결 섹션은 QuotaPacer 브랜드와 등록된 서비스만 표시하고 발견됨·켜기 힌트를 자동 활성화하지 않는다", async () => {
    const discoveryWithAgyDetected: ProviderDiscoveryInfo[] = [
      defaultDiscovery[0],
      {
        provider: "antigravity",
        initialScanCompleted: true,
        detected: true,
        compatible: true,
        version: "1.5.19",
        detectedPath: "C:\\tools\\agy.exe",
        connection: "disabled",
        issueCode: null,
        errorMessage: null,
      },
    ];
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 1,
            settings: savedSettings,
            launchAtLogin: false,
            providerDiscovery: discoveryWithAgyDetected,
          });
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({
            sessionId: 2,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: discoveryWithAgyDetected,
          });
        }
        return Promise.resolve();
      },
    );
    await renderLoadedSettings();

    expect(screen.getByText("QuotaPacer")).toBeInTheDocument();
    expect(screen.queryByText("Codex Pace")).not.toBeInTheDocument();
    expect(screen.getByText("Codex")).toBeInTheDocument();
    expect(screen.getByText("Claude Code")).toBeInTheDocument();
    expect(screen.getByText("Antigravity")).toBeInTheDocument();
    expect(screen.getByText("탐지됨 · codex-cli 0.144.6")).toBeInTheDocument();

    // Antigravity was detected after initial scan, stays disabled until user clicks hint/switch.
    const agyToggle = screen.getByLabelText("Antigravity 사용");
    expect(agyToggle).not.toBeChecked();
    const hintButton = screen.getByRole("button", { name: "발견됨 · 켜기" });
    fireEvent.click(hintButton);

    expect(agyToggle).toBeChecked();
    expect(screen.getByRole("button", { name: "저장" })).toBeEnabled();
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "set_provider_enabled",
      expect.anything(),
    );
  });

  it("서비스 실행 파일 선택과 자동 탐지 복귀, 알림 끄기는 저장 전까지 초안으로만 유지된다", async () => {
    const initialWithNotifications: EditableSettings = {
      ...savedSettings,
      providers: [
        {
          provider: "codex",
          enabled: true,
          executablePath: null,
          notificationsEnabled: true,
        },
        {
          provider: "antigravity",
          enabled: true,
          executablePath: "C:\\custom\\agy.exe",
          notificationsEnabled: false,
        },
      ],
    };
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 1,
            settings: initialWithNotifications,
            launchAtLogin: false,
            providerDiscovery: defaultDiscovery,
          });
        }
        if (command === "inspect_provider_cli") {
          return Promise.resolve({
            path: args?.path,
            version: "codex-cli 0.150.0",
            meetsRecommendedVersion: true,
            appServerSupported: true,
          });
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({
            sessionId: 2,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: defaultDiscovery,
          });
        }
        return Promise.resolve();
      },
    );
    mocks.open.mockResolvedValue("C:\\custom\\codex.cmd");
    await renderLoadedSettings();

    // Turning OFF notifications must not request OS permission.
    fireEvent.click(screen.getByLabelText("Codex OS 경고 알림"));
    expect(mocks.requestPermission).not.toHaveBeenCalled();

    // Choosing Codex executable inspects in draft without saving immediately.
    fireEvent.click(
      screen.getByRole("button", { name: "Codex 실행 파일 선택" }),
    );
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("inspect_provider_cli", {
        provider: "codex",
        path: "C:\\custom\\codex.cmd",
      }),
    );
    expect(
      await screen.findByText("C:\\custom\\codex.cmd"),
    ).toBeInTheDocument();

    // Resetting Antigravity executable to auto-detect updates draft only.
    const agyCard = screen
      .getByRole("heading", { name: "Antigravity" })
      .closest(".provider-card") as HTMLElement;
    fireEvent.click(
      within(agyCard).getByRole("button", { name: "자동 탐지로 되돌리기" }),
    );
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "set_provider_executable",
      expect.anything(),
    );
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "clear_provider_executable",
      expect.anything(),
    );

    // Save commits all provider changes atomically.
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: expect.objectContaining({
          providers: [
            {
              provider: "codex",
              enabled: true,
              executablePath: "C:\\custom\\codex.cmd",
              notificationsEnabled: false,
              oauthConsent: false,
              hiddenScopes: [],
            },
            {
              provider: "claude_code",
              enabled: false,
              executablePath: null,
              notificationsEnabled: false,
              oauthConsent: false,
              hiddenScopes: [],
            },
            {
              provider: "antigravity",
              enabled: true,
              executablePath: null,
              notificationsEnabled: false,
              oauthConsent: false,
              hiddenScopes: [],
            },
          ],
        }),
        launchAtLogin: false,
      }),
    );
  });

  it("Claude Code OAuth 동의는 한/영 안내 문구와 함께 초안·저장·폐기 흐름으로 동작한다", async () => {
    const claudeEnabledNoConsent: EditableSettings = {
      ...savedSettings,
      providers: [
        {
          provider: "codex",
          enabled: true,
          executablePath: null,
          notificationsEnabled: false,
          oauthConsent: false,
        },
        {
          provider: "claude_code",
          enabled: true,
          executablePath: null,
          notificationsEnabled: false,
          oauthConsent: false,
        },
        {
          provider: "antigravity",
          enabled: false,
          executablePath: null,
          notificationsEnabled: false,
          oauthConsent: false,
        },
      ],
    };
    const discoveryWithClaude: ProviderDiscoveryInfo[] = [
      defaultDiscovery[0],
      {
        provider: "claude_code",
        initialScanCompleted: true,
        detected: true,
        compatible: true,
        version: "2.1.332 (Claude Code)",
        detectedPath: "C:\\Users\\test\\.local\\bin\\claude.exe",
        connection: "consent_required",
        issueCode: "oauthConsentRequired",
        errorMessage: null,
      },
      defaultDiscovery[2],
    ];
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 1,
            settings: claudeEnabledNoConsent,
            launchAtLogin: false,
            providerDiscovery: discoveryWithClaude,
          });
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({
            sessionId: 2,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: discoveryWithClaude,
          });
        }
        return Promise.resolve();
      },
    );
    await renderLoadedSettings();

    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    expect(within(claudeCard).getByText("조회 방식 선택")).toBeInTheDocument();
    expect(
      within(claudeCard).getByText(
        "로컬 Claude 로그인 토큰을 조회할 때마다 읽어 Anthropic 사용량 API에만 보냅니다. 토큰을 저장하거나 갱신하지 않습니다.",
      ),
    ).toBeInTheDocument();

    const consentToggle = within(claudeCard).getByLabelText(
      "Claude Code 사용량 조회 동의",
    );
    expect(consentToggle).not.toBeChecked();

    // Toggling consent only updates draft; it never calls set_provider_oauth_consent directly.
    fireEvent.click(consentToggle);
    expect(consentToggle).toBeChecked();
    expect(screen.getByRole("button", { name: "저장" })).toBeEnabled();
    expect(mocks.invoke).not.toHaveBeenCalledWith(
      "set_provider_oauth_consent",
      expect.anything(),
    );

    // Switching language to English shows exact English consent description.
    fireEvent.click(screen.getByRole("combobox", { name: "표시 언어" }));
    fireEvent.click(screen.getByRole("option", { name: "English" }));
    expect(
      within(claudeCard).getByText(
        "Reads your local Claude login token on each check and sends it only to the Anthropic usage API. Tokens are never stored or refreshed.",
      ),
    ).toBeInTheDocument();

    // Saving commits oauthConsent: true atomically.
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: expect.objectContaining({
          providers: expect.arrayContaining([
            expect.objectContaining({
              provider: "claude_code",
              enabled: true,
              oauthConsent: true,
            }),
          ]),
        }),
        launchAtLogin: false,
      }),
    );
  });

  it("Claude statusLine 영역은 상태별 안내·원래 명령을 표시하고 확인 후 즉시 연결·해제한다", async () => {
    const externalProfile: StatusLineProfileView = {
      profileId: "c:/users/test/.claude/settings.json",
      settingsPath: "C:\\Users\\test\\.claude\\settings.json",
      configDir: "C:\\Users\\test\\.claude",
      status: "external",
      blockedReason: null,
      decodedOriginalCommand:
        "node C:\\Users\\test\\.orca\\claude-statusline.js",
      currentCommand: "node C:\\Users\\test\\.orca\\claude-statusline.js",
      pingPongDetected: false,
      lastReceivedAt: null,
    };
    const connectedProfile: StatusLineProfileView = {
      ...externalProfile,
      status: "connected",
      currentCommand:
        "C:/Users/TEST/AppData/Local/QuotaPacer/bin/quotapacer-bridge.exe statusline --chain bm9kZQ",
      lastReceivedAt: 1_764_385_200,
    };
    let currentProfiles = [externalProfile];

    const claudeEnabledSettings: EditableSettings = {
      ...savedSettings,
      providers: savedSettings.providers.map((entry) =>
        entry.provider === "claude_code" ? { ...entry, enabled: true } : entry,
      ),
    };
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 1,
            settings: claudeEnabledSettings,
            launchAtLogin: false,
            providerDiscovery: defaultDiscovery,
          });
        }
        if (command === "get_claude_statusline_state") {
          return Promise.resolve(currentProfiles);
        }
        if (command === "connect_claude_statusline") {
          currentProfiles = [connectedProfile];
          return Promise.resolve(currentProfiles);
        }
        if (command === "disconnect_claude_statusline") {
          return Promise.reject("해제 실패 테스트");
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({
            sessionId: 2,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: defaultDiscovery,
          });
        }
        return Promise.resolve();
      },
    );
    await renderLoadedSettings();

    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    expect(within(claudeCard).getByText("외부 명령 있음")).toBeInTheDocument();
    expect(
      within(claudeCard).getByText(
        "node C:\\Users\\test\\.orca\\claude-statusline.js",
      ),
    ).toBeInTheDocument();

    // Clicking connect opens a confirmation dialog disclosing ~/.claude/settings.json & backup.
    fireEvent.click(
      within(claudeCard).getByRole("button", { name: "statusLine 연결" }),
    );
    const confirmDialog = screen.getByRole("alertdialog", {
      name: "Claude statusLine을 연결할까요?",
    });
    expect(confirmDialog).toHaveTextContent("~/.claude/settings.json");
    expect(confirmDialog).toHaveTextContent("백업");

    // Confirm executes immediately without touching the draft Save button.
    fireEvent.click(
      within(confirmDialog).getByRole("button", { name: "확인하고 실행" }),
    );
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("connect_claude_statusline", {
        settingsPath: externalProfile.settingsPath,
      }),
    );
    expect(await within(claudeCard).findByText("연결됨")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "저장" })).toBeDisabled();

    fireEvent.click(within(claudeCard).getByLabelText("Claude Code 사용"));
    expect(within(claudeCard).getByText(/서비스가 꺼져도/)).toBeInTheDocument();
    // Disconnect failure displays feedback inline.
    fireEvent.click(within(claudeCard).getByRole("button", { name: "해제" }));
    const disconnectDialog = screen.getByRole("alertdialog", {
      name: "statusLine 연결을 해제할까요?",
    });
    fireEvent.click(
      within(disconnectDialog).getByRole("button", { name: "해제" }),
    );
    expect(
      await within(claudeCard).findByText("해제 실패 테스트"),
    ).toBeInTheDocument();
  });

  it("Claude statusLine 차단·핑퐁 displaced·nested 안내를 표시한다", async () => {
    const profiles: StatusLineProfileView[] = [
      {
        profileId: "p1",
        settingsPath: "C:\\Users\\test\\.claude\\settings.json",
        configDir: "C:\\Users\\test\\.claude",
        status: "displaced",
        blockedReason: null,
        decodedOriginalCommand: "orig-cmd",
        currentCommand: "other-tool-cmd",
        pingPongDetected: true,
        lastReceivedAt: null,
      },
      {
        profileId: "p2",
        settingsPath: "C:\\Users\\test\\.claude-work\\settings.json",
        configDir: "C:\\Users\\test\\.claude-work",
        status: "blocked",
        blockedReason: "allowManagedHooksOnly",
        decodedOriginalCommand: null,
        currentCommand: null,
        pingPongDetected: false,
        lastReceivedAt: null,
      },
    ];
    const claudeEnabledSettings: EditableSettings = {
      ...savedSettings,
      providers: savedSettings.providers.map((entry) =>
        entry.provider === "claude_code" ? { ...entry, enabled: true } : entry,
      ),
    };
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "begin_settings_session") {
        return Promise.resolve({
          sessionId: 1,
          settings: claudeEnabledSettings,
          launchAtLogin: false,
          providerDiscovery: defaultDiscovery,
        });
      }
      if (command === "get_claude_statusline_state") {
        return Promise.resolve(profiles);
      }
      return Promise.resolve();
    });
    await renderLoadedSettings();

    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    expect(
      within(claudeCard).getByText(
        /24시간 이내에 다른 도구가 statusLine을 다시 변경/,
      ),
    ).toBeInTheDocument();
    expect(
      within(claudeCard).getByText(/allowManagedHooksOnly/),
    ).toBeInTheDocument();
    expect(
      within(claudeCard).getByRole("button", { name: "다시 연결" }),
    ).toBeInTheDocument();
  });

  it("설정 창을 연 상태에서 statusLine 수신 이벤트가 오면 마지막 수신 시각이 즉시 갱신된다", async () => {
    const initialProfile: StatusLineProfileView = {
      profileId: "c:/users/test/.claude/settings.json",
      settingsPath: "C:\\Users\\test\\.claude\\settings.json",
      configDir: "C:\\Users\\test\\.claude",
      status: "connected",
      blockedReason: null,
      decodedOriginalCommand:
        "node C:\\Users\\test\\.orca\\claude-statusline.js",
      currentCommand:
        "C:/Users/TEST/AppData/Local/QuotaPacer/bin/quotapacer-bridge.exe statusline --chain bm9kZQ",
      pingPongDetected: false,
      lastReceivedAt: null,
    };
    const receivedAt = 1_764_385_200;
    const updatedProfile: StatusLineProfileView = {
      ...initialProfile,
      lastReceivedAt: receivedAt,
    };

    const claudeEnabledSettings: EditableSettings = {
      ...savedSettings,
      providers: savedSettings.providers.map((entry) =>
        entry.provider === "claude_code" ? { ...entry, enabled: true } : entry,
      ),
    };
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "begin_settings_session") {
        return Promise.resolve({
          sessionId: 1,
          settings: claudeEnabledSettings,
          launchAtLogin: false,
          providerDiscovery: defaultDiscovery,
        });
      }
      if (command === "get_claude_statusline_state") {
        return Promise.resolve([initialProfile]);
      }
      return Promise.resolve();
    });

    await renderLoadedSettings();

    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    expect(
      within(claudeCard).getByText("마지막 수신: 수신 기록 없음"),
    ).toBeInTheDocument();

    expect(within(claudeCard).getByText(/첫 수신 대기/)).toBeInTheDocument();
    expect(within(claudeCard).getByText(/확인 즉시 적용/)).toBeInTheDocument();
    mocks.listeners.get("statusline://updated")?.({
      payload: [updatedProfile],
    });

    const expectedTimestamp = new Intl.DateTimeFormat("ko-KR", {
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    }).format(new Date(receivedAt * 1_000));

    expect(
      await within(claudeCard).findByText(`마지막 수신: ${expectedTimestamp}`),
    ).toBeInTheDocument();
    expect(
      within(claudeCard).queryByText(/첫 수신 대기/),
    ).not.toBeInTheDocument();
    expect(
      within(claudeCard).queryByText("마지막 수신: 수신 기록 없음"),
    ).not.toBeInTheDocument();
  });

  it("statusLine IPC 보안 검증 실패 시 한국어·영어 안내 문구를 표시한다", async () => {
    const profileWithIpcIssue: StatusLineProfileView = {
      profileId: "p-ipc",
      settingsPath: "/home/test/.claude/settings.json",
      configDir: "/home/test/.claude",
      status: "connected",
      blockedReason: null,
      decodedOriginalCommand: "node status.js",
      currentCommand:
        "/home/test/.local/share/QuotaPacer/bin/quotapacer-bridge statusline --chain bm9kZQ",
      pingPongDetected: false,
      lastReceivedAt: null,
      ipcIssue: "socketDirWrongOwner",
    };

    const claudeEnabledSettings: EditableSettings = {
      ...savedSettings,
      providers: savedSettings.providers.map((entry) =>
        entry.provider === "claude_code" ? { ...entry, enabled: true } : entry,
      ),
    };
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "begin_settings_session") {
        return Promise.resolve({
          sessionId: 1,
          settings: claudeEnabledSettings,
          launchAtLogin: false,
          providerDiscovery: defaultDiscovery,
        });
      }
      if (command === "get_claude_statusline_state") {
        return Promise.resolve([profileWithIpcIssue]);
      }
      return Promise.resolve();
    });

    await renderLoadedSettings();

    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    expect(
      within(claudeCard).getByText(
        /소유자가 현재 사용자와 달라 보안을 위해 실시간 수신을 비활성화/,
      ),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("combobox", { name: "표시 언어" }));
    fireEvent.click(screen.getByRole("option", { name: "English" }));
    expect(
      within(claudeCard).getByText(
        /socket directory is not owned by the current user/,
      ),
    ).toBeInTheDocument();
  });

  it("Antigravity 모델 그룹 숨김을 초안·저장 흐름으로 처리하고 마지막 1개는 보호한다", async () => {
    const agyEnabledSettings: EditableSettings = {
      ...savedSettings,
      providers: savedSettings.providers.map((entry) =>
        entry.provider === "antigravity" ? { ...entry, enabled: true } : entry,
      ),
    };
    const discoveryWithScopes: ProviderDiscoveryInfo[] = [
      defaultDiscovery[0],
      defaultDiscovery[1],
      {
        ...defaultDiscovery[2],
        detected: true,
        compatible: true,
        connection: "ready",
        availableScopes: ["Claude and GPT models", "Gemini Models"],
        hasBaseWindows: false,
      },
    ];
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 1,
            settings: agyEnabledSettings,
            launchAtLogin: false,
            providerDiscovery: discoveryWithScopes,
          });
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({
            sessionId: 2,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: discoveryWithScopes,
          });
        }
        return Promise.resolve();
      },
    );

    await renderLoadedSettings();

    // Codex without extra scopes does not render the model visibility section.
    const codexCard = screen
      .getByRole("heading", { name: "Codex" })
      .closest(".provider-card") as HTMLElement;
    expect(
      within(codexCard).queryByText("표시할 모델"),
    ).not.toBeInTheDocument();

    const agyCard = screen
      .getByRole("heading", { name: "Antigravity" })
      .closest(".provider-card") as HTMLElement;
    const claudeGpt = within(agyCard).getByLabelText(
      "Antigravity Claude & GPT 표시",
    );
    const gemini = within(agyCard).getByLabelText("Antigravity Gemini 표시");
    expect(claudeGpt).toBeChecked();
    expect(gemini).toBeChecked();
    expect(gemini).toBeEnabled();

    // Unchecking Claude & GPT locks Gemini as the last remaining model group.
    fireEvent.click(claudeGpt);
    expect(claudeGpt).not.toBeChecked();
    expect(gemini).toBeDisabled();
    expect(screen.getByRole("button", { name: "저장" })).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: expect.objectContaining({
          providers: expect.arrayContaining([
            expect.objectContaining({
              provider: "antigravity",
              hiddenScopes: ["Claude and GPT models"],
            }),
          ]),
        }),
        launchAtLogin: false,
      }),
    );
  });

  it("기본 계정 창이 있는 서비스는 단일 모델도 숨길 수 있고, 미관측 숨김 항목은 복원할 수 있다", async () => {
    const withSavedHidden: EditableSettings = {
      ...savedSettings,
      providers: savedSettings.providers.map((entry) =>
        entry.provider === "claude_code"
          ? { ...entry, enabled: true, oauthConsent: true }
          : entry.provider === "antigravity"
            ? {
                ...entry,
                enabled: true,
                hiddenScopes: ["Claude and GPT models"],
              }
            : entry,
      ),
    };
    const discovery: ProviderDiscoveryInfo[] = [
      defaultDiscovery[0],
      {
        ...defaultDiscovery[1],
        detected: true,
        compatible: true,
        connection: "ready",
        availableScopes: ["Sonnet"],
        hasBaseWindows: true,
      },
      {
        ...defaultDiscovery[2],
        availableScopes: [],
        hasBaseWindows: false,
      },
    ];
    mocks.invoke.mockImplementation(
      (command: string, args?: Record<string, unknown>) => {
        if (command === "begin_settings_session") {
          return Promise.resolve({
            sessionId: 1,
            settings: withSavedHidden,
            launchAtLogin: false,
            providerDiscovery: discovery,
          });
        }
        if (command === "save_editable_settings") {
          return Promise.resolve({
            sessionId: 2,
            settings: args?.settings,
            launchAtLogin: args?.launchAtLogin,
            providerDiscovery: discovery,
          });
        }
        return Promise.resolve();
      },
    );

    await renderLoadedSettings();

    // Claude Code has base windows, so even 1 observed model ("Sonnet") can be hidden.
    const claudeCard = screen
      .getByRole("heading", { name: "Claude Code" })
      .closest(".provider-card") as HTMLElement;
    const sonnet = within(claudeCard).getByLabelText("Claude Code Sonnet 표시");
    expect(sonnet).toBeChecked();
    expect(sonnet).toBeEnabled();
    fireEvent.click(sonnet);
    expect(sonnet).not.toBeChecked();

    // Antigravity is currently unobserved, but previously saved hidden scope is shown for unhiding.
    const agyCard = screen
      .getByRole("heading", { name: "Antigravity" })
      .closest(".provider-card") as HTMLElement;
    const agyHidden = within(agyCard).getByLabelText(
      "Antigravity Claude & GPT 표시",
    );
    expect(agyHidden).not.toBeChecked();
    expect(within(agyCard).getByText("미관측")).toBeInTheDocument();
    fireEvent.click(agyHidden);
    expect(agyHidden).toBeChecked();

    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("save_editable_settings", {
        sessionId: 1,
        settings: expect.objectContaining({
          providers: expect.arrayContaining([
            expect.objectContaining({
              provider: "claude_code",
              hiddenScopes: ["Sonnet"],
            }),
            expect.objectContaining({
              provider: "antigravity",
              hiddenScopes: [],
            }),
          ]),
        }),
        launchAtLogin: false,
      }),
    );
  });
});
