import {
  REGISTERED_PROVIDERS,
  type ConnectionState,
  type ExtraUsageStatus,
  type Language,
  type OverlayLayoutProjection,
  type PaceViewState,
  type ProviderId,
  type ProviderUsageState,
  type RegisteredProviderId,
  type UsageIssueCode,
  type UsageViewState,
  type UsageWindow,
} from "./types";
import { localDateFormatter } from "./dateFormatting";
import { text } from "./i18n";

export const EMPTY_LAYOUT: OverlayLayoutProjection = {
  enabledProviders: [],
  displayProviders: [],
  small: { width: 152, height: 56, laneHeight: 56 },
  middle: { width: 300, height: 72, laneHeight: 72 },
  large: {
    width: 360,
    height: 240,
    contentHeight: 240,
    showProviderChips: false,
    isEmptyGuide: true,
    sections: [],
  },
};

export const INITIAL_USAGE_STATE: UsageViewState = {
  revision: 0,
  providers: [],
  layout: EMPTY_LAYOUT,
};

export function isProviderId(value: unknown): value is ProviderId {
  return (
    value === "codex" || value === "claude_code" || value === "antigravity"
  );
}

export function isRegisteredProvider(
  value: ProviderId,
): value is RegisteredProviderId {
  return (REGISTERED_PROVIDERS as readonly string[]).includes(value);
}

export function providerDisplayName(provider: ProviderId) {
  switch (provider) {
    case "codex":
      return "Codex";
    case "claude_code":
      return "Claude Code";
    case "antigravity":
      return "Antigravity";
  }
}

/**
 * Two-letter provider code. Only a text fallback now: the overlay shows the official
 * single-colour mark (`ProviderIcon`) and uses this when a provider has no mark.
 */
export function providerCode(provider: ProviderId) {
  switch (provider) {
    case "codex":
      return "CX";
    case "claude_code":
      return "CL";
    case "antigravity":
      return "AG";
    default:
      return String(provider).slice(0, 2).toUpperCase();
  }
}

/** Short model-group name: "Gemini Models" → "Gemini", "Claude and GPT models" → "Claude & GPT". */
export function shortGroupLabel(label: string) {
  return label
    .replace(/\s+models?$/i, "")
    .replace(/\s+and\s+/i, " & ")
    .trim();
}

export function providerShortName(provider: ProviderId) {
  switch (provider) {
    case "codex":
      return "Codex";
    case "claude_code":
      return "Claude";
    case "antigravity":
      return "AGY";
  }
}

export function enabledProviders(usage: UsageViewState): ProviderUsageState[] {
  const byId = new Map(
    usage.providers.map((provider) => [provider.provider, provider]),
  );
  return REGISTERED_PROVIDERS.map((id) => byId.get(id)).filter(
    (provider): provider is ProviderUsageState =>
      provider !== undefined && provider.enabled,
  );
}

/** Mirrors Rust `effective_display_providers`: saved ∩ enabled, else every enabled. */
export function effectiveDisplayProviders(
  saved: readonly ProviderId[],
  enabled: readonly ProviderId[],
): ProviderId[] {
  const ordered = REGISTERED_PROVIDERS.filter((id) => enabled.includes(id));
  const intersection = ordered.filter((id) => saved.includes(id));
  return intersection.length > 0 ? intersection : ordered;
}

export function displayedProviders(
  usage: UsageViewState,
): ProviderUsageState[] {
  const byId = new Map(
    usage.providers.map((provider) => [provider.provider, provider]),
  );
  return usage.layout.displayProviders
    .map((id) => byId.get(id))
    .filter(
      (provider): provider is ProviderUsageState =>
        provider !== undefined && provider.enabled,
    );
}

export function displayPercent(
  value: number | null | undefined,
): number | null {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return null;
  }
  return Math.round(Math.max(0, Math.min(100, value)));
}

export function percentText(value: number | null | undefined) {
  if (value != null && value > 0 && value < 1) return "<1%";
  const display = displayPercent(value);
  return display === null ? "—" : `${display}%`;
}

export function isExhausted(window: UsageWindow) {
  return window.remainingPercent !== null && window.remainingPercent <= 0;
}

export function canShowForecast(window: UsageWindow) {
  return window.freshness !== "stale" && !isExhausted(window);
}

export function canShowDetails(window: UsageWindow) {
  return window.freshness === "sessionReported" || canShowForecast(window);
}

export function staleTiming(
  window: UsageWindow,
  updatedAt: number | null,
  language: Language,
  now = Date.now(),
  reason?: string | null,
) {
  if (window.resetsAt !== null && window.resetsAt * 1000 <= now)
    return text(language, "리셋 예정 시각 지남", "Reset time passed");
  return reason ?? staleLabel(updatedAt, now, language);
}

export function compareUsageWindows(left: UsageWindow, right: UsageWindow) {
  const leftRemaining = left.remainingPercent ?? Number.POSITIVE_INFINITY;
  const rightRemaining = right.remainingPercent ?? Number.POSITIVE_INFINITY;
  return (
    leftRemaining - rightRemaining ||
    (left.resetsAt ?? Number.MAX_SAFE_INTEGER) -
      (right.resetsAt ?? Number.MAX_SAFE_INTEGER) ||
    (left.windowDurationMins ?? Number.MAX_SAFE_INTEGER) -
      (right.windowDurationMins ?? Number.MAX_SAFE_INTEGER) ||
    left.id.localeCompare(right.id)
  );
}

export function sortedWindows(windows: UsageWindow[]) {
  return [...windows].sort(compareUsageWindows);
}

export function isLunaReserve(window: UsageWindow) {
  return window.role === "fallbackReserve";
}

function largeWindowDuration(window: UsageWindow) {
  return window.windowDurationMins ?? Number.MAX_SAFE_INTEGER;
}

function compareLargeRegularWindows(left: UsageWindow, right: UsageWindow) {
  return (
    largeWindowDuration(left) - largeWindowDuration(right) ||
    compareUsageWindows(left, right)
  );
}

export function sortedLargeWindows(windows: UsageWindow[]) {
  const regular = windows
    .filter((window) => !isLunaReserve(window))
    .sort(compareLargeRegularWindows);
  const reserves = windows.filter(isLunaReserve).sort(compareUsageWindows);
  return [...regular, ...reserves];
}

export function preferredCompactWindow(
  provider: ProviderUsageState | null,
): UsageWindow | null {
  if (!provider) return null;
  const candidates = provider.fallbackActive
    ? provider.windows.filter(
        (window) => isLunaReserve(window) && (window.remainingPercent ?? 0) > 0,
      )
    : provider.windows.filter((window) => !isLunaReserve(window));
  const shortQuotaWindows = sortedWindows(
    candidates.filter((window) => window.windowDurationMins === 300),
  );
  return shortQuotaWindows[0] ?? sortedWindows(candidates)[0] ?? null;
}

/** Enabled providers outside `visible` that carry a confirmed early-exhaustion risk. */
export function hiddenProvidersWithExhaustionRisk(
  usage: UsageViewState,
  pace: PaceViewState,
  visible: readonly ProviderId[],
): ProviderId[] {
  return providersWithExhaustionRisk(usage, pace).filter(
    (provider) => !visible.includes(provider),
  );
}

export function otherProvidersWithExhaustionRisk(
  usage: UsageViewState,
  pace: PaceViewState,
  currentProvider: ProviderId | null,
): ProviderId[] {
  return providersWithExhaustionRisk(usage, pace).filter(
    (provider) => provider !== currentProvider,
  );
}

export function providersWithExhaustionRisk(
  usage: UsageViewState,
  pace: PaceViewState,
): ProviderId[] {
  const paceByWindow = new Map(
    pace.windows.map((window) => [window.windowId, window]),
  );
  const risky: ProviderId[] = [];
  for (const provider of enabledProviders(usage)) {
    const hasConfirmedRisk = provider.windows.some((window) => {
      if (isLunaReserve(window) || window.freshness === "stale") return false;
      const entry = paceByWindow.get(window.id);
      if (
        !entry ||
        entry.status !== "exhaustionRisk" ||
        entry.forecastConfidence !== "confirmed"
      ) {
        return false;
      }
      if (
        entry.projectedExhaustionAt !== null &&
        window.resetsAt !== null &&
        entry.projectedExhaustionAt >= window.resetsAt
      ) {
        return false;
      }
      return true;
    });
    if (hasConfirmedRisk) {
      risky.push(provider.provider);
    }
  }
  return risky;
}

export function formatWindowDuration(
  minutes: number | null,
  language: Language = "ko",
) {
  if (minutes === null) return text(language, "사용량 한도", "Usage limit");
  if (minutes === 300) return text(language, "5시간", "5 hours");
  if (minutes === 10_080) return text(language, "주간", "Weekly");
  if (minutes < 60) return text(language, `${minutes}분`, `${minutes} min`);
  if (minutes % 1_440 === 0)
    return text(language, `${minutes / 1_440}일`, `${minutes / 1_440} days`);
  if (minutes % 60 === 0)
    return text(language, `${minutes / 60}시간`, `${minutes / 60} hours`);
  return text(language, `${minutes}분`, `${minutes} min`);
}

/** Large lane label: the window duration, or `group · duration` for model scopes. */
export function laneWindowLabel(window: UsageWindow, language: Language) {
  const duration = formatWindowDuration(window.windowDurationMins, language);
  if (isLunaReserve(window)) return `Luna Reserve`;
  if (
    (window.scope === "modelGroup" || window.scope === "model") &&
    window.scopeLabel
  ) {
    return `${shortGroupLabel(window.scopeLabel)} · ${duration}`;
  }
  return duration;
}

export function formatWindowLabel(
  window: UsageWindow,
  language: Language = "ko",
) {
  const duration = formatWindowDuration(window.windowDurationMins, language);
  if (isLunaReserve(window)) return `Luna Reserve · ${duration}`;
  if (
    (window.scope === "modelGroup" || window.scope === "model") &&
    window.scopeLabel
  ) {
    return `${window.scopeLabel} · ${duration}`;
  }
  return window.scopeLabel ? `${duration} · ${window.scopeLabel}` : duration;
}

export function extraUsageBadgeLabel(
  status: ExtraUsageStatus | null | undefined,
  language: Language = "ko",
) {
  switch (status) {
    case "active":
      return text(language, "추가 사용량 활성", "Extra usage active");
    case "limitReached":
      return text(
        language,
        "추가 사용량 한도 도달",
        "Extra usage limit reached",
      );
    case "spendManaged":
      return text(language, "지출 한도 계정", "Spend-managed account");
    default:
      return null;
  }
}

export function extraUsageCostNotice(language: Language = "ko") {
  return text(language, "추가 사용 시 과금 가능", "Extra usage may cost more");
}

export function spendManagedDetail(language: Language = "ko") {
  return text(
    language,
    "지출 한도로 관리되는 계정 · 상세는 Claude 설정에서 확인",
    "Account managed by spend limits · Check Claude settings for details",
  );
}

export function sessionReportedLabel(language: Language = "ko") {
  return text(language, "세션 보고값", "Session reported");
}

export function consentOutsideSessionHint(language: Language = "ko") {
  return text(
    language,
    "동의하면 세션 밖에서도 갱신",
    "Consent to refresh outside sessions",
  );
}

export function formatCompactWindowDuration(
  minutes: number | null,
  language: Language = "ko",
) {
  if (minutes === null) return text(language, "한도", "Limit");
  if (minutes < 60) return text(language, `${minutes}분`, `${minutes}m`);
  if (minutes % 60 === 0)
    return text(language, `${minutes / 60}시간`, `${minutes / 60}h`);
  return text(language, `${minutes}분`, `${minutes}m`);
}

const formatDateAndTime = localDateFormatter({
  month: "short",
  day: "numeric",
  hour: "numeric",
  minute: "2-digit",
});

export function formatResetTime(
  timestamp: number | null,
  language: Language = "ko",
) {
  if (timestamp === null)
    return text(language, "리셋 시각 미정", "Reset time unknown");
  return formatDateAndTime(new Date(timestamp * 1_000), language);
}

export function usageTone(remainingPercent: number | null | undefined) {
  if (
    remainingPercent === null ||
    remainingPercent === undefined ||
    !Number.isFinite(remainingPercent)
  ) {
    return "normal";
  }
  if (remainingPercent < 20) return "danger";
  if (remainingPercent <= 50) return "warning";
  return "normal";
}

export function staleAgeLabel(
  lastSuccessfulAt: number | null,
  now = Date.now(),
  language: Language = "ko",
) {
  if (lastSuccessfulAt === null) return null;
  const minutes = Math.max(
    0,
    Math.floor((now - lastSuccessfulAt * 1_000) / 60_000),
  );
  return text(language, `${minutes}분 전`, `${minutes} min ago`);
}

export function staleLabel(
  lastSuccessfulAt: number | null,
  now = Date.now(),
  language: Language = "ko",
) {
  const age = staleAgeLabel(lastSuccessfulAt, now, language);
  return age === null
    ? text(language, "업데이트 지연", "Update delayed")
    : text(language, `업데이트 지연 · ${age}`, `Update delayed · ${age}`);
}

export function canRecoverCli(connection: ConnectionState) {
  return connection === "cli_missing" || connection === "cli_unsupported";
}

export function staleReasonLabel(
  issueCode: UsageIssueCode | null | undefined,
  language: Language = "ko",
) {
  switch (issueCode) {
    case "tokenRefreshOnNextRun":
      return text(
        language,
        "다음 Claude 실행 때 갱신",
        "Refreshes on next Claude run",
      );
    case "insufficientScope":
      return text(language, "권한(scope) 부족", "Missing usage scope");
    case "rateLimited":
      return text(language, "요청 한도 대기 중", "Rate limited");
    default:
      return null;
  }
}

export function localizedConnectionTitle(
  provider: ProviderId,
  connection: ConnectionState,
  language: Language,
) {
  const name = providerDisplayName(provider);
  switch (connection) {
    case "consent_required":
      return text(language, "조회 방식 선택", "Choose access");
    case "starting":
      return text(language, "사용량 확인 중", "Checking usage");
    case "no_limits":
      return text(language, "사용량 한도 없음", "No usage limits");
    case "cli_missing":
      return text(language, `${name} CLI가 필요합니다`, `${name} CLI required`);
    case "cli_unsupported":
      return text(
        language,
        `${name} CLI를 업데이트해 주세요`,
        `Update ${name} CLI`,
      );
    case "login_required":
      return text(
        language,
        `${name} 로그인이 필요합니다`,
        `${name} login required`,
      );
    case "unsupported_auth":
      return provider === "codex"
        ? text(
            language,
            "ChatGPT 로그인이 필요합니다",
            "ChatGPT login required",
          )
        : text(
            language,
            "지원하지 않는 인증 방식입니다",
            "Unsupported authentication",
          );
    case "error":
      return text(
        language,
        "사용량을 불러오지 못했습니다",
        "Couldn't load usage",
      );
    case "disabled":
      return text(language, "꺼짐", "Off");
    default:
      return text(language, `${name} 사용량`, `${name} usage`);
  }
}

export function localizedIssueDetail(
  provider: ProviderId,
  connection: ConnectionState,
  issueCode: UsageIssueCode | null,
  errorMessage: string | null,
  language: Language,
) {
  const name = providerDisplayName(provider);
  switch (issueCode) {
    case "waitingForSession":
      return text(
        language,
        "statusLine 연결됨 · Claude Code 세션에서 사용량을 기다립니다.",
        "statusLine linked. Waiting for usage from Claude Code.",
      );
    case "oauthConsentRequired":
      return text(
        language,
        "로컬 Claude 로그인 토큰을 Anthropic 사용량 API에만 보냅니다.",
        "Sends your local Claude login token only to the Anthropic usage API.",
      );
    case "cliNotFound":
      return text(
        language,
        `${name} CLI를 찾을 수 없습니다. 설치하거나 실행 파일을 선택해 주세요.`,
        `${name} CLI was not found. Install it or choose the executable.`,
      );
    case "cliExecutableNotFound":
      return text(
        language,
        `선택한 ${name} CLI 실행 파일이 존재하지 않습니다.`,
        `The selected ${name} CLI executable does not exist.`,
      );
    case "cliUnsupportedVersion":
      return provider === "antigravity"
        ? text(
            language,
            "Antigravity CLI 1.1.11 이상이 필요합니다.",
            "Antigravity CLI 1.1.11 or newer is required.",
          )
        : text(
            language,
            `${name} CLI 버전이 지원되지 않습니다.`,
            `This ${name} CLI version is not supported.`,
          );
    case "cliAppServerUnsupported":
      return text(
        language,
        "설치된 Codex CLI가 app-server를 지원하지 않습니다.",
        "The installed Codex CLI does not support app-server.",
      );
    case "cliUsageUnsupported":
      return text(
        language,
        "설치된 Antigravity CLI가 구조화된 /usage 조회를 지원하지 않습니다.",
        "The installed Antigravity CLI does not support structured /usage queries.",
      );
    case "loginRequired":
      return provider === "codex"
        ? text(
            language,
            "터미널에서 `codex login` 후 오버레이 메뉴에서 새로고침하세요.",
            "Run `codex login`, then refresh from the overlay menu.",
          )
        : provider === "claude_code"
          ? text(
              language,
              "터미널에서 `claude`로 로그인 후 오버레이 메뉴에서 새로고침하세요.",
              "Sign in with `claude`, then refresh from the overlay menu.",
            )
          : text(
              language,
              `${name} 계정에 로그인 후 오버레이 메뉴에서 새로고침하세요.`,
              `Sign in to ${name}, then refresh from the overlay menu.`,
            );
    case "apiKeyAuthUnsupported":
      return provider === "codex"
        ? text(
            language,
            "ChatGPT 계정으로 로그인한 Codex CLI가 필요합니다.",
            "Codex CLI signed in with a ChatGPT account is required.",
          )
        : text(
            language,
            "API 키 인증에서는 사용량을 조회할 수 없습니다. 계정 로그인 상태가 필요합니다.",
            "Usage isn't available with API key auth. Sign in with an account.",
          );
    case "authUnsupported":
      return text(
        language,
        `현재 ${name} 인증 방식에서는 계정 사용량을 조회할 수 없습니다.`,
        `Usage cannot be read with the current ${name} authentication method.`,
      );
    case "tokenRefreshOnNextRun":
      return text(
        language,
        "토큰이 만료되었습니다. 다음 Claude 실행 때 갱신됩니다.",
        "Token expired. Refreshes on your next Claude run.",
      );
    case "insufficientScope":
      return text(
        language,
        "토큰에 사용량 조회 권한이 없습니다. Claude에 다시 로그인해 주세요.",
        "Token lacks usage permission. Sign in to Claude again.",
      );
    case "rateLimited":
      return text(
        language,
        "요청 한도에 도달했습니다. 잠시 후 다시 조회합니다.",
        "Rate limit reached. Waiting before the next check.",
      );
    case "processExited":
      return text(
        language,
        `${name} 연결이 종료되어 다시 연결하고 있습니다.`,
        `${name} connection exited. Reconnecting.`,
      );
    case "timeout":
      return text(
        language,
        `${name} 사용량 조회 시간이 초과되었습니다.`,
        `${name} usage request timed out.`,
      );
    case "parseError":
      return text(
        language,
        `${name} 사용량 응답을 해석할 수 없습니다.`,
        `Couldn't parse the ${name} usage response.`,
      );
    case "queryFailed":
      return text(
        language,
        `${name} 사용량을 조회하지 못했습니다.`,
        `Couldn't fetch ${name} usage.`,
      );
    case "recommendedVersionWarning":
      return text(
        language,
        "Codex CLI 0.144.6 이상을 권장합니다.",
        "Codex CLI 0.144.6 or newer is recommended.",
      );
    default:
      if (errorMessage) {
        return errorMessage;
      }
      if (connection === "consent_required") {
        return text(
          language,
          "로컬 Claude 로그인 토큰을 Anthropic 사용량 API에만 보냅니다.",
          "Sends your local Claude login token only to the Anthropic usage API.",
        );
      }
      if (connection === "starting") {
        return text(
          language,
          `${name} 계정 상태를 확인합니다.`,
          `Checking your ${name} account status.`,
        );
      }
      if (connection === "no_limits") {
        return text(
          language,
          "현재 표시할 사용량 한도가 없습니다.",
          "There are no usage limits to show right now.",
        );
      }
      return text(
        language,
        `${name} 상태를 확인해 주세요.`,
        `Check your ${name} status.`,
      );
  }
}
