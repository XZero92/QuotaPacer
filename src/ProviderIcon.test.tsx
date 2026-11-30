import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { hasProviderIcon, ProviderIcon } from "./ProviderIcon";
import type { ProviderId } from "./types";

describe("ProviderIcon", () => {
  it.each([
    ["codex", "0 0 24 24", null, "M13.798 23.976a5.7"],
    ["claude_code", "0 0 24 24", "evenodd", "M4.709 15.955l4.72"],
    ["antigravity", "13.74 14.95 84 84", null, "M89.6992 93.695C94.3659"],
  ] as const)(
    "%s는 단색 currentColor 장식 SVG로 원본 path를 그대로 그린다",
    (provider, viewBox, fillRule, pathStart) => {
      const { container } = render(
        <ProviderIcon provider={provider} size={14} />,
      );
      const svg = container.querySelector("svg") as SVGElement;
      expect(svg).toHaveAttribute("aria-hidden", "true");
      expect(svg).toHaveAttribute("focusable", "false");
      expect(svg).toHaveAttribute("fill", "currentColor");
      expect(svg).toHaveAttribute("width", "14");
      expect(svg).toHaveAttribute("viewBox", viewBox);
      if (fillRule) expect(svg).toHaveAttribute("fill-rule", fillRule);
      else expect(svg).not.toHaveAttribute("fill-rule");
      expect(svg.querySelector("path")?.getAttribute("d")).toMatch(
        new RegExp(`^${pathStart.replace(/\./g, "\\.")}`),
      );
      // No brand tint anywhere: colour always comes from the surrounding text token.
      expect(svg.innerHTML).not.toMatch(/fill="#|stroke=/);
      expect(hasProviderIcon(provider)).toBe(true);
    },
  );

  it("모르는 provider는 약어 텍스트로 대체한다", () => {
    const unknown = "future_provider" as ProviderId;
    const { container } = render(<ProviderIcon provider={unknown} />);
    expect(container.querySelector("svg")).toBeNull();
    const fallback = container.querySelector(".provider-icon.is-fallback");
    expect(fallback).toHaveAttribute("aria-hidden", "true");
    expect(fallback).toHaveTextContent("FU");
    expect(hasProviderIcon(unknown)).toBe(false);
  });
});
