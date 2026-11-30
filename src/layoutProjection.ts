/**
 * TypeScript mirror of `src-tauri/src/usage.rs::project_overlay_layout`.
 *
 * The app never uses this at runtime — Rust is the single source of truth and sends
 * the projection with every `usage://view-changed` event. The mirror exists so the
 * browser preview (`?preview=showcase`) and unit tests can build realistic views
 * without Tauri. Keep the constants in sync with `usage.rs`.
 */
import type {
  LargeLayoutRow,
  LargeLayoutSection,
  LargeRowKind,
  OverlayLayoutProjection,
  ProviderId,
  ProviderUsageState,
  UsageViewState,
  UsageWindow,
} from "./types";
import { REGISTERED_PROVIDERS } from "./types";
import { compareUsageWindows, effectiveDisplayProviders } from "./usage";

export const LAYOUT = {
  /** Small: 12 + 72·N + 14 for N ≥ 1; 152 only for the empty guide. */
  smallEmptyWidth: 152,
  smallHeight: 56,
  smallCellWidth: 72,
  smallPadding: 12,
  smallMenuGutter: 14,
  middleWidth: 300,
  middleSingleHeight: 72,
  middleLaneHeight: 36,
  middleMultiPadding: 12,
  largeWidth: 360,
  largeEmptyHeight: 240,
  largeHeaderHeight: 40,
  largeBlockHeaderHeight: 22,
  largeBlockGap: 6,
  largeBottomPadding: 8,
  largeLaneHeight: 44,
  largeFootnoteHeight: 20,
  largeMaxHeight: 520,
} as const;

const FOOTNOTES: LargeRowKind[] = [
  "reserveWaiting",
  "regularExhausted",
  "unusedGroup",
];

function rowHeight(kind: LargeRowKind) {
  return FOOTNOTES.includes(kind)
    ? LAYOUT.largeFootnoteHeight
    : LAYOUT.largeLaneHeight;
}

function windowRow(kind: LargeRowKind, window: UsageWindow): LargeLayoutRow {
  return {
    kind,
    windowId: window.id,
    windowIds: [window.id],
    groupLabel: null,
    height: rowHeight(kind),
  };
}

const STATUS_BANNER: LargeLayoutRow = {
  kind: "statusBanner",
  windowId: null,
  windowIds: [],
  groupLabel: null,
  height: LAYOUT.largeLaneHeight,
};

function validPercent(value: number | null) {
  return value !== null && Number.isFinite(value) && value >= 0 && value <= 100;
}

function windowGroup(window: UsageWindow) {
  return window.scope === "modelGroup" ? window.scopeLabel : null;
}

function isUntouched(window: UsageWindow) {
  return window.resetsAt === null && (window.remainingPercent ?? 0) >= 100;
}

export function projectProviderRows(
  provider: ProviderUsageState,
): LargeLayoutRow[] {
  if (
    (provider.connection !== "ready" && provider.connection !== "stale") ||
    provider.windows.length === 0
  ) {
    return [STATUS_BANNER];
  }
  const valid = (window: UsageWindow) =>
    validPercent(window.remainingPercent) && validPercent(window.usedPercent);
  const groupOrder: string[] = [];
  for (const window of provider.windows) {
    const group = window.role === "regular" ? windowGroup(window) : null;
    if (group && !groupOrder.includes(group)) groupOrder.push(group);
  }
  const rank = (window: UsageWindow) => {
    const group = windowGroup(window);
    return group ? Math.max(0, groupOrder.indexOf(group)) : 0;
  };
  const regular = provider.windows
    .filter((window) => window.role === "regular" && valid(window))
    .sort(
      (left, right) =>
        rank(left) - rank(right) ||
        (left.windowDurationMins ?? Number.MAX_SAFE_INTEGER) -
          (right.windowDurationMins ?? Number.MAX_SAFE_INTEGER) ||
        compareUsageWindows(left, right),
    );
  const reserves = provider.windows
    .filter((window) => window.role === "fallbackReserve" && valid(window))
    .sort(compareUsageWindows);
  const unusedGroups = groupOrder.filter((group) => {
    const members = regular.filter((window) => windowGroup(window) === group);
    return members.length > 0 && members.every(isUntouched);
  });

  const lanes: LargeLayoutRow[] = [];
  const footnotes: LargeLayoutRow[] = unusedGroups.map((group) => {
    const windowIds = regular
      .filter((window) => windowGroup(window) === group)
      .map((window) => window.id);
    return {
      kind: "unusedGroup",
      windowId: windowIds[0] ?? null,
      windowIds,
      groupLabel: group,
      height: LAYOUT.largeFootnoteHeight,
    };
  });

  for (const window of regular) {
    const group = windowGroup(window);
    if (group && unusedGroups.includes(group)) continue;
    const remaining = window.remainingPercent ?? 0;
    let kind: LargeRowKind;
    if (provider.fallbackActive) {
      if (remaining > 0) continue;
      kind = "regularExhausted";
    } else if (window.resetsAt === null) {
      kind = "displayOnly";
    } else if (
      window.windowDurationMins !== null &&
      window.windowDurationMins > 0 &&
      window.windowDurationMins < 24 * 60
    ) {
      kind = "short";
    } else {
      kind = "detail";
    }
    (FOOTNOTES.includes(kind) ? footnotes : lanes).push(
      windowRow(kind, window),
    );
  }
  for (const window of reserves) {
    const remaining = window.remainingPercent ?? 0;
    const kind: LargeRowKind = provider.fallbackActive
      ? remaining > 0
        ? "reserveAvailable"
        : "reserveExhausted"
      : "reserveWaiting";
    if (FOOTNOTES.includes(kind)) footnotes.push(windowRow(kind, window));
    else lanes.unshift(windowRow(kind, window));
  }
  const order = (kind: LargeRowKind) =>
    kind === "regularExhausted" ? 0 : kind === "reserveWaiting" ? 1 : 2;
  footnotes.sort((left, right) => order(left.kind) - order(right.kind));
  const rows = [...lanes, ...footnotes];
  return rows.length > 0 ? rows : [STATUS_BANNER];
}

export function projectOverlayLayout(
  providers: ProviderUsageState[],
  savedDisplayProviders: readonly ProviderId[] = REGISTERED_PROVIDERS,
): OverlayLayoutProjection {
  const enabledProviders = REGISTERED_PROVIDERS.filter((id) =>
    providers.some((provider) => provider.provider === id && provider.enabled),
  );
  const displayProviders = effectiveDisplayProviders(
    savedDisplayProviders,
    enabledProviders,
  );
  const count = Math.max(1, displayProviders.length);
  const multi = displayProviders.length >= 2;

  const small = {
    width:
      displayProviders.length === 0
        ? LAYOUT.smallEmptyWidth
        : LAYOUT.smallPadding +
          LAYOUT.smallCellWidth * count +
          LAYOUT.smallMenuGutter,
    height: LAYOUT.smallHeight,
    laneHeight: LAYOUT.smallHeight,
  };
  const middle = multi
    ? {
        width: LAYOUT.middleWidth,
        height: LAYOUT.middleMultiPadding + LAYOUT.middleLaneHeight * count,
        laneHeight: LAYOUT.middleLaneHeight,
      }
    : {
        width: LAYOUT.middleWidth,
        height: LAYOUT.middleSingleHeight,
        laneHeight: LAYOUT.middleSingleHeight,
      };

  if (displayProviders.length === 0) {
    return {
      enabledProviders,
      displayProviders,
      small,
      middle,
      large: {
        width: LAYOUT.largeWidth,
        height: LAYOUT.largeEmptyHeight,
        contentHeight: LAYOUT.largeEmptyHeight,
        showProviderChips: false,
        isEmptyGuide: true,
        sections: [],
      },
    };
  }

  const sections: LargeLayoutSection[] = displayProviders
    .map((id) => providers.find((provider) => provider.provider === id))
    .filter(
      (provider): provider is ProviderUsageState => provider !== undefined,
    )
    .map((provider) => {
      const rows = projectProviderRows(provider);
      const headerHeight = multi ? LAYOUT.largeBlockHeaderHeight : 0;
      return {
        provider: provider.provider,
        showHeader: multi,
        rows,
        height: headerHeight + rows.reduce((sum, row) => sum + row.height, 0),
      };
    });
  const contentHeight =
    LAYOUT.largeHeaderHeight +
    sections.reduce((sum, section) => sum + section.height, 0) +
    Math.max(0, sections.length - 1) * LAYOUT.largeBlockGap +
    LAYOUT.largeBottomPadding;

  return {
    enabledProviders,
    displayProviders,
    small,
    middle,
    large: {
      width: LAYOUT.largeWidth,
      height: Math.min(contentHeight, LAYOUT.largeMaxHeight),
      contentHeight,
      showProviderChips: enabledProviders.length >= 2,
      isEmptyGuide: false,
      sections,
    },
  };
}

export function makeUsageView(
  providers: ProviderUsageState[],
  savedDisplayProviders: readonly ProviderId[] = REGISTERED_PROVIDERS,
  revision = 1,
): UsageViewState {
  return {
    revision,
    providers,
    layout: projectOverlayLayout(providers, savedDisplayProviders),
  };
}
