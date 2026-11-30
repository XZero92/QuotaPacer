import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { MAIN_PACE, mainView } from "./previewFixtures";
import PaceDetailApp from "./PaceDetailApp";
import PreviewShowcase from "./PreviewShowcase";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  setTitle: vi.fn(),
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
  getCurrentWindow: () => ({ setTitle: mocks.setTitle }),
}));

describe("페이스 상세 창", () => {
  beforeEach(() => {
    mocks.listeners.clear();
    mocks.setTitle.mockReset();
    mocks.setTitle.mockResolvedValue(undefined);
    mocks.invoke.mockReset();
    mocks.invoke.mockImplementation((command: string) => {
      if (command === "get_usage_view") return Promise.resolve(mainView());
      if (command === "get_pace_state") return Promise.resolve(MAIN_PACE);
      if (command === "get_language") return Promise.resolve("ko");
      return Promise.resolve();
    });
  });

  it("provider별 창 카드에 주간 배분·구간·예측 근거를 보여주고 설정을 연다", async () => {
    const { container } = render(<PaceDetailApp />);

    expect(
      await screen.findByRole("heading", { name: "Claude Code" }),
    ).toBeInTheDocument();
    expect(container.querySelectorAll(".detail-provider")).toHaveLength(3);
    expect(screen.getAllByText("요일별 주간 배분").length).toBeGreaterThan(0);
    expect(
      screen.getAllByText("현재 구간 수 21:00 – 목 21:00").length,
    ).toBeGreaterThan(0);
    expect(screen.getAllByText("예측 근거와 타임라인").length).toBeGreaterThan(
      0,
    );
    expect(screen.getByText(/Claude & GPT 모델 · 미사용/)).toBeInTheDocument();

    const claudeWeekly = screen
      .getAllByRole("heading", { name: "주간" })
      .map((heading) => heading.closest("article") as HTMLElement)
      .find((card) => card.classList.contains("status-exhaustionRisk"))!;
    expect(within(claudeWeekly).getByText("소진 예상")).toBeInTheDocument();
    expect(
      within(claudeWeekly).getByText("현재 구간 초과"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "페이스 설정 열기" }));
    expect(mocks.invoke).toHaveBeenCalledWith("show_pace_settings");
  });

  it("서비스 필터 탭으로 provider를 좁히고 탭마다 공식 아이콘을 둔다", async () => {
    const { container } = render(<PaceDetailApp />);
    const filter = await screen.findByRole("navigation", {
      name: "서비스 필터",
    });
    const all = within(filter).getByRole("button", { name: "전체" });
    expect(all).toHaveAttribute("aria-pressed", "true");
    const claudeTab = within(filter).getByRole("button", {
      name: "Claude Code",
    });
    expect(
      claudeTab.querySelector("svg.provider-icon[aria-hidden='true']"),
    ).toHaveAttribute("data-provider", "claude_code");

    fireEvent.click(claudeTab);
    expect(claudeTab).toHaveAttribute("aria-pressed", "true");
    expect(container.querySelectorAll(".detail-provider")).toHaveLength(1);
    expect(
      screen.queryByRole("heading", { name: "Codex" }),
    ).not.toBeInTheDocument();

    fireEvent.click(all);
    expect(container.querySelectorAll(".detail-provider")).toHaveLength(3);
  });

  it("소진 위험 카드는 현재 → 소진 예상 → 리셋을 강조 박스로 묶고 근거 타일은 항상 3열이다", async () => {
    const { container } = render(<PaceDetailApp />);
    await screen.findByRole("heading", { name: "Claude Code" });
    const boxes = [...container.querySelectorAll(".timeline-risk")];
    // Claude 5h and Claude weekly are both forecast to run out before reset.
    expect(boxes).toHaveLength(2);
    const weekly = boxes.find((box) =>
      box.textContent?.includes("금 11:00"),
    ) as HTMLElement;
    const milestones = within(weekly).getByRole("list", {
      name: "현재, 소진 예상, 리셋 시각",
    });
    expect(
      [...milestones.querySelectorAll("li strong")].map(
        (node) => node.textContent,
      ),
    ).toEqual(["목 14:20", "금 11:00", "토 21:00"]);
    expect(weekly).toHaveTextContent("리셋보다 1일 10시간 일찍");
    for (const stats of container.querySelectorAll(".detail-stats")) {
      expect(stats.querySelectorAll(".detail-stat")).toHaveLength(3);
    }
  });

  it("실시간 언어·사용량 이벤트를 반영하고 창 제목을 바꾼다", async () => {
    render(<PaceDetailApp />);
    await screen.findByRole("heading", { name: "페이스 상세" });
    act(() =>
      mocks.listeners.get("ui://language-changed")?.({ payload: "en" }),
    );
    expect(
      await screen.findByRole("heading", { name: "Pace details" }),
    ).toBeInTheDocument();
    expect(mocks.setTitle).toHaveBeenLastCalledWith("QuotaPacer pace details");
    expect(
      screen.getAllByText("Weekly allocation by day").length,
    ).toBeGreaterThan(0);

    act(() =>
      mocks.listeners.get("usage://view-changed")?.({
        payload: mainView(["codex"]),
      }),
    );
    // The detail window lists every enabled provider regardless of the overlay display set.
    expect(
      screen.getByRole("heading", { name: "Antigravity" }),
    ).toBeInTheDocument();
  });
});

describe("브라우저 프리뷰", () => {
  it("showcase는 Tauri 없이 모든 모드와 상세 창 프레임을 렌더한다", () => {
    const { container } = render(<PreviewShowcase mode="showcase" />);
    expect(
      container.querySelectorAll(".preview-frame").length,
    ).toBeGreaterThanOrEqual(30);
    expect(container.querySelectorAll(".pace-detail")).toHaveLength(2);
    expect(
      container.querySelectorAll(".small-card.is-multi").length,
    ).toBeGreaterThan(0);
    expect(container.querySelectorAll(".pace-board").length).toBeGreaterThan(0);
  });

  it("chips are interactive in the showcase", () => {
    const { container } = render(<PreviewShowcase mode="showcase" />);
    const firstBoard = container.querySelector(".pace-board") as HTMLElement;
    const before = firstBoard.querySelectorAll(".board-block").length;
    fireEvent.click(
      within(firstBoard).getByRole("button", { name: "Antigravity · 표시 중" }),
    );
    expect(firstBoard.querySelectorAll(".board-block").length).toBe(before - 1);
  });
});
