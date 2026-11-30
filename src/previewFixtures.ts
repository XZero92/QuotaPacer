/**
 * Realistic multi-provider fixtures for the browser preview. Times are anchored to a
 * fixed local "now" (Thu 14:20) so the showcase renders identically on every run.
 * Pace numbers follow the Rust engine's rules (default 14.3%/day weekly plan,
 * reset-aligned 21:00 segments).
 */
import { makeUsageView } from "./layoutProjection";
import type {
  PacePlanBreakdownView,
  PaceViewState,
  PaceWindowView,
  ProviderId,
  ProviderUsageState,
  UsageViewState,
  UsageWindow,
} from "./types";

const at = (day: number, hour: number, minute = 0) =>
  Math.floor(new Date(2026, 10, day, hour, minute).getTime() / 1000);

export const NOW = at(26, 14, 20); // Thu Nov 26, 14:20
const WEEK_RESET = at(28, 21); // Sat 21:00
const WEEK_START = WEEK_RESET - 7 * 86_400;
const DAY = 86_400;
const ALLOCATIONS = [14.3, 14.3, 14.3, 14.3, 14.3, 14.3, 14.2];

function weeklyBreakdown(): PacePlanBreakdownView {
  let cumulative = 0;
  const segments = ALLOCATIONS.map((allocation, index) => {
    cumulative = Math.min(100, cumulative + allocation);
    return {
      startsAt: WEEK_START + index * DAY,
      endsAt: WEEK_START + (index + 1) * DAY,
      allocationPercent: allocation,
      cumulativePercent: Math.round(cumulative * 10) / 10,
    };
  });
  return {
    kind: "weekly",
    currentSegmentIndex: Math.floor((NOW - WEEK_START) / DAY),
    segments,
  };
}

const BREAKDOWN = weeklyBreakdown();
const SEGMENT = BREAKDOWN.segments[BREAKDOWN.currentSegmentIndex];
const PLANNED_NOW =
  SEGMENT.cumulativePercent -
  SEGMENT.allocationPercent +
  SEGMENT.allocationPercent * ((NOW - SEGMENT.startsAt) / DAY);

function win(
  provider: ProviderId,
  localId: string,
  remaining: number,
  overrides: Partial<UsageWindow> = {},
): UsageWindow {
  return {
    id: `${provider}/${localId}`,
    provider,
    scope: "account",
    scopeLabel: null,
    role: "regular",
    usedPercent: 100 - remaining,
    remainingPercent: remaining,
    windowDurationMins: 10_080,
    resetsAt: WEEK_RESET,
    freshness: "confirmed",
    observedAt: NOW,
    ...overrides,
  };
}

function weeklyPace(
  window: UsageWindow,
  options: {
    confidence?: PaceWindowView["forecastConfidence"];
    basis?: PaceWindowView["forecastBasis"];
    projectedEnd: number | null;
    exhaustionAt?: number | null;
    observedSeconds?: number;
  },
): PaceWindowView {
  const used = window.usedPercent ?? 0;
  const delta = used - PLANNED_NOW;
  const exhaustionAt = options.exhaustionAt ?? null;
  const confidence = options.confidence ?? "confirmed";
  const risk = exhaustionAt !== null && exhaustionAt < WEEK_RESET;
  return {
    windowId: window.id,
    forecastBasis: options.basis ?? "recent",
    forecastConfidence: confidence,
    observedSeconds: options.observedSeconds ?? 6 * 3600,
    recentUsedPercentPoints: null,
    projectedExhaustionAt: exhaustionAt,
    projectedEndPercent: options.projectedEnd,
    plannedUsedPercent: PLANNED_NOW,
    planDeltaPercentPoints: delta,
    planBreakdown: BREAKDOWN,
    projectedRemainingAtReset: risk
      ? 0
      : options.projectedEnd === null
        ? null
        : Math.max(0, Math.min(100 - used, 100 - options.projectedEnd)),
    currentSegmentRemainingPercent: SEGMENT.cumulativePercent - used,
    currentSegmentEndsAt: SEGMENT.endsAt,
    status: risk ? "exhaustionRisk" : delta > 1 ? "planExceeded" : "safe",
  };
}

function shortPace(
  window: UsageWindow,
  options: {
    confidence: PaceWindowView["forecastConfidence"];
    projectedEnd?: number | null;
    exhaustionAt?: number | null;
    observedSeconds?: number;
    recent?: number | null;
  },
): PaceWindowView {
  const used = window.usedPercent ?? 0;
  const exhaustionAt = options.exhaustionAt ?? null;
  const risk =
    exhaustionAt !== null &&
    window.resetsAt !== null &&
    exhaustionAt < window.resetsAt &&
    options.confidence === "confirmed";
  const projectedEnd = options.projectedEnd ?? null;
  return {
    windowId: window.id,
    forecastBasis:
      options.confidence === "collecting" ? "unavailable" : "recent",
    forecastConfidence: options.confidence,
    observedSeconds: options.observedSeconds ?? 1_800,
    recentUsedPercentPoints: options.recent ?? null,
    projectedExhaustionAt: exhaustionAt,
    projectedEndPercent: projectedEnd,
    plannedUsedPercent: null,
    planDeltaPercentPoints: null,
    planBreakdown: null,
    projectedRemainingAtReset:
      exhaustionAt !== null
        ? 0
        : projectedEnd === null
          ? null
          : Math.max(0, Math.min(100 - used, 100 - projectedEnd)),
    currentSegmentRemainingPercent: null,
    currentSegmentEndsAt: null,
    status: risk
      ? "exhaustionRisk"
      : options.confidence === "confirmed"
        ? "safe"
        : "unavailable",
  };
}

function provider(
  id: ProviderId,
  windows: UsageWindow[],
  overrides: Partial<ProviderUsageState> = {},
): ProviderUsageState {
  return {
    provider: id,
    enabled: true,
    connection: "ready",
    windows,
    fallbackActive: false,
    extraUsage: null,
    featuredWindowId: windows[0]?.id ?? null,
    lastSuccessfulAt: NOW,
    issueCode: null,
    errorMessage: null,
    ...overrides,
  };
}

/* ---------------------------------------------------------------- */
/* Main scenario: three providers                                    */
/* ---------------------------------------------------------------- */

const codex5h = win("codex", "codex:primary", 70, {
  windowDurationMins: 300,
  resetsAt: NOW + 2 * 3600 + 10 * 60,
});
const codexWeekly = win("codex", "codex:secondary", 41);
const codexReserve = win("codex", "gpt-reserve:primary", 90, {
  role: "fallbackReserve",
  scopeLabel: "gpt-reserve",
});

const claude5h = win("claude_code", "five_hour", 18, {
  windowDurationMins: 300,
  resetsAt: NOW + 3 * 3600 + 5 * 60,
});
const claudeWeekly = win("claude_code", "seven_day", 24.8);
const claudeOpus = win("claude_code", "seven_day_opus", 62, {
  scope: "model",
  scopeLabel: "Opus",
});

const agyGemini5h = win("antigravity", "gemini-5h", 78, {
  scope: "modelGroup",
  scopeLabel: "Gemini Models",
  windowDurationMins: 300,
  resetsAt: NOW + 4 * 3600 + 40 * 60,
});
const agyGeminiWeekly = win("antigravity", "gemini-weekly", 64, {
  scope: "modelGroup",
  scopeLabel: "Gemini Models",
});
const agy3p5h = win("antigravity", "3p-5h", 100, {
  scope: "modelGroup",
  scopeLabel: "Claude and GPT models",
  windowDurationMins: 300,
  resetsAt: null,
});
const agy3pWeekly = win("antigravity", "3p-weekly", 100, {
  scope: "modelGroup",
  scopeLabel: "Claude and GPT models",
  resetsAt: null,
});

export const MAIN_PROVIDERS: ProviderUsageState[] = [
  provider("codex", [codex5h, codexWeekly, codexReserve]),
  provider("claude_code", [claude5h, claudeWeekly, claudeOpus], {
    extraUsage: "active",
  }),
  provider(
    "antigravity",
    [agyGemini5h, agyGeminiWeekly, agy3p5h, agy3pWeekly],
    {
      lastSuccessfulAt: NOW - 60,
    },
  ),
];

export const MAIN_PACE: PaceViewState = {
  windows: [
    shortPace(codex5h, {
      confidence: "confirmed",
      projectedEnd: 58,
      recent: 6,
    }),
    weeklyPace(codexWeekly, { projectedEnd: 87.5 }),
    shortPace(claude5h, {
      confidence: "confirmed",
      projectedEnd: 160,
      exhaustionAt: NOW + 41 * 60,
      recent: 9,
    }),
    weeklyPace(claudeWeekly, {
      projectedEnd: 131,
      exhaustionAt: at(27, 11),
    }),
    weeklyPace(claudeOpus, { projectedEnd: 61, basis: "periodAverage" }),
    shortPace(agyGemini5h, { confidence: "collecting", observedSeconds: 240 }),
    weeklyPace(agyGeminiWeekly, {
      confidence: "provisional",
      basis: "periodAverage",
      projectedEnd: 52,
    }),
  ],
  updatedAtByProvider: { codex: NOW, claude_code: NOW, antigravity: NOW - 60 },
};

export function mainView(
  displayProviders: ProviderId[] = ["codex", "claude_code", "antigravity"],
): UsageViewState {
  return makeUsageView(MAIN_PROVIDERS, displayProviders);
}

/* ---------------------------------------------------------------- */
/* Edge cases                                                        */
/* ---------------------------------------------------------------- */

export const STALE_VIEW = makeUsageView(
  [
    provider(
      "codex",
      [
        { ...codexWeekly, freshness: "stale" },
        { ...codex5h, freshness: "stale" },
      ],
      {
        connection: "stale",
        // Relative to the real clock: the stale badge measures age against Date.now().
        lastSuccessfulAt: Math.floor(Date.now() / 1000) - 17 * 60,
        issueCode: "processExited",
      },
    ),
  ],
  ["codex"],
);

export const CONSENT_VIEW = makeUsageView(
  [
    provider("claude_code", [], {
      connection: "consent_required",
      issueCode: "oauthConsentRequired",
      lastSuccessfulAt: null,
    }),
  ],
  ["claude_code"],
);

export const CLI_MISSING_VIEW = makeUsageView(
  [
    provider("codex", [], {
      connection: "cli_missing",
      issueCode: "cliNotFound",
      lastSuccessfulAt: null,
    }),
  ],
  ["codex"],
);

const session5h = {
  ...claude5h,
  remainingPercent: 46,
  usedPercent: 54,
  freshness: "sessionReported" as const,
};
const sessionWeekly = {
  ...claudeWeekly,
  remainingPercent: 58,
  usedPercent: 42,
  freshness: "sessionReported" as const,
};
export const SESSION_VIEW = makeUsageView(
  [
    provider("claude_code", [session5h, sessionWeekly], {
      issueCode: "oauthConsentRequired",
    }),
  ],
  ["claude_code"],
);
export const SESSION_PACE: PaceViewState = {
  windows: [
    {
      ...shortPace(session5h, { confidence: "unavailable" }),
      forecastBasis: "unavailable",
    },
    {
      ...weeklyPace(sessionWeekly, {
        confidence: "unavailable",
        basis: "unavailable",
        projectedEnd: null,
      }),
      status: "safe",
    },
  ],
  updatedAtByProvider: { claude_code: NOW },
};

const exhausted5h = { ...codex5h, remainingPercent: 0, usedPercent: 100 };
const exhaustedWeekly = {
  ...codexWeekly,
  remainingPercent: 0,
  usedPercent: 100,
};
const activeReserve = {
  ...codexReserve,
  remainingPercent: 63,
  usedPercent: 37,
};
export const RESERVE_VIEW = makeUsageView(
  [
    provider("codex", [exhausted5h, exhaustedWeekly, activeReserve], {
      fallbackActive: true,
    }),
  ],
  ["codex"],
);

export const EMPTY_VIEW = makeUsageView([
  { ...provider("codex", []), enabled: false, connection: "disabled" },
]);

const many = Array.from({ length: 8 }, (_, index) =>
  win("codex", `model-${index}`, 92 - index * 9, {
    scope: "model",
    scopeLabel: [
      "GPT-6",
      "GPT-6 mini",
      "Luna",
      "Sol",
      "Nova",
      "Vega",
      "Lyra",
      "Orion",
    ][index],
    windowDurationMins: index % 2 === 0 ? 300 : 10_080,
    resetsAt: index % 2 === 0 ? NOW + (index + 1) * 1800 : WEEK_RESET,
  }),
);
export const SCROLL_VIEW = makeUsageView(
  [
    provider("codex", many),
    provider("claude_code", [claude5h, claudeWeekly], {
      extraUsage: "limitReached",
    }),
  ],
  ["codex", "claude_code"],
);
export const SCROLL_PACE: PaceViewState = {
  windows: [
    ...many.map((window) =>
      window.windowDurationMins === 300
        ? shortPace(window, {
            confidence: "confirmed",
            projectedEnd: (window.usedPercent ?? 0) + 15,
          })
        : weeklyPace(window, {
            projectedEnd: Math.min(99, (window.usedPercent ?? 0) + 20),
          }),
    ),
    ...MAIN_PACE.windows,
  ],
  updatedAtByProvider: { codex: NOW, claude_code: NOW },
};

/* ---------------------------------------------------------------- */
/* Small ring samples: mixed / edge N=3                              */
/* ---------------------------------------------------------------- */

const stale5hFull = {
  ...codex5h,
  remainingPercent: 100,
  usedPercent: 0,
  freshness: "stale" as const,
};
const drainedWeekly = {
  ...claudeWeekly,
  remainingPercent: 0,
  usedPercent: 100,
};

/** Stale 100% (5h) + weekly-only 0% (7d) + an error with no windows (`—`). */
export const MIXED_SMALL_VIEW = makeUsageView(
  [
    provider("codex", [stale5hFull], {
      connection: "stale",
      lastSuccessfulAt: Math.floor(Date.now() / 1000) - 17 * 60,
      issueCode: "processExited",
    }),
    provider("claude_code", [drainedWeekly]),
    provider("antigravity", [], {
      connection: "error",
      lastSuccessfulAt: null,
      errorMessage: "Language server exited",
    }),
  ],
  ["codex", "claude_code", "antigravity"],
);

export const MIXED_SMALL_PACE: PaceViewState = {
  windows: [
    shortPace(stale5hFull, { confidence: "confirmed", projectedEnd: 20 }),
    weeklyPace(drainedWeekly, { projectedEnd: 100 }),
  ],
  updatedAtByProvider: { codex: NOW - 17 * 60, claude_code: NOW },
};

/** Weekly-only provider: Small shows the 7d ring with the I-shaped plan tick. */
export const WEEKLY_ONLY_VIEW = makeUsageView(
  [provider("codex", [codexWeekly])],
  ["codex"],
);
