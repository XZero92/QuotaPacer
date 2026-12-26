export type ProviderId = "codex" | "claude_code" | "antigravity";
export type RegisteredProviderId = "codex" | "claude_code" | "antigravity";

export const REGISTERED_PROVIDERS: readonly RegisteredProviderId[] = [
  "codex",
  "claude_code",
  "antigravity",
];

export type ConnectionState =
  | "disabled"
  | "consent_required"
  | "starting"
  | "ready"
  | "stale"
  | "no_limits"
  | "cli_missing"
  | "cli_unsupported"
  | "login_required"
  | "unsupported_auth"
  | "error";

export type UsageIssueCode =
  | "oauthConsentRequired"
  | "waitingForSession"
  | "cliNotFound"
  | "cliExecutableNotFound"
  | "cliUnsupportedVersion"
  | "cliAppServerUnsupported"
  | "cliUsageUnsupported"
  | "loginRequired"
  | "apiKeyAuthUnsupported"
  | "authUnsupported"
  | "tokenRefreshOnNextRun"
  | "insufficientScope"
  | "rateLimited"
  | "processExited"
  | "timeout"
  | "parseError"
  | "queryFailed"
  | "recommendedVersionWarning";

export type ScopeKind = "account" | "modelGroup" | "model";
export type ExtraUsageStatus = "active" | "limitReached" | "spendManaged";
export type UsageWindowRole = "regular" | "fallbackReserve";
export type Freshness = "confirmed" | "sessionReported" | "stale";

export type StatusLineStatus =
  | "absent"
  | "connected"
  | "connected-stale"
  | "nested"
  | "external"
  | "displaced"
  | "blocked";

export type BlockedReason =
  "allowManagedHooksOnly" | "managedStatusLine" | "disableAllHooks";

export type StatusLineIpcIssue =
  | "socketDirSymlink"
  | "socketDirNotDirectory"
  | "socketDirWrongOwner"
  | "socketDirInsecurePermissions"
  | "socketPathNotOwnedSocket"
  | "serverStartFailed";

export interface StatusLineProfileView {
  profileId: string;
  settingsPath: string;
  configDir: string;
  status: StatusLineStatus;
  blockedReason: BlockedReason | null;
  decodedOriginalCommand: string | null;
  currentCommand: string | null;
  pingPongDetected: boolean;
  lastReceivedAt: number | null;
  ipcIssue?: StatusLineIpcIssue | null;
}

export interface UsageWindow {
  id: string;
  provider: ProviderId;
  scope: ScopeKind;
  scopeLabel: string | null;
  role: UsageWindowRole;
  usedPercent: number | null;
  remainingPercent: number | null;
  windowDurationMins: number | null;
  resetsAt: number | null;
  freshness: Freshness;
  observedAt: number | null;
}

export interface ProviderUsageState {
  provider: ProviderId;
  enabled: boolean;
  connection: ConnectionState;
  windows: UsageWindow[];
  fallbackActive: boolean;
  extraUsage?: ExtraUsageStatus | null;
  featuredWindowId: string | null;
  lastSuccessfulAt: number | null;
  issueCode: UsageIssueCode | null;
  errorMessage: string | null;
}

export type LargeRowKind =
  | "short"
  | "detail"
  | "displayOnly"
  | "reserveAvailable"
  | "reserveExhausted"
  | "statusBanner"
  | "reserveWaiting"
  | "regularExhausted"
  | "unusedGroup";

export interface LargeLayoutRow {
  kind: LargeRowKind;
  windowId: string | null;
  /** Every window folded into this row (`unusedGroup` folds a whole model group). */
  windowIds: string[];
  groupLabel: string | null;
  height: number;
}

export interface LargeLayoutSection {
  provider: ProviderId;
  showHeader: boolean;
  rows: LargeLayoutRow[];
  height: number;
}

export interface LargeLayoutProjection {
  width: number;
  /** Window height (content height capped at 520px). */
  height: number;
  contentHeight: number;
  showProviderChips: boolean;
  isEmptyGuide: boolean;
  sections: LargeLayoutSection[];
}

export interface CompactLayoutProjection {
  width: number;
  height: number;
  laneHeight: number;
}

/** Rust-owned single source of truth for every overlay size. */
export interface OverlayLayoutProjection {
  enabledProviders: ProviderId[];
  displayProviders: ProviderId[];
  small: CompactLayoutProjection;
  middle: CompactLayoutProjection;
  large: LargeLayoutProjection;
}

export interface UsageViewState {
  revision: number;
  providers: ProviderUsageState[];
  layout: OverlayLayoutProjection;
}

export interface CliInfo {
  path: string;
  version: string;
  meetsRecommendedVersion: boolean;
  appServerSupported: boolean;
}

export type ForecastBasis = "recent" | "periodAverage" | "unavailable";
export type ForecastConfidence =
  "collecting" | "provisional" | "confirmed" | "unavailable";
export type PaceStatus =
  "safe" | "planExceeded" | "exhaustionRisk" | "unavailable";

export interface PacePlanSegmentView {
  startsAt: number;
  endsAt: number;
  allocationPercent: number;
  cumulativePercent: number;
}

export interface PacePlanBreakdownView {
  kind: "weekly";
  currentSegmentIndex: number;
  segments: PacePlanSegmentView[];
}

export interface PaceWindowView {
  windowId: string;
  forecastBasis: ForecastBasis;
  forecastConfidence: ForecastConfidence;
  observedSeconds: number | null;
  recentUsedPercentPoints: number | null;
  projectedExhaustionAt: number | null;
  projectedEndPercent: number | null;
  plannedUsedPercent: number | null;
  planDeltaPercentPoints: number | null;
  planBreakdown?: PacePlanBreakdownView | null;
  /** Remaining % expected at reset at the current pace (0 on early exhaustion). */
  projectedRemainingAtReset?: number | null;
  /** Plan at the end of the current 24h segment minus usage (negative = borrowed). */
  currentSegmentRemainingPercent?: number | null;
  currentSegmentEndsAt?: number | null;
  status: PaceStatus;
}

export interface PaceViewState {
  windows: PaceWindowView[];
  updatedAtByProvider: Partial<Record<ProviderId, number>>;
}

export type Language = "ko" | "en";

export interface PaceSettings {
  weekdayWeights: number[];
}

export interface EditableProviderSettings {
  provider: ProviderId;
  enabled: boolean;
  executablePath: string | null;
  notificationsEnabled: boolean;
  oauthConsent?: boolean;
  hiddenScopes?: string[];
}

export interface EditableSettings {
  paceSettings: PaceSettings;
  providers: EditableProviderSettings[];
  overlayOpacity: number;
  language: Language;
}

export interface ProviderDiscoveryInfo {
  provider: ProviderId;
  initialScanCompleted: boolean;
  detected: boolean;
  compatible: boolean;
  version: string | null;
  detectedPath: string | null;
  connection: ConnectionState;
  issueCode: UsageIssueCode | null;
  errorMessage: string | null;
  availableScopes?: string[];
  hasBaseWindows?: boolean;
}

/** Settings sections the overlay can deep-link to (`show_pace_settings`). */
export type SettingsSection = "weekly-plan" | "services" | "claude";

export interface SettingsSession {
  sessionId: number;
  settings: EditableSettings;
  launchAtLogin: boolean;
  providerDiscovery: ProviderDiscoveryInfo[];
  overlayVisible?: boolean;
  weeklyResets?: [ProviderId, number][];
}

export interface OverlayAppearance {
  overlayOpacity: number;
}

export type OverlayAppearancePhase = "preview" | "committed" | "reverted";

export interface OverlayAppearanceUpdate {
  appearance: OverlayAppearance;
  phase: OverlayAppearancePhase;
  updateId: number;
}

export const MIN_OVERLAY_OPACITY = 40;
export const DEFAULT_OVERLAY_OPACITY = 100;
