import { fireEvent, render, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import PreviewShowcase from "./PreviewShowcase";

describe("브라우저 프리뷰", () => {
  it("showcase는 Tauri 없이 모든 모드와 퀵 피크 프레임을 렌더한다", () => {
    const { container } = render(<PreviewShowcase />);
    expect(
      container.querySelectorAll(".preview-frame").length,
    ).toBeGreaterThanOrEqual(30);
    expect(
      container.querySelectorAll(".small-card.is-multi").length,
    ).toBeGreaterThan(0);
    expect(container.querySelectorAll(".pace-board").length).toBeGreaterThan(0);
    expect(container.querySelectorAll(".lane-peek")).toHaveLength(6);
    // 7d lanes with a weekly plan show the allocation; 5h lanes the timeline.
    expect(container.querySelectorAll(".peek-allocation").length).toBe(4);
    expect(container.querySelectorAll(".peek-timeline").length).toBe(2);
  });

  it("chips are interactive in the showcase", () => {
    const { container } = render(<PreviewShowcase />);
    const firstBoard = container.querySelector(".pace-board") as HTMLElement;
    const before = firstBoard.querySelectorAll(".board-block").length;
    fireEvent.click(
      within(firstBoard).getByRole("button", { name: "Antigravity · 표시 중" }),
    );
    expect(firstBoard.querySelectorAll(".board-block").length).toBe(before - 1);
  });
});
