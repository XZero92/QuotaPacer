import { fireEvent, render, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import PreviewShowcase from "./PreviewShowcase";

describe("브라우저 프리뷰", () => {
  it("showcase는 Tauri 없이 모든 모드와 레인 서랍 프레임을 렌더한다", () => {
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
    expect(drawers).toHaveLength(10);
    // Four fixed heights: 5h 174 / 5h run-out 226 / 7d 270 / 7d run-out 322.
    expect(drawers.map((drawer) => drawer.style.height)).toEqual([
      "174px",
      "226px",
      "270px",
      "322px",
      "322px",
      "270px",
      "174px",
      "226px",
      "270px",
      "322px",
    ]);
    expect(container.querySelectorAll(".drawer-risk")).toHaveLength(5);
    expect(container.querySelectorAll(".drawer-allocation")).toHaveLength(6);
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
