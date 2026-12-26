import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PaceViewState, UsageViewState } from "./types";
import {
  MAIN_PACE,
  mainView,
  SESSION_PACE,
  SESSION_VIEW,
} from "./previewFixtures";
import LanePopoverApp from "./LanePopoverApp";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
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

function mockPopover(
  request: { requestId: number; windowId: string } | null,
  usage: UsageViewState = mainView(),
  pace: PaceViewState = MAIN_PACE,
) {
  mocks.invoke.mockImplementation((command: string) => {
    switch (command) {
      case "get_language":
        return Promise.resolve("ko");
      case "get_usage_view":
        return Promise.resolve(usage);
      case "get_pace_state":
        return Promise.resolve(pace);
      case "get_lane_popover_request":
        return Promise.resolve(request);
      default:
        return Promise.resolve();
    }
  });
}

function emit(name: string, payload: unknown) {
  act(() => mocks.listeners.get(name)?.({ payload }));
}

async function renderPopover(
  request: { requestId: number; windowId: string } | null,
  usage?: UsageViewState,
  pace?: PaceViewState,
) {
  mockPopover(request, usage, pace);
  const view = render(<LanePopoverApp />);
  if (request) {
    await waitFor(() =>
      expect(view.container.querySelector(".lane-drawer")).not.toBeNull(),
    );
  }
  return view;
}

function drawer(container: HTMLElement) {
  return container.querySelector(".lane-drawer") as HTMLElement;
}

describe("Large 레인 팝오버 창", () => {
  beforeEach(() => {
    mocks.listeners.clear();
    mocks.invoke.mockReset();
  });

  it("마운트 때 받은 요청의 서랍을 그리고 고정 높이로 ready를 보고한다", async () => {
    const { container } = await renderPopover({
      requestId: 3,
      windowId: "claude_code/seven_day",
    });
    expect(drawer(container)).toHaveStyle({ height: "322px" });
    expect(
      screen.getByRole("region", { name: "Claude Code 주간 자세히" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("lane_popover_ready", {
        requestId: 3,
        height: 322,
      }),
    );
  });

  it("다른 레인 요청은 닫지 않고 내용과 높이만 바꿔 다시 보고한다", async () => {
    const { container } = await renderPopover({
      requestId: 1,
      windowId: "codex/codex:primary",
    });
    expect(drawer(container)).toHaveStyle({ height: "174px" });
    for (const [requestId, windowId, height] of [
      [2, "codex/codex:secondary", 270],
      [3, "claude_code/five_hour", 226],
      [4, "claude_code/seven_day", 322],
    ] as const) {
      emit("ui://lane-popover-show", { requestId, windowId });
      expect(drawer(container)).toHaveStyle({ height: `${height}px` });
      await waitFor(() =>
        expect(mocks.invoke).toHaveBeenCalledWith("lane_popover_ready", {
          requestId,
          height,
        }),
      );
    }
    expect(container.querySelectorAll(".lane-drawer")).toHaveLength(1);
  });

  it("위험 서랍은 현재·소진 예상·리셋 상자를, 정상 서랍은 타임라인을 보여준다", async () => {
    const { container } = await renderPopover({
      requestId: 1,
      windowId: "codex/codex:secondary",
    });
    const weekly = drawer(container);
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
    ).toEqual(["현재 계획 편차", "현재 구간 여유", "리셋 때 예상"]);

    emit("ui://lane-popover-show", {
      requestId: 2,
      windowId: "claude_code/five_hour",
    });
    const risky = drawer(container);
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

  it("ⓘ 범례는 네이티브 title 대신 높이를 바꾸지 않는 인라인 말풍선으로 연다", async () => {
    const { container } = await renderPopover({
      requestId: 1,
      windowId: "codex/codex:primary",
    });
    const footer = container.querySelector(".drawer-footer") as HTMLElement;
    expect(footer).toHaveTextContent("14시 20분 기준");
    const legend = within(footer).getByRole("button", {
      name: "게이지 읽는 법",
    });
    expect(legend).not.toHaveAttribute("title");
    const bubble = document.getElementById(
      legend.getAttribute("aria-describedby") ?? "",
    ) as HTMLElement;
    expect(bubble).toHaveAttribute("role", "tooltip");
    expect(bubble).toHaveTextContent("주황: 계획보다 당겨 쓴 폭");
    expect(bubble).not.toBeVisible();

    fireEvent.pointerEnter(legend);
    expect(bubble).toBeVisible();
    fireEvent.pointerLeave(legend);
    expect(bubble).not.toBeVisible();
    fireEvent.click(legend);
    expect(legend).toHaveAttribute("aria-expanded", "true");
    expect(bubble).toBeVisible();
    // Drawn over the blocks: the drawer keeps its fixed height.
    expect(drawer(container)).toHaveStyle({ height: "174px" });
    fireEvent.click(legend);
    expect(bubble).not.toBeVisible();
  });

  it("주간 서랍만 주간 계획 설정 링크를 두고 누르면 설정을 연다", async () => {
    const { container } = await renderPopover({
      requestId: 1,
      windowId: "codex/codex:primary",
    });
    expect(
      screen.queryByRole("button", { name: "주간 계획 설정 ↗" }),
    ).not.toBeInTheDocument();
    emit("ui://lane-popover-show", {
      requestId: 2,
      windowId: "codex/codex:secondary",
    });
    fireEvent.click(screen.getByRole("button", { name: "주간 계획 설정 ↗" }));
    // Rust closes the popover as the settings window takes focus.
    expect(mocks.invoke).toHaveBeenCalledWith("show_pace_settings", {
      section: "weekly-plan",
    });
    expect(drawer(container)).not.toBeNull();
  });

  it("세션 보고값 서랍은 같은 높이를 유지하고 값만 muted로 둔다", async () => {
    const { container } = await renderPopover(
      { requestId: 1, windowId: "claude_code/seven_day" },
      SESSION_VIEW,
      SESSION_PACE,
    );
    expect(drawer(container)).toHaveStyle({ height: "270px" });
    expect(
      drawer(container).querySelectorAll(".drawer-stat.tone-muted"),
    ).toHaveLength(3);
    expect(container.querySelector(".drawer-badge")).toHaveAttribute(
      "title",
      expect.stringContaining("상태줄"),
    );
  });

  it("팝오버 창의 Esc와 사라진 레인은 close_lane_popover로 닫는다", async () => {
    await renderPopover({ requestId: 1, windowId: "codex/codex:primary" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(mocks.invoke).toHaveBeenCalledWith("close_lane_popover");

    mocks.invoke.mockClear();
    const withoutCodex = mainView();
    emit("usage://view-changed", {
      ...withoutCodex,
      providers: withoutCodex.providers.filter(
        (provider) => provider.provider !== "codex",
      ),
    });
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("close_lane_popover"),
    );
  });

  it("ui://lane-popover-clear를 받으면 숨김 중 이전 레인 잔상이 남지 않도록 내용을 비운다", async () => {
    const { container } = await renderPopover({
      requestId: 1,
      windowId: "codex/codex:primary",
    });
    expect(drawer(container)).not.toBeNull();
    emit("ui://lane-popover-clear", undefined);
    expect(drawer(container)).toBeNull();
  });
});
