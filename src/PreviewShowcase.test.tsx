import { fireEvent, render, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import PreviewShowcase from "./PreviewShowcase";

describe("브라우저 프리뷰", () => {
  it("showcase는 Tauri 없이 모든 모드와 메인 위에 겹친 레인 팝오버 프레임을 렌더한다", () => {
    const { container } = render(<PreviewShowcase />);
    expect(
      container.querySelectorAll(".preview-frame").length,
    ).toBeGreaterThanOrEqual(30);
    expect(
      container.querySelectorAll(".small-card.is-multi").length,
    ).toBeGreaterThan(0);
    expect(container.querySelectorAll(".pace-board").length).toBeGreaterThan(0);
    const drawers = [
      ...container.querySelectorAll<HTMLElement>(".lane-drawer"),
    ];
    expect(drawers).toHaveLength(11);
    // Four fixed heights: 5h 174 / 5h run-out 226 / 7d 270 / 7d run-out 322.
    expect(drawers.map((drawer) => drawer.style.height)).toEqual([
      "174px",
      "226px",
      "270px",
      "322px",
      "322px",
      "322px",
      "270px",
      "174px",
      "226px",
      "270px",
      "322px",
    ]);
    expect(container.querySelectorAll(".drawer-risk")).toHaveLength(6);
    expect(container.querySelectorAll(".drawer-allocation")).toHaveLength(7);
    // Every drawer is a popover drawn over its overlay, never inside it, and
    // the overlay keeps its own Large height.
    for (const drawer of drawers) {
      expect(drawer.closest(".preview-popover")).not.toBeNull();
      expect(drawer.closest(".overlay")).toBeNull();
    }
    expect(
      container.querySelectorAll(".preview-stage .board-lane.is-peek-open"),
    ).toHaveLength(11);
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
