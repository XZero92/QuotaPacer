import {
  type CSSProperties,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import {
  DEFAULT_OVERLAY_OPACITY,
  MIN_OVERLAY_OPACITY,
  REGISTERED_PROVIDERS,
  type CliInfo,
  type ExtraUsageStatus,
  type Language,
  type LargePlanVisualization,
  type LargeProviderFilter,
  type OverlayAppearancePhase,
  type OverlayAppearanceUpdate,
  type PacePlanBreakdownView,
  type PaceViewState,
  type PaceWindowView,
  type ProviderId,
  type ProviderUsageState,
  type UsageViewState,
  type UsageWindow,
} from "./types";
import {
  DEFAULT_LANGUAGE,
  isLanguage,
  LanguageProvider,
  locale,
  text,
  useLanguage,
} from "./i18n";
import {
  canRecoverCli,
  consentOutsideSessionHint,
  displayPercent,
  enabledProviders,
  extraUsageBadgeLabel,
  extraUsageBilledNotice,
  formatCompactWindowDuration,
  formatResetTime,
  formatWindowDuration,
  formatWindowLabel,
  INITIAL_USAGE_STATE,
  isLargeProviderFilter,
  isLunaReserve,
  isProviderId,
  localizedConnectionTitle,
  localizedIssueDetail,
  otherProvidersWithExhaustionRisk,
  preferredCompactWindow,
  providerDisplayName,
  providerShortName,
  resolveDisplayProvider,
  sessionReportedLabel,
  spendManagedDetail,
  staleAgeLabel,
  staleLabel,
  staleReasonLabel,
  usageTone,
} from "./usage";
import "./App.css";

type OverlaySize = "small" | "middle" | "large";
const INITIAL_PACE_STATE: PaceViewState = {
  windows: [],
  updatedAtByProvider: {},
};
const PLAN_DEVIATION_RANGE = 20;

interface CliRecoveryActions {
  configuredPath: string | null;
  error: string | null;
  pending: boolean;
  choose: () => Promise<void>;
  useAutomatic: () => Promise<void>;
}

interface ConsentActions {
  pending: boolean;
  error: string | null;
  grant: () => Promise<void>;
}

function ExtraUsageChip({
  status,
}: {
  status: ExtraUsageStatus | null | undefined;
}) {
  const language = useLanguage();
  const label = extraUsageBadgeLabel(status, language);
  if (!label || !status) return null;
  return <span className={`extra-usage-chip status-${status}`}>{label}</span>;
}

interface OverlayMenuPosition {
  x: number;
  y: number;
}

function isOverlaySize(value: unknown): value is OverlaySize {
  return value === "small" || value === "middle" || value === "large";
}

function isLargePlanVisualization(
  value: unknown,
): value is LargePlanVisualization {
  return value === "deviation" || value === "weeklyAllocation";
}

function cliActionErrorMessage(
  provider: ProviderId,
  error: unknown,
  language: Language,
) {
  if (language === "ko") {
    if (typeof error === "string") return error;
    if (error instanceof Error) return error.message;
  }
  const name = providerDisplayName(provider);
  return text(
    language,
    `${name} CLI 설정을 변경하지 못했습니다.`,
    `Couldn't change the ${name} CLI setting.`,
  );
}

function WindowHeadingLabel({ window }: { window: UsageWindow }) {
  const language = useLanguage();
  return (
    <strong className="window-label">
      <span className="brand-label">
        {providerDisplayName(window.provider)}
      </span>
      <span className="label-separator" aria-hidden="true">
        ·
      </span>
      <span>{formatWindowLabel(window, language)}</span>
    </strong>
  );
}

function MoreMenuButton({
  onOpen,
}: {
  onOpen: (position: OverlayMenuPosition) => void;
}) {
  const language = useLanguage();
  return (
    <button
      type="button"
      className="more-menu-button"
      aria-label={text(language, "더보기 메뉴", "More menu")}
      aria-haspopup="menu"
      onPointerDown={(event) => event.stopPropagation()}
      onClick={(event) => {
        const bounds = event.currentTarget.getBoundingClientRect();
        onOpen({ x: bounds.left, y: bounds.bottom });
      }}
    >
      <svg viewBox="0 0 16 4" aria-hidden="true">
        <circle cx="2" cy="2" r="1.5" />
        <circle cx="8" cy="2" r="1.5" />
        <circle cx="14" cy="2" r="1.5" />
      </svg>
    </button>
  );
}

function OtherProviderRiskDot({ providers }: { providers: ProviderId[] }) {
  const language = useLanguage();
  if (providers.length === 0) return null;
  const names = providers.map(providerDisplayName).join(", ");
  const label = text(
    language,
    `다른 서비스 소진 위험: ${names}`,
    `Exhaustion risk in other service: ${names}`,
  );
  return (
    <span
      className="other-provider-risk-dot"
      role="img"
      title={label}
      aria-label={label}
    />
  );
}

function EmptyGuide({
  size,
  onOpenSettings,
  onOpenMenu,
}: {
  size: OverlaySize;
  onOpenSettings: () => void;
  onOpenMenu: (position: OverlayMenuPosition) => void;
}) {
  const language = useLanguage();
  const title = text(
    language,
    "설정에서 서비스를 연결하세요",
    "Connect a service in Settings",
  );
  const actionLabel = text(language, "설정 열기", "Open settings");

  if (size === "small") {
    return (
      <div className="small-card is-empty is-empty-guide" aria-label={title}>
        <div className="small-ring" aria-hidden="true">
          <strong>—</strong>
        </div>
        <div className="small-copy">
          <strong>QuotaPacer</strong>
          <button
            type="button"
            className="cli-recovery-compact"
            onPointerDown={(event) => event.stopPropagation()}
            onClick={onOpenSettings}
          >
            {actionLabel}
          </button>
        </div>
        <MoreMenuButton onOpen={onOpenMenu} />
      </div>
    );
  }

  if (size === "middle") {
    return (
      <div className="empty-surface is-actionable is-empty-guide">
        <div className="empty-surface-copy">
          <strong>
            <span className="brand-label">QuotaPacer</span>
          </strong>
          <small>{title}</small>
        </div>
        <div className="cli-recovery-actions">
          <button
            type="button"
            onPointerDown={(event) => event.stopPropagation()}
            onClick={onOpenSettings}
          >
            {actionLabel}
          </button>
        </div>
        <MoreMenuButton onOpen={onOpenMenu} />
      </div>
    );
  }

  return (
    <div
      className="pace-list is-empty-guide"
      role="region"
      aria-label={text(
        language,
        "QuotaPacer 사용량 안내",
        "QuotaPacer usage guide",
      )}
    >
      <header className="pace-list-header">
        <div className="pace-list-title-status">
          <strong>QuotaPacer</strong>
        </div>
        <div className="pace-list-header-actions">
          <MoreMenuButton onOpen={onOpenMenu} />
        </div>
      </header>
      <div className="empty-guide-body">
        <strong>{title}</strong>
        <p>
          {text(
            language,
            "연결할 AI 서비스를 켜면 사용량과 페이스를 바로 확인할 수 있습니다.",
            "Enable an AI service to track usage and pace here.",
          )}
        </p>
        <button
          type="button"
          className="empty-guide-button"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={onOpenSettings}
        >
          {actionLabel}
        </button>
      </div>
    </div>
  );
}

function EmptySurface({
  providerState,
  compact = false,
  recovery,
  otherRiskProviders = [],
  onOpenMenu,
}: {
  providerState: ProviderUsageState;
  compact?: boolean;
  recovery?: CliRecoveryActions;
  otherRiskProviders?: ProviderId[];
  onOpenMenu: (position: OverlayMenuPosition) => void;
}) {
  const language = useLanguage();
  const isSpendManaged =
    providerState.windows.length === 0 &&
    providerState.extraUsage === "spendManaged";
  const title = isSpendManaged
    ? (extraUsageBadgeLabel("spendManaged", language) ??
      localizedConnectionTitle(
        providerState.provider,
        providerState.connection,
        language,
      ))
    : localizedConnectionTitle(
        providerState.provider,
        providerState.connection,
        language,
      );
  const detail =
    recovery?.error ??
    (isSpendManaged
      ? spendManagedDetail(language)
      : localizedIssueDetail(
          providerState.provider,
          providerState.connection,
          providerState.issueCode,
          providerState.errorMessage,
          language,
        ));

  if (compact) {
    return (
      <div
        className="small-card is-empty"
        aria-label={isSpendManaged ? `${title}. ${detail}` : title}
      >
        <div className="small-ring" aria-hidden="true">
          <strong>—</strong>
        </div>
        <div className="small-copy">
          <strong>{providerShortName(providerState.provider)}</strong>
          {recovery ? (
            <button
              type="button"
              className="cli-recovery-compact"
              disabled={recovery.pending}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => void recovery.choose()}
            >
              {recovery.pending
                ? text(language, "확인 중", "Checking")
                : text(language, "CLI 선택", "Choose CLI")}
            </button>
          ) : (
            <small>
              {providerState.connection === "consent_required"
                ? text(language, "동의 필요", "Consent required")
                : isSpendManaged
                  ? text(language, "지출 한도", "Spend limit")
                  : providerState.connection === "starting"
                    ? text(language, "확인 중", "Checking")
                    : text(language, "상태 확인", "Check status")}
            </small>
          )}
        </div>
        <MoreMenuButton onOpen={onOpenMenu} />
      </div>
    );
  }

  return (
    <div className={`empty-surface ${recovery ? "is-actionable" : ""}`}>
      <div className="empty-surface-copy">
        <strong>
          <span className="brand-label">
            {providerDisplayName(providerState.provider)}
          </span>
          <span aria-hidden="true"> · </span>
          <span>{title}</span>
        </strong>
        <small>{detail}</small>
      </div>
      {recovery && (
        <div className="cli-recovery-actions">
          <button
            type="button"
            disabled={recovery.pending}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={() => void recovery.choose()}
          >
            {recovery.pending
              ? text(language, "확인 중", "Checking")
              : providerState.connection === "cli_unsupported"
                ? text(language, "다른 CLI 선택", "Choose another CLI")
                : text(language, "실행 파일 선택", "Choose executable")}
          </button>
          {recovery.configuredPath && (
            <button
              type="button"
              className="is-secondary"
              disabled={recovery.pending}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => void recovery.useAutomatic()}
            >
              {text(language, "자동 탐지", "Auto-detect")}
            </button>
          )}
        </div>
      )}
      <OtherProviderRiskDot providers={otherRiskProviders} />
      <MoreMenuButton onOpen={onOpenMenu} />
    </div>
  );
}

function plannedRemainingPercent(pace: PaceWindowView | undefined) {
  if (
    pace?.plannedUsedPercent === null ||
    pace?.plannedUsedPercent === undefined ||
    !Number.isFinite(pace.plannedUsedPercent)
  ) {
    return null;
  }

  return Math.max(0, Math.min(100, 100 - pace.plannedUsedPercent));
}

function isShortWindow(window: UsageWindow) {
  return (
    window.windowDurationMins !== null &&
    window.windowDurationMins > 0 &&
    window.windowDurationMins < 24 * 60
  );
}

function formatObservedDuration(
  seconds: number | null | undefined,
  language: Language,
) {
  const totalMinutes = Math.max(0, Math.round((seconds ?? 0) / 60));
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours > 0 && minutes > 0) {
    return text(language, `${hours}시간 ${minutes}분`, `${hours}h ${minutes}m`);
  }
  if (hours > 0) return text(language, `${hours}시간`, `${hours}h`);
  return text(language, `${minutes}분`, `${minutes}m`);
}

function formatRelativeDuration(seconds: number, language: Language) {
  const totalMinutes = Math.max(0, Math.ceil(seconds / 60));
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours > 0 && minutes > 0) {
    return text(language, `${hours}시간 ${minutes}분`, `${hours}h ${minutes}m`);
  }
  if (hours > 0) return text(language, `${hours}시간`, `${hours}h`);
  return text(language, `${minutes}분`, `${minutes}m`);
}

function formatApproximateDuration(seconds: number, language: Language) {
  const roundedMinutes = Math.max(0, Math.round(seconds / (5 * 60)) * 5);
  const duration = formatRelativeDuration(roundedMinutes * 60, language);
  return text(language, `약 ${duration}`, `about ${duration}`);
}

function resetCountdown(
  resetsAt: number | null,
  updatedAt: number | null,
  language: Language,
) {
  if (resetsAt === null || updatedAt === null) {
    return text(language, "초기화 시각 미정", "Reset time unknown");
  }
  return text(
    language,
    `${formatRelativeDuration(resetsAt - updatedAt, language)} 후 초기화`,
    `Resets in ${formatRelativeDuration(resetsAt - updatedAt, language)}`,
  );
}

type ShortPaceStatus = "collecting" | "provisional" | "safe" | "risk";

function shortPaceStatus(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
): ShortPaceStatus {
  if (pace?.forecastConfidence === "provisional") return "provisional";
  if (pace?.forecastConfidence !== "confirmed") return "collecting";
  if (
    pace.status === "exhaustionRisk" &&
    pace.projectedExhaustionAt !== null &&
    resetsAt !== null &&
    pace.projectedExhaustionAt < resetsAt
  ) {
    return "risk";
  }
  return "safe";
}

function shortRiskDuration(
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
  language: Language,
) {
  if (
    pace?.projectedExhaustionAt === null ||
    pace?.projectedExhaustionAt === undefined ||
    updatedAt === null
  ) {
    return null;
  }
  return formatApproximateDuration(
    pace.projectedExhaustionAt - updatedAt,
    language,
  );
}

function recentObservationLabel(
  pace: PaceWindowView | undefined,
  language: Language,
) {
  if (
    pace?.observedSeconds === null ||
    pace?.observedSeconds === undefined ||
    pace.recentUsedPercentPoints === null ||
    pace.recentUsedPercentPoints === undefined
  ) {
    return null;
  }
  const delta = Math.round(pace.recentUsedPercentPoints * 10) / 10;
  return text(
    language,
    `최근 ${formatObservedDuration(pace.observedSeconds, language)} · ${delta}%p 사용`,
    `Last ${formatObservedDuration(pace.observedSeconds, language)} · ${delta} pp used`,
  );
}

function SmallOverlay({
  providerState,
  featured,
  pace,
  updatedAt,
  recovery,
  onOpenSettings,
  onOpenMenu,
}: {
  providerState: ProviderUsageState | null;
  featured: UsageWindow | null;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  recovery?: CliRecoveryActions;
  onOpenSettings: () => void;
  onOpenMenu: (position: OverlayMenuPosition) => void;
}) {
  const language = useLanguage();
  if (!providerState) {
    return (
      <EmptyGuide
        size="small"
        onOpenSettings={onOpenSettings}
        onOpenMenu={onOpenMenu}
      />
    );
  }
  if (!featured) {
    return (
      <EmptySurface
        providerState={providerState}
        compact
        recovery={recovery}
        onOpenMenu={onOpenMenu}
      />
    );
  }

  const remainingValue = featured.remainingPercent ?? 0;
  const remainingDisplay = displayPercent(featured.remainingPercent);
  const remainingText =
    remainingDisplay !== null ? `${remainingDisplay}%` : "—";
  const plannedRemaining = plannedRemainingPercent(pace);
  const short = isShortWindow(featured) && featured.resetsAt !== null;
  const shortStatus = shortPaceStatus(pace, featured.resetsAt);
  const durationLabel = formatWindowDuration(
    featured.windowDurationMins,
    language,
  );
  const compactDurationLabel = formatCompactWindowDuration(
    featured.windowDurationMins,
    language,
  );
  const providerName = providerDisplayName(providerState.provider);
  const shortBrand = isLunaReserve(featured)
    ? "Luna Reserve"
    : providerShortName(providerState.provider);
  const windowName = formatWindowLabel(featured, language);
  const riskDuration = shortRiskDuration(pace, updatedAt, language);
  const confidenceLabel =
    shortStatus === "collecting"
      ? text(language, "페이스 관측 중입니다", "Pace is being observed")
      : shortStatus === "provisional"
        ? text(language, "추세를 확인 중입니다", "The trend is being checked")
        : shortStatus === "risk" && riskDuration !== null
          ? text(
              language,
              `${riskDuration} 후 소진 위험입니다`,
              `Risk of running out in ${riskDuration}`,
            )
          : text(
              language,
              "초기화까지 충분합니다",
              "Usage should last until reset",
            );
  const extraUsageLabel = extraUsageBadgeLabel(
    providerState.extraUsage,
    language,
  );
  const sessionSuffix =
    featured.freshness === "sessionReported"
      ? ` · ${sessionReportedLabel(language)}`
      : "";
  const extraUsageSuffix = extraUsageLabel ? ` · ${extraUsageLabel}` : "";
  const planLabel =
    plannedRemaining === null
      ? ""
      : text(
          language,
          `, 현재 시각 계획 기준 ${Math.round(plannedRemaining)}% 남음`,
          `, ${Math.round(plannedRemaining)}% remaining by the current plan`,
        );

  return (
    <div
      className={`small-card tone-${usageTone(featured.remainingPercent)} ${
        providerState.connection === "stale" ? "is-stale" : ""
      }`}
      aria-label={text(
        language,
        short
          ? `${providerName} ${windowName} 제한은 ${remainingText} 남았습니다. ${resetCountdown(featured.resetsAt, updatedAt, language)}. ${confidenceLabel}.${providerState.connection === "stale" ? " 업데이트가 지연되고 있습니다." : ""}${sessionSuffix}${extraUsageSuffix}`
          : `${providerName} · ${windowName} 제한 ${remainingText} 남음${sessionSuffix}${extraUsageSuffix}`,
        short
          ? `The ${providerName} ${windowName} limit has ${remainingText} remaining. ${resetCountdown(featured.resetsAt, updatedAt, language)}. ${confidenceLabel}.${providerState.connection === "stale" ? " Updates are delayed." : ""}${sessionSuffix}${extraUsageSuffix}`
          : `${providerName} · ${windowName} limit, ${remainingText} remaining${sessionSuffix}${extraUsageSuffix}`,
      )}
    >
      <div
        className="small-ring"
        style={
          {
            "--remaining": remainingValue,
            "--plan-remaining": plannedRemaining ?? 0,
          } as React.CSSProperties
        }
        aria-label={text(
          language,
          `${remainingText} 남음 원형 게이지${planLabel}`,
          `Circular gauge, ${remainingText} remaining${planLabel}`,
        )}
      >
        {!short && plannedRemaining !== null && (
          <i className="small-plan-marker" aria-hidden="true" />
        )}
        {short && shortStatus === "risk" && (
          <span className="small-risk-icon" aria-hidden="true">
            !
          </span>
        )}
        <strong>{remainingText}</strong>
      </div>
      <div className="small-copy">
        <strong>{shortBrand}</strong>
        <small>
          {short ? compactDurationLabel : durationLabel}
          {!short && providerState.connection === "stale"
            ? text(language, " · 지연", " · delayed")
            : ""}
        </small>
      </div>
      {providerState.connection === "stale" && (
        <i className="stale-dot" aria-hidden="true" />
      )}
      <MoreMenuButton onOpen={onOpenMenu} />
    </div>
  );
}

function MiddleOverlay({
  providerState,
  featured,
  pace,
  updatedAt,
  otherRiskProviders,
  recovery,
  onOpenSettings,
  onOpenMenu,
}: {
  providerState: ProviderUsageState | null;
  featured: UsageWindow | null;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  otherRiskProviders: ProviderId[];
  recovery?: CliRecoveryActions;
  onOpenSettings: () => void;
  onOpenMenu: (position: OverlayMenuPosition) => void;
}) {
  const language = useLanguage();
  if (!providerState) {
    return (
      <EmptyGuide
        size="middle"
        onOpenSettings={onOpenSettings}
        onOpenMenu={onOpenMenu}
      />
    );
  }
  if (!featured) {
    return (
      <EmptySurface
        providerState={providerState}
        recovery={recovery}
        otherRiskProviders={otherRiskProviders}
        onOpenMenu={onOpenMenu}
      />
    );
  }

  const remainingValue = featured.remainingPercent ?? 0;
  const remainingDisplay = displayPercent(featured.remainingPercent);
  const remainingText =
    remainingDisplay !== null ? `${remainingDisplay}%` : "—";
  const plannedRemaining = plannedRemainingPercent(pace);
  const short = isShortWindow(featured) && featured.resetsAt !== null;
  const shortStatus = shortPaceStatus(pace, featured.resetsAt);
  const riskDuration = shortRiskDuration(pace, updatedAt, language);
  const shortFooterStatus =
    shortStatus === "collecting"
      ? text(language, "관측 중", "Observing")
      : shortStatus === "provisional"
        ? text(language, "추세 확인 중", "Checking trend")
        : shortStatus === "risk" && riskDuration !== null
          ? text(
              language,
              `${riskDuration} 후 소진`,
              `Runs out in ${riskDuration}`,
            )
          : text(language, "초기화까지 충분", "Enough until reset");
  const extraUsageLabel = extraUsageBadgeLabel(
    providerState.extraUsage,
    language,
  );
  const isSessionReported = featured.freshness === "sessionReported";
  const sessionSuffix = isSessionReported
    ? `, ${sessionReportedLabel(language)}`
    : "";
  const extraUsageSuffix = extraUsageLabel ? `, ${extraUsageLabel}` : "";
  const staleReason = staleReasonLabel(providerState.issueCode, language);
  const planLabel =
    plannedRemaining === null
      ? ""
      : text(
          language,
          `, 현재 시각 계획 기준 ${Math.round(plannedRemaining)}% 남음`,
          `, ${Math.round(plannedRemaining)}% remaining by the current plan`,
        );

  return (
    <div className="middle-card">
      <div className="middle-heading">
        <WindowHeadingLabel window={featured} />
        {short && (
          <span
            className={`middle-remaining tone-text-${usageTone(featured.remainingPercent)}`}
          >
            {text(
              language,
              `${remainingText} 남음`,
              `${remainingText} remaining`,
            )}
          </span>
        )}
      </div>
      <div
        className="usage-meter"
        aria-label={text(
          language,
          `${remainingText} 남음${planLabel}${sessionSuffix}${extraUsageSuffix}`,
          `${remainingText} remaining${planLabel}${sessionSuffix}${extraUsageSuffix}`,
        )}
      >
        <span
          className={`tone-${usageTone(featured.remainingPercent)}`}
          style={{ width: `${remainingValue}%` }}
        />
        {!short && plannedRemaining !== null && (
          <i
            className={`usage-plan-marker align-${markerAlignment(plannedRemaining)}`}
            style={{ left: `${plannedRemaining}%` }}
            aria-hidden="true"
          />
        )}
      </div>
      <div className="middle-footer">
        <small>
          {providerState.connection === "stale"
            ? (staleReason ??
              staleLabel(providerState.lastSuccessfulAt, undefined, language))
            : short
              ? resetCountdown(featured.resetsAt, updatedAt, language)
              : featured.resetsAt === null
                ? text(language, "리셋 시각 미정", "Reset time unknown")
                : text(
                    language,
                    `${formatResetTime(featured.resetsAt, language)} 리셋`,
                    `Resets ${formatResetTime(featured.resetsAt, language)}`,
                  )}
        </small>
        <span
          className={`middle-remaining tone-text-${usageTone(featured.remainingPercent)}`}
          aria-hidden={!short && !isSessionReported}
        >
          {isSessionReported
            ? sessionReportedLabel(language)
            : short
              ? shortFooterStatus
              : text(
                  language,
                  `${remainingText} 남음`,
                  `${remainingText} remaining`,
                )}
        </span>
      </div>
      <OtherProviderRiskDot providers={otherRiskProviders} />
      <MoreMenuButton onOpen={onOpenMenu} />
    </div>
  );
}

type PaceDisplayStatus =
  | "safe"
  | "planExceeded"
  | "collecting"
  | "earlyRisk"
  | "exhaustionRisk"
  | "unavailable";

function paceDisplayStatus(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
): PaceDisplayStatus {
  if (!pace) return "unavailable";

  const exhaustionBeforeReset =
    pace.projectedExhaustionAt !== null &&
    resetsAt !== null &&
    pace.projectedExhaustionAt < resetsAt;

  if (pace.status === "exhaustionRisk" && exhaustionBeforeReset) {
    return pace.forecastConfidence === "provisional"
      ? "earlyRisk"
      : "exhaustionRisk";
  }
  if (pace.status === "planExceeded") return "planExceeded";
  if (pace.forecastConfidence === "collecting") return "collecting";
  if (
    pace.forecastBasis !== "unavailable" &&
    (pace.projectedEndPercent !== null || pace.projectedExhaustionAt !== null)
  ) {
    return "safe";
  }
  return "unavailable";
}

function paceSummaryLabel(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
  status: PaceDisplayStatus,
  language: Language,
) {
  const exhaustionAt = pace?.projectedExhaustionAt ?? null;
  const leadDuration =
    exhaustionAt !== null && resetsAt !== null && exhaustionAt < resetsAt
      ? formatLeadDuration(resetsAt - exhaustionAt, language)
      : null;

  switch (status) {
    case "safe":
      return text(
        language,
        "현재 페이스 유지 가능",
        "Current pace is sustainable",
      );
    case "planExceeded": {
      const delta = Math.round(Math.abs(pace?.planDeltaPercentPoints ?? 0));
      return text(
        language,
        `계획보다 ${delta}%p 빠름`,
        `${delta} pp ahead of plan`,
      );
    }
    case "collecting":
      return text(language, "초기 페이스 관측 중", "Observing initial pace");
    case "earlyRisk":
      return text(
        language,
        "초기 속도상 조기 소진 가능",
        "Initial pace may run out early",
      );
    case "exhaustionRisk":
      return leadDuration === null
        ? text(
            language,
            "초기화 전 소진 예상",
            "Expected to run out before reset",
          )
        : text(
            language,
            `${leadDuration} 일찍 소진`,
            `Runs out ${leadDuration} early`,
          );
    default:
      return text(language, "예측 준비 중", "Preparing forecast");
  }
}

function paceContextLabel(
  pace: PaceWindowView | undefined,
  resetsAt: number | null,
  status: PaceDisplayStatus,
  language: Language,
) {
  if (status === "safe") {
    const exhaustionAt = pace?.projectedExhaustionAt ?? null;
    if (exhaustionAt !== null && exhaustionAt === resetsAt) {
      return text(
        language,
        "초기화 시 100% 사용 예상",
        "Expected to reach 100% at reset",
      );
    }
    if (
      pace?.projectedEndPercent !== null &&
      pace?.projectedEndPercent !== undefined
    ) {
      return text(
        language,
        `초기화 시 ${Math.round(pace.projectedEndPercent)}% 사용 예상`,
        `Expected usage at reset: ${Math.round(pace.projectedEndPercent)}%`,
      );
    }
    return text(
      language,
      "초기화까지 사용 가능",
      "Usage should last through reset",
    );
  }
  if (status === "planExceeded") {
    return text(
      language,
      "계획으로 돌아가려면 페이스를 늦추세요",
      "Slow down to return to the plan",
    );
  }
  if (status === "earlyRisk") {
    return text(
      language,
      "아직 변동 가능 · 사용 패턴을 더 관찰하고 있습니다",
      "Still variable · observing the usage pattern",
    );
  }
  if (status === "exhaustionRisk") {
    return text(
      language,
      "초기화까지 쓰려면 페이스를 늦추세요",
      "Slow down to keep usage available until reset",
    );
  }
  if (status === "collecting") {
    return text(
      language,
      "사용 패턴이 안정되면 소진 예측을 표시합니다",
      "An exhaustion forecast will appear once usage stabilizes",
    );
  }
  return text(
    language,
    "사용 기록이 더 필요합니다",
    "More usage history is needed",
  );
}

function paceStatusSymbol(status: PaceDisplayStatus) {
  if (status === "safe") return "✓";
  if (status === "collecting" || status === "unavailable") return "…";
  return "!";
}

function forecastBasisLabel(
  pace: PaceWindowView | undefined,
  language: Language,
) {
  if (!pace || pace.forecastBasis === "unavailable") return null;
  if (pace.forecastConfidence === "collecting") {
    return text(
      language,
      `관측 · ${formatObservedDuration(pace.observedSeconds, language)}`,
      `Observing · ${formatObservedDuration(pace.observedSeconds, language)}`,
    );
  }
  if (pace.forecastConfidence === "provisional") {
    return text(
      language,
      `초기 · ${formatObservedDuration(pace.observedSeconds, language)}`,
      `Early · ${formatObservedDuration(pace.observedSeconds, language)}`,
    );
  }
  if (pace.forecastBasis === "recent") {
    return text(
      language,
      `최근 ${formatObservedDuration(pace.observedSeconds, language)}`,
      `Last ${formatObservedDuration(pace.observedSeconds, language)}`,
    );
  }
  return text(language, "누적 평균", "Period average");
}

function forecastBasisDescription(
  pace: PaceWindowView | undefined,
  language: Language,
) {
  if (!pace || pace.forecastBasis === "unavailable") return null;
  if (pace.forecastBasis === "recent") {
    return text(
      language,
      `최근 ${formatObservedDuration(pace.observedSeconds, language)}의 평균 속도`,
      `the average pace over the last ${formatObservedDuration(pace.observedSeconds, language)}`,
    );
  }
  return text(language, "누적 평균 속도", "the period-average pace");
}

function formatLeadDuration(seconds: number, language: Language) {
  const totalMinutes = Math.max(0, Math.ceil(seconds / 60));
  const days = Math.floor(totalMinutes / (24 * 60));
  const hours = Math.floor((totalMinutes % (24 * 60)) / 60);
  const minutes = totalMinutes % 60;

  if (days > 0) {
    if (hours > 0)
      return text(language, `${days}일 ${hours}시간`, `${days}d ${hours}h`);
    if (minutes > 0)
      return text(language, `${days}일 ${minutes}분`, `${days}d ${minutes}m`);
    return text(language, `${days}일`, `${days}d`);
  }
  if (hours > 0) {
    if (minutes > 0)
      return text(
        language,
        `${hours}시간 ${minutes}분`,
        `${hours}h ${minutes}m`,
      );
    return text(language, `${hours}시간`, `${hours}h`);
  }
  return text(language, `${minutes}분`, `${minutes}m`);
}

function markerAlignment(percent: number) {
  if (percent <= 8) return "start";
  if (percent >= 92) return "end";
  return "center";
}

type PlanColorStage = "reserve" | "near" | "borrow1" | "borrow2" | "borrow3";

function formatPlanDifference(delta: number, language: Language) {
  const rounded = Math.round(Math.abs(delta));
  if (delta > 1)
    return text(
      language,
      `계획보다 ${rounded}%p 초과`,
      `${rounded} pp over plan`,
    );
  if (delta < -1)
    return text(
      language,
      `계획상 ${rounded}%p 여유`,
      `${rounded} pp under plan`,
    );
  return text(language, "계획 범위", "On plan");
}

function planColorStage(
  delta: number,
  plannedPercent: number,
  breakdown: PacePlanBreakdownView | null | undefined,
): PlanColorStage {
  if (delta < -1) return "reserve";
  if (delta <= 1) return "near";
  if (!breakdown) return "borrow1";

  let remaining = delta;
  let borrowedSegments = 0;
  for (const allocation of futurePlanAllocations(plannedPercent, breakdown)) {
    if (allocation <= 0) continue;
    borrowedSegments += 1;
    if (remaining <= allocation) break;
    remaining -= allocation;
  }
  if (borrowedSegments <= 1) return "borrow1";
  if (borrowedSegments === 2) return "borrow2";
  return "borrow3";
}

function planColorStageLabel(stage: PlanColorStage, language: Language) {
  switch (stage) {
    case "reserve":
      return text(language, "계획상 여유", "Plan reserve");
    case "near":
      return text(language, "계획 범위", "On plan");
    case "borrow1":
      return text(
        language,
        "가까운 미래 계획 사용",
        "Using the next plan segment",
      );
    case "borrow2":
      return text(
        language,
        "두 번째 미래 구간 사용",
        "Using the second future segment",
      );
    case "borrow3":
      return text(
        language,
        "세 번째 이상 미래 구간 사용",
        "Using the third or later future segment",
      );
  }
}

function deviationStageBands(
  plannedPercent: number,
  breakdown: PacePlanBreakdownView | null | undefined,
) {
  if (!breakdown) return [];
  const bands: Array<{
    left: number;
    width: number;
    stage: "borrow1" | "borrow2" | "borrow3";
    reachesTrackEnd: boolean;
  }> = [];
  let cumulative = 0;
  let borrowedSegments = 0;

  for (const allocation of futurePlanAllocations(plannedPercent, breakdown)) {
    if (cumulative >= PLAN_DEVIATION_RANGE) break;
    if (allocation <= 0) continue;
    borrowedSegments += 1;
    const start = Math.max(1, cumulative);
    cumulative += allocation;
    const end = Math.min(cumulative, PLAN_DEVIATION_RANGE);
    if (end <= start) continue;
    bands.push({
      left: 50 + (start / PLAN_DEVIATION_RANGE) * 50,
      width: ((end - start) / PLAN_DEVIATION_RANGE) * 50,
      stage:
        borrowedSegments === 1
          ? "borrow1"
          : borrowedSegments === 2
            ? "borrow2"
            : "borrow3",
      reachesTrackEnd: end === PLAN_DEVIATION_RANGE,
    });
  }
  return bands;
}

function futurePlanAllocations(
  plannedPercent: number,
  breakdown: PacePlanBreakdownView,
) {
  const currentSegment = breakdown.segments[breakdown.currentSegmentIndex];
  if (!currentSegment) return [];
  const currentRemaining = Math.max(
    0,
    currentSegment.cumulativePercent - plannedPercent,
  );
  return [
    currentRemaining,
    ...breakdown.segments
      .slice(breakdown.currentSegmentIndex + 1)
      .map((segment) => segment.allocationPercent),
  ];
}

function allocationOverrunPieces(
  usedPercent: number,
  plannedUsedPercent: number,
  breakdown: PacePlanBreakdownView,
) {
  const pieces: Array<{
    left: number;
    width: number;
    stage: "borrow1" | "borrow2" | "borrow3";
  }> = [];
  let left = plannedUsedPercent;
  let remaining = Math.max(0, usedPercent - plannedUsedPercent);
  let borrowedSegments = 0;

  for (const allocation of futurePlanAllocations(
    plannedUsedPercent,
    breakdown,
  )) {
    if (remaining <= 0) break;
    if (allocation <= 0) continue;
    borrowedSegments += 1;
    const width = Math.min(allocation, remaining);
    pieces.push({
      left,
      width,
      stage:
        borrowedSegments === 1
          ? "borrow1"
          : borrowedSegments === 2
            ? "borrow2"
            : "borrow3",
    });
    left += allocation;
    remaining -= width;
  }
  return pieces;
}

function planSegmentLabel(startsAt: number, language: Language) {
  return new Intl.DateTimeFormat(locale(language), { weekday: "short" }).format(
    new Date(startsAt * 1000),
  );
}

function DeviationPlanGauge({
  usedPercent,
  pace,
  animateTransition,
}: {
  usedPercent: number;
  pace: PaceWindowView | undefined;
  animateTransition: boolean;
}) {
  const language = useLanguage();
  const plannedPercent = pace?.plannedUsedPercent;
  const delta = pace?.planDeltaPercentPoints;
  const available =
    plannedPercent !== null &&
    plannedPercent !== undefined &&
    delta !== null &&
    delta !== undefined;

  if (!available) {
    return (
      <div
        className={`plan-visual ${animateTransition ? "with-transition" : ""}`}
      >
        <div className="plan-visual-heading">
          <span>{text(language, "계획 대비", "Plan variance")}</span>
          <strong className="plan-visual-difference stage-near">
            {text(language, "계산 불가", "Unavailable")}
          </strong>
        </div>
        <div className="deviation-labels" aria-hidden="true">
          <span>{text(language, "여유", "Under")}</span>
          <span>{text(language, "기준", "Plan")}</span>
          <span>{text(language, "초과", "Over")}</span>
        </div>
        <div
          className="deviation-track is-unavailable"
          role="img"
          aria-label={text(
            language,
            "권장선 계산 불가",
            "Plan line unavailable",
          )}
        >
          <i className="deviation-center" aria-hidden="true" />
        </div>
        <div className="plan-visual-detail">
          {text(language, "현재", "Current")} {Math.round(usedPercent)}% ·{" "}
          {text(language, "계획선", "plan line")} —
        </div>
      </div>
    );
  }

  const normalized = Math.max(-1, Math.min(1, delta / PLAN_DEVIATION_RANGE));
  const markerPercent = 50 + normalized * 50;
  const nearPlanWidth = (1 / PLAN_DEVIATION_RANGE) * 100;
  const clipped = Math.abs(delta) > PLAN_DEVIATION_RANGE;
  const colorStage = planColorStage(delta, plannedPercent, pace?.planBreakdown);
  const stageBands = deviationStageBands(plannedPercent, pace?.planBreakdown);
  const direction = delta > 1 ? "over" : delta < -1 ? "under" : "near";

  return (
    <div
      className={`plan-visual ${animateTransition ? "with-transition" : ""}`}
    >
      <div className="plan-visual-heading">
        <span>{text(language, "계획 대비", "Plan variance")}</span>
        <strong
          className={`plan-visual-difference direction-${direction} stage-${colorStage}`}
        >
          {formatPlanDifference(delta, language)}
        </strong>
      </div>
      <div className="deviation-labels" aria-hidden="true">
        <span>{text(language, "여유", "Under")}</span>
        <span>{text(language, "기준", "Plan")}</span>
        <span>{text(language, "초과", "Over")}</span>
      </div>
      <div
        className="deviation-track"
        role="img"
        aria-label={text(
          language,
          `현재 사용량 ${Math.round(usedPercent)}%, 현재 시각 계획선 ${Math.round(plannedPercent)}%, ${formatPlanDifference(delta, language)}, ${planColorStageLabel(colorStage, language)}, 표시 범위 ±${PLAN_DEVIATION_RANGE}%p`,
          `Current usage ${Math.round(usedPercent)}%, current plan line ${Math.round(plannedPercent)}%, ${formatPlanDifference(delta, language)}, ${planColorStageLabel(colorStage, language)}, display range ±${PLAN_DEVIATION_RANGE} pp`,
        )}
      >
        {stageBands.map((band, index) => (
          <span
            className={`deviation-stage-band stage-${band.stage}${
              band.reachesTrackEnd ? " is-track-end" : ""
            }`}
            style={{ left: `${band.left}%`, width: `${band.width}%` }}
            key={`${band.stage}-${index}`}
            aria-hidden="true"
          />
        ))}
        <span
          className="deviation-near-zone"
          style={
            {
              "--near-width": `${nearPlanWidth}%`,
            } as CSSProperties
          }
          aria-hidden="true"
        />
        <i className="deviation-center" aria-hidden="true" />
        <span
          className={`deviation-marker marker-${direction} stage-${colorStage} ${
            clipped ? "is-clipped" : ""
          }`}
          style={{ left: `${markerPercent}%` }}
          aria-hidden="true"
        />
      </div>
      <div className="plan-visual-detail">
        {text(language, "현재", "Current")} {Math.round(usedPercent)}% ·{" "}
        {text(language, "계획선", "plan line")} {Math.round(plannedPercent)}%
      </div>
    </div>
  );
}

function WeeklyAllocationGauge({
  usedPercent,
  pace,
  breakdown,
  animateTransition,
}: {
  usedPercent: number;
  pace: PaceWindowView;
  breakdown: PacePlanBreakdownView;
  animateTransition: boolean;
}) {
  const language = useLanguage();
  const plannedPercent = pace.plannedUsedPercent!;
  const delta = pace.planDeltaPercentPoints!;
  const colorStage = planColorStage(delta, plannedPercent, breakdown);
  const overrunPieces = allocationOverrunPieces(
    usedPercent,
    plannedPercent,
    breakdown,
  );
  const currentSegment = breakdown.segments[breakdown.currentSegmentIndex];
  const currentLabel = planSegmentLabel(currentSegment.startsAt, language);

  return (
    <div
      className={`plan-visual ${animateTransition ? "with-transition" : ""}`}
    >
      <div className="plan-visual-heading">
        <span>
          {text(language, "주간 계획 배분", "Weekly plan allocation")}
        </span>
        <strong
          className={`plan-visual-difference direction-${
            delta > 1 ? "over" : delta < -1 ? "under" : "near"
          } stage-${colorStage}`}
        >
          {formatPlanDifference(delta, language)}
        </strong>
      </div>
      <div className="allocation-labels" aria-hidden="true">
        {breakdown.segments.map((segment, index) => (
          <span
            className={
              index === breakdown.currentSegmentIndex ? "is-current" : ""
            }
            style={{ flexBasis: `${segment.allocationPercent}%` }}
            key={segment.startsAt}
          >
            {segment.allocationPercent > 0
              ? planSegmentLabel(segment.startsAt, language)
              : null}
          </span>
        ))}
      </div>
      <div
        className="allocation-track"
        role="img"
        aria-label={text(
          language,
          `요일별 계획 배분, 현재 시각 계획선 ${Math.round(plannedPercent)}%, 현재 사용량 ${Math.round(usedPercent)}%, ${currentLabel} 시작 구간, ${formatPlanDifference(delta, language)}, ${planColorStageLabel(colorStage, language)}`,
          `Daily plan allocation, current plan line ${Math.round(plannedPercent)}%, current usage ${Math.round(usedPercent)}%, segment starting ${currentLabel}, ${formatPlanDifference(delta, language)}, ${planColorStageLabel(colorStage, language)}`,
        )}
      >
        {breakdown.segments.map((segment, index) => {
          const left =
            index === 0 ? 0 : breakdown.segments[index - 1].cumulativePercent;
          return (
            <span
              className={`allocation-segment ${
                index < breakdown.currentSegmentIndex
                  ? "is-past"
                  : index === breakdown.currentSegmentIndex
                    ? "is-current"
                    : "is-future"
              } ${segment.allocationPercent === 0 ? "is-zero" : ""}`}
              style={{
                left: `${left}%`,
                width: `${segment.allocationPercent}%`,
              }}
              key={`${segment.startsAt}-segment`}
              aria-hidden="true"
            />
          );
        })}
        <span
          className="allocation-used"
          style={{ width: `${usedPercent}%` }}
          aria-hidden="true"
        />
        {overrunPieces.map((piece, index) => (
          <span
            className={`allocation-overrun stage-${piece.stage}`}
            style={{ left: `${piece.left}%`, width: `${piece.width}%` }}
            key={`${piece.stage}-${index}`}
            aria-hidden="true"
          />
        ))}
        {breakdown.segments.slice(0, -1).map((segment) => (
          <i
            className="allocation-boundary"
            style={{ left: `${segment.cumulativePercent}%` }}
            key={`${segment.startsAt}-boundary`}
            aria-hidden="true"
          />
        ))}
        <i
          className="allocation-plan-marker"
          style={{ left: `${plannedPercent}%` }}
          aria-hidden="true"
        />
      </div>
      <div className="plan-visual-detail">
        {text(language, "현재", "Current")} {Math.round(usedPercent)}% ·{" "}
        {text(
          language,
          `${currentLabel} 시작 구간까지`,
          `by the segment starting ${currentLabel}`,
        )}{" "}
        {Math.round(plannedPercent)}%
      </div>
    </div>
  );
}

type WeeklyAllocationPace = PaceWindowView & {
  plannedUsedPercent: number;
  planDeltaPercentPoints: number;
  planBreakdown: PacePlanBreakdownView;
};

function canUseWeeklyAllocation(
  pace: PaceWindowView | undefined,
): pace is WeeklyAllocationPace {
  return (
    pace?.planBreakdown?.kind === "weekly" &&
    pace.plannedUsedPercent !== null &&
    pace.planDeltaPercentPoints !== null
  );
}

function PlanVisualization({
  usedPercent,
  pace,
  visualization,
}: {
  usedPercent: number;
  pace: PaceWindowView | undefined;
  visualization: LargePlanVisualization;
}) {
  const usesWeeklyAllocation =
    visualization === "weeklyAllocation" && canUseWeeklyAllocation(pace);
  const effectiveVisualization: LargePlanVisualization = usesWeeklyAllocation
    ? "weeklyAllocation"
    : "deviation";
  const [animateTransitions, setAnimateTransitions] = useState(false);
  const transitionMountedRef = useRef(false);
  useEffect(() => {
    if (!transitionMountedRef.current) {
      transitionMountedRef.current = true;
      return;
    }
    setAnimateTransitions(true);
  }, [effectiveVisualization]);

  if (usesWeeklyAllocation) {
    return (
      <WeeklyAllocationGauge
        usedPercent={usedPercent}
        pace={pace}
        breakdown={pace.planBreakdown}
        animateTransition={animateTransitions}
      />
    );
  }
  return (
    <DeviationPlanGauge
      usedPercent={usedPercent}
      pace={pace}
      animateTransition={animateTransitions}
    />
  );
}

function ForecastTimeline({
  pace,
  resetsAt,
  updatedAt,
  status,
}: {
  pace: PaceWindowView | undefined;
  resetsAt: number | null;
  updatedAt: number | null;
  status: PaceDisplayStatus;
}) {
  const language = useLanguage();
  const exhaustionAt = pace?.projectedExhaustionAt ?? null;
  const hasRange =
    updatedAt !== null && resetsAt !== null && resetsAt > updatedAt;
  const isRisk =
    (status === "earlyRisk" || status === "exhaustionRisk") &&
    exhaustionAt !== null &&
    hasRange &&
    exhaustionAt < resetsAt;
  const markerPercent = isRisk
    ? Math.max(
        0,
        Math.min(
          100,
          ((exhaustionAt - updatedAt) / (resetsAt - updatedAt)) * 100,
        ),
      )
    : null;
  const projectedEndPercent =
    exhaustionAt !== null && resetsAt !== null && exhaustionAt === resetsAt
      ? 100
      : pace?.projectedEndPercent;
  const basisDescription = forecastBasisDescription(pace, language);
  const collecting = pace?.forecastConfidence === "collecting";

  let accessibleDetail = collecting
    ? text(
        language,
        `초기 사용 패턴 관측 중, ${formatObservedDuration(pace?.observedSeconds, language)} 관측`,
        `Observing the initial usage pattern, ${formatObservedDuration(pace?.observedSeconds, language)} observed`,
      )
    : text(
        language,
        "사용 기록이 더 필요합니다",
        "More usage history is needed",
      );
  if (isRisk && basisDescription !== null) {
    const consequence =
      status === "earlyRisk"
        ? text(
            language,
            `${formatLeadDuration(resetsAt - exhaustionAt, language)} 일찍 소진 가능`,
            `may run out ${formatLeadDuration(resetsAt - exhaustionAt, language)} early`,
          )
        : text(
            language,
            `${formatLeadDuration(resetsAt - exhaustionAt, language)} 일찍 소진 예상`,
            `expected to run out ${formatLeadDuration(resetsAt - exhaustionAt, language)} early`,
          );
    accessibleDetail = text(
      language,
      `${status === "earlyRisk" ? "초기 추정, " : ""}${basisDescription}를 유지하면 초기화보다 ${consequence}`,
      `${status === "earlyRisk" ? "Early estimate: " : ""}maintaining ${basisDescription} means it ${consequence}`,
    );
  } else if (
    !collecting &&
    status !== "unavailable" &&
    basisDescription !== null &&
    projectedEndPercent !== null &&
    projectedEndPercent !== undefined
  ) {
    accessibleDetail = text(
      language,
      `${basisDescription}를 유지하면 초기화 시 ${Math.round(projectedEndPercent)}% 사용 예상`,
      `Maintaining ${basisDescription} gives an expected ${Math.round(projectedEndPercent)}% usage at reset`,
    );
  }

  const timelineLabel = isRisk
    ? status === "earlyRisk"
      ? text(
          language,
          `${formatResetTime(exhaustionAt, language)} 소진 가능, ${formatResetTime(resetsAt, language)} 초기화, ${accessibleDetail}`,
          `May run out ${formatResetTime(exhaustionAt, language)}, reset ${formatResetTime(resetsAt, language)}, ${accessibleDetail}`,
        )
      : text(
          language,
          `${formatResetTime(exhaustionAt, language)} 소진 예상, ${formatResetTime(resetsAt, language)} 초기화, ${accessibleDetail}`,
          `Expected exhaustion ${formatResetTime(exhaustionAt, language)}, reset ${formatResetTime(resetsAt, language)}, ${accessibleDetail}`,
        )
    : accessibleDetail;

  return (
    <div className={`forecast-timeline timeline-${status}`}>
      <div className="timeline-endpoints" aria-hidden="true">
        <span className={isRisk ? "timeline-exhaustion-label" : ""}>
          {isRisk
            ? status === "earlyRisk"
              ? text(
                  language,
                  `${formatResetTime(exhaustionAt, language)} 소진 가능`,
                  `May run out ${formatResetTime(exhaustionAt, language)}`,
                )
              : text(
                  language,
                  `${formatResetTime(exhaustionAt, language)} 소진`,
                  `Runs out ${formatResetTime(exhaustionAt, language)}`,
                )
            : null}
        </span>
        <span>
          {resetsAt === null
            ? text(language, "초기화 시각 미정", "Reset time unknown")
            : text(
                language,
                `${formatResetTime(resetsAt, language)} 초기화`,
                `Resets ${formatResetTime(resetsAt, language)}`,
              )}
        </span>
      </div>
      <div className="timeline-track" role="img" aria-label={timelineLabel}>
        {markerPercent !== null && (
          <span
            className={`timeline-marker align-${markerAlignment(markerPercent)}`}
            style={{ left: `${markerPercent}%` }}
          >
            <i aria-hidden="true" />
          </span>
        )}
      </div>
    </div>
  );
}

function ShortPaceRow({
  window,
  pace,
  updatedAt,
  extraUsage,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  extraUsage?: ExtraUsageStatus | null;
}) {
  const language = useLanguage();
  const remainingValue = window.remainingPercent ?? 0;
  const remainingDisplay = displayPercent(window.remainingPercent);
  const remainingText =
    remainingDisplay !== null ? `${remainingDisplay}%` : "—";
  const label = formatWindowLabel(window, language);
  const status = shortPaceStatus(pace, window.resetsAt);
  const exhaustionDuration = shortRiskDuration(pace, updatedAt, language);
  const observation = recentObservationLabel(pace, language);
  const isSessionReported = window.freshness === "sessionReported";
  const billedExtraUsage =
    extraUsage === "active" &&
    window.remainingPercent !== null &&
    window.remainingPercent <= 0;
  const summary = isSessionReported
    ? sessionReportedLabel(language)
    : status === "collecting"
      ? text(language, "페이스 관측 중", "Observing pace")
      : status === "provisional"
        ? text(
            language,
            "최근 사용 증가 · 추세 확인 중",
            "Recent usage increased · checking trend",
          )
        : status === "risk" && exhaustionDuration !== null
          ? text(
              language,
              `${exhaustionDuration} 후 소진`,
              `Runs out in ${exhaustionDuration}`,
            )
          : text(language, "초기화까지 충분", "Enough until reset");
  const leadDuration =
    pace?.projectedExhaustionAt !== null &&
    pace?.projectedExhaustionAt !== undefined &&
    window.resetsAt !== null
      ? formatApproximateDuration(
          window.resetsAt - pace.projectedExhaustionAt,
          language,
        )
      : null;
  const context = billedExtraUsage
    ? [
        extraUsageBilledNotice(language),
        resetCountdown(window.resetsAt, updatedAt, language),
      ]
        .filter(Boolean)
        .join(" · ")
    : status === "risk" && leadDuration !== null
      ? [
          text(
            language,
            `초기화보다 ${leadDuration} 빠름`,
            `${leadDuration} before reset`,
          ),
          observation,
        ]
          .filter(Boolean)
          .join(" · ")
      : [resetCountdown(window.resetsAt, updatedAt, language), observation]
          .filter(Boolean)
          .join(" · ");

  return (
    <article
      className={`short-pace-row status-${status}`}
      aria-label={text(
        language,
        `${label}, ${remainingText} 남음. ${summary}. ${context}.`,
        `${label}, ${remainingText} remaining. ${summary}. ${context}.`,
      )}
    >
      <div className="pace-heading">
        <strong className="window-label">{label}</strong>
        <span
          className={`pace-remaining tone-text-${usageTone(window.remainingPercent)}`}
        >
          {text(
            language,
            `${remainingText} 남음`,
            `${remainingText} remaining`,
          )}
        </span>
      </div>
      <div className="short-pace-content">
        <span className="short-pace-verdict">
          {status === "risk" && <i aria-hidden="true">!</i>}
          <strong>{summary}</strong>
        </span>
        <small>{context}</small>
      </div>
      <div
        className="short-capacity-meter"
        role="img"
        aria-label={text(
          language,
          `남은 용량 ${remainingText}`,
          `${remainingText} capacity remaining`,
        )}
      >
        <span
          className={`tone-${usageTone(window.remainingPercent)}`}
          style={{ width: `${remainingValue}%` }}
        />
      </div>
    </article>
  );
}

function DisplayOnlyRow({ window }: { window: UsageWindow }) {
  const language = useLanguage();
  const remainingValue = window.remainingPercent ?? 0;
  const remainingDisplay = displayPercent(window.remainingPercent);
  const remainingText =
    remainingDisplay !== null ? `${remainingDisplay}%` : "—";
  const label = formatWindowLabel(window, language);
  const detail = text(
    language,
    "초기화 시각 미정 · 페이스 예측 미지원",
    "Reset time unknown · Pace forecast unavailable",
  );

  return (
    <article
      className="display-only-row"
      aria-label={text(
        language,
        `${label}, ${remainingText} 남음. ${detail}.`,
        `${label}, ${remainingText} remaining. ${detail}.`,
      )}
    >
      <div className="pace-heading">
        <strong className="window-label">{label}</strong>
        <span
          className={`pace-remaining tone-text-${usageTone(window.remainingPercent)}`}
        >
          {text(
            language,
            `${remainingText} 남음`,
            `${remainingText} remaining`,
          )}
        </span>
      </div>
      <small className="display-only-detail">{detail}</small>
      <div
        className="short-capacity-meter"
        role="img"
        aria-label={text(
          language,
          `남은 용량 ${remainingText}`,
          `${remainingText} capacity remaining`,
        )}
      >
        <span
          className={`tone-${usageTone(window.remainingPercent)}`}
          style={{ width: `${remainingValue}%` }}
        />
      </div>
    </article>
  );
}

function ProviderStatusRow({
  providerState,
  recovery,
  consent,
}: {
  providerState: ProviderUsageState;
  recovery?: CliRecoveryActions;
  consent?: ConsentActions;
}) {
  const language = useLanguage();
  const isSpendManaged =
    providerState.windows.length === 0 &&
    providerState.extraUsage === "spendManaged";
  const title = isSpendManaged
    ? (extraUsageBadgeLabel("spendManaged", language) ??
      localizedConnectionTitle(
        providerState.provider,
        providerState.connection,
        language,
      ))
    : localizedConnectionTitle(
        providerState.provider,
        providerState.connection,
        language,
      );
  const detail =
    consent?.error ??
    recovery?.error ??
    (isSpendManaged
      ? spendManagedDetail(language)
      : localizedIssueDetail(
          providerState.provider,
          providerState.connection,
          providerState.issueCode,
          providerState.errorMessage,
          language,
        ));

  const detailId = `provider-status-detail-${providerState.provider}`;

  return (
    <article
      className={`provider-status-row connection-${providerState.connection}`}
      aria-label={`${providerDisplayName(providerState.provider)} · ${title}`}
      aria-describedby={detailId}
      title={detail}
    >
      <div className="provider-status-copy">
        <strong>{title}</strong>
        <small id={detailId} title={detail}>
          {detail}
        </small>
      </div>
      {consent && providerState.connection === "consent_required" && (
        <div className="provider-status-actions">
          <button
            type="button"
            className="is-primary"
            aria-describedby={detailId}
            disabled={consent.pending}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={() => void consent.grant()}
          >
            {consent.pending
              ? text(language, "동의 중", "Saving")
              : text(language, "동의", "Agree")}
          </button>
        </div>
      )}
      {recovery && (
        <div className="provider-status-actions">
          <button
            type="button"
            disabled={recovery.pending}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={() => void recovery.choose()}
          >
            {recovery.pending
              ? text(language, "확인 중", "Checking")
              : text(language, "실행 파일 선택", "Choose executable")}
          </button>
          {recovery.configuredPath && (
            <button
              type="button"
              className="is-secondary"
              disabled={recovery.pending}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => void recovery.useAutomatic()}
            >
              {text(language, "자동 탐지", "Auto-detect")}
            </button>
          )}
        </div>
      )}
    </article>
  );
}

function LimitStatusRow({
  window,
  status,
}: {
  window: UsageWindow;
  status:
    | "reserveWaiting"
    | "reserveAvailable"
    | "reserveExhausted"
    | "regularExhausted";
}) {
  const language = useLanguage();
  const reserve = isLunaReserve(window);
  const remainingDisplay = displayPercent(window.remainingPercent);
  const remainingText =
    remainingDisplay !== null ? `${remainingDisplay}%` : "—";
  const summary =
    status === "reserveWaiting"
      ? text(
          language,
          "일반 한도 소진 후 사용 가능 · Luna 전용",
          "Available after regular usage is exhausted · Luna only",
        )
      : status === "reserveAvailable"
        ? text(
            language,
            "Luna Reserve 사용 가능 · Luna 전용",
            "Luna Reserve available · Luna only",
          )
        : status === "reserveExhausted"
          ? text(language, "Luna Reserve 소진", "Luna Reserve exhausted")
          : text(language, "일반 한도 소진", "Regular usage exhausted");
  const context = text(
    language,
    `${formatResetTime(window.resetsAt, language)} 초기화`,
    `Resets ${formatResetTime(window.resetsAt, language)}`,
  );
  const showsReset = status !== "reserveWaiting";
  const combinedDetail =
    status === "regularExhausted" ? `${summary} · ${context}` : summary;
  const label = reserve
    ? formatWindowLabel(window, language)
    : formatWindowDuration(window.windowDurationMins, language);

  return (
    <article
      className={`short-pace-row limit-status-row status-${status}`}
      aria-label={text(
        language,
        `${label}, ${remainingText} 남음. ${summary}. ${context}.`,
        `${label}, ${remainingText} remaining. ${summary}. ${context}.`,
      )}
    >
      <div className="pace-heading">
        <strong className="window-label">{label}</strong>
        <span
          className={`pace-remaining tone-text-${usageTone(window.remainingPercent)}`}
        >
          {text(
            language,
            `${remainingText} 남음`,
            `${remainingText} remaining`,
          )}
        </span>
      </div>
      <strong className="limit-status-summary">{combinedDetail}</strong>
      {showsReset && status !== "regularExhausted" && (
        <small className="limit-status-reset">{context}</small>
      )}
    </article>
  );
}

function PaceRow({
  window,
  pace,
  updatedAt,
  visualization,
  extraUsage,
}: {
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  visualization: LargePlanVisualization;
  extraUsage?: ExtraUsageStatus | null;
}) {
  const language = useLanguage();
  const usedPercent = Math.max(0, Math.min(100, window.usedPercent ?? 0));
  const remainingDisplay = displayPercent(window.remainingPercent);
  const remainingText =
    remainingDisplay !== null ? `${remainingDisplay}%` : "—";
  const isSessionReported = window.freshness === "sessionReported";
  const status = paceDisplayStatus(pace, window.resetsAt);
  const basisLabel = isSessionReported
    ? sessionReportedLabel(language)
    : forecastBasisLabel(pace, language);
  const billedExtraUsage =
    extraUsage === "active" &&
    window.remainingPercent !== null &&
    window.remainingPercent <= 0;
  const summaryLabel = isSessionReported
    ? sessionReportedLabel(language)
    : paceSummaryLabel(pace, window.resetsAt, status, language);
  const contextLabel = billedExtraUsage
    ? extraUsageBilledNotice(language)
    : isSessionReported
      ? text(
          language,
          "세션 중 전달된 값 · 확정 예측과 OS 알림은 유보됩니다",
          "Reported during session · confirmed forecasts and OS alerts paused",
        )
      : paceContextLabel(pace, window.resetsAt, status, language);

  return (
    <article className={`pace-row status-${status}`}>
      <div className="pace-heading">
        <strong className="window-label">
          {formatWindowLabel(window, language)}
        </strong>
        <span
          className={`pace-remaining tone-text-${usageTone(window.remainingPercent)}`}
        >
          {text(
            language,
            `${remainingText} 남음`,
            `${remainingText} remaining`,
          )}
        </span>
      </div>
      <div className="pace-summary">
        <span className="pace-verdict">
          <span className="pace-status-symbol" aria-hidden="true">
            {paceStatusSymbol(status)}
          </span>
          <strong>{summaryLabel}</strong>
        </span>
        {basisLabel !== null && <i>{basisLabel}</i>}
      </div>
      <div className="pace-context">{contextLabel}</div>
      <ForecastTimeline
        pace={pace}
        resetsAt={window.resetsAt}
        updatedAt={updatedAt}
        status={status}
      />
      <PlanVisualization
        usedPercent={usedPercent}
        pace={pace}
        visualization={visualization}
      />
    </article>
  );
}

function FreshnessIndicator({
  providerState,
}: {
  providerState: ProviderUsageState;
}) {
  const language = useLanguage();
  if (providerState.connection === "stale") {
    const reason = staleReasonLabel(providerState.issueCode, language);
    const compactStaleAge =
      staleAgeLabel(providerState.lastSuccessfulAt, undefined, language) ??
      reason ??
      text(language, "지연", "Delayed");
    const fullLabel = reason
      ? `${staleLabel(providerState.lastSuccessfulAt, undefined, language)} · ${reason}`
      : staleLabel(providerState.lastSuccessfulAt, undefined, language);
    return (
      <span className="pace-freshness-status is-stale" aria-label={fullLabel}>
        <i className="pace-freshness" aria-hidden="true" />
        <small aria-hidden="true">{compactStaleAge}</small>
      </span>
    );
  }
  if (
    providerState.connection === "ready" ||
    providerState.connection === "no_limits"
  ) {
    return (
      <span
        className="pace-freshness"
        aria-label={text(language, "최신 사용량", "Latest usage")}
      />
    );
  }
  return null;
}

function LargeOverlay({
  usage,
  pace,
  largeFilter,
  onLargeFilterChange,
  planVisualization,
  planVisualizationPending,
  planVisualizationError,
  onPlanVisualizationChange,
  recoveryForProvider,
  consentForProvider,
  onOpenSettings,
  onOpenMenu,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  largeFilter: LargeProviderFilter;
  onLargeFilterChange: (filter: LargeProviderFilter) => void;
  planVisualization: LargePlanVisualization;
  planVisualizationPending: boolean;
  planVisualizationError: string | null;
  onPlanVisualizationChange: (visualization: LargePlanVisualization) => void;
  recoveryForProvider: (
    providerState: ProviderUsageState,
  ) => CliRecoveryActions | undefined;
  consentForProvider: (
    providerState: ProviderUsageState,
  ) => ConsentActions | undefined;
  onOpenSettings: () => void;
  onOpenMenu: (position: OverlayMenuPosition) => void;
}) {
  const language = useLanguage();
  const enabledList = useMemo(() => enabledProviders(usage), [usage]);
  const providersById = useMemo(
    () =>
      new Map(usage.providers.map((provider) => [provider.provider, provider])),
    [usage.providers],
  );
  const paceByWindow = useMemo(
    () => new Map(pace.windows.map((window) => [window.windowId, window])),
    [pace.windows],
  );

  const layout = usage.largeLayout;
  const activeFilter = layout.activeFilter ?? largeFilter;
  const canTogglePlanVisualization = useMemo(
    () =>
      layout.sections.some((section) =>
        section.rows.some(
          (row) =>
            row.kind === "detail" &&
            row.windowId !== null &&
            canUseWeeklyAllocation(paceByWindow.get(row.windowId)),
        ),
      ),
    [layout.sections, paceByWindow],
  );

  const currentVisualizationLabel =
    planVisualization === "deviation"
      ? text(language, "계획 대비", "Plan variance")
      : text(language, "주간 배분", "Weekly allocation");
  const nextVisualization: LargePlanVisualization =
    planVisualization === "deviation" ? "weeklyAllocation" : "deviation";
  const nextVisualizationAction =
    nextVisualization === "deviation"
      ? text(language, "계획 대비로", "to plan variance")
      : text(language, "주간 배분으로", "to weekly allocation");
  const toggleDescription = planVisualizationError
    ? text(
        language,
        `표시 방식 저장 실패: ${planVisualizationError}`,
        "Couldn't save the display mode.",
      )
    : text(
        language,
        `현재 7일 계획 표시: ${currentVisualizationLabel}. 클릭하면 ${nextVisualizationAction} 전환합니다.`,
        `Current 7-day plan display: ${currentVisualizationLabel}. Click to switch ${nextVisualizationAction}.`,
      );

  if (layout.isEmptyGuide || enabledList.length === 0) {
    return (
      <EmptyGuide
        size="large"
        onOpenSettings={onOpenSettings}
        onOpenMenu={onOpenMenu}
      />
    );
  }

  const singleVisibleSection =
    layout.sections.length === 1 && !layout.sections[0].showHeader
      ? layout.sections[0]
      : null;
  const headerProviderState = singleVisibleSection
    ? providersById.get(singleVisibleSection.provider)
    : undefined;

  return (
    <div
      className={`pace-list ${
        headerProviderState?.connection === "stale" ? "is-stale" : ""
      }`}
      role="region"
      aria-label={text(
        language,
        "QuotaPacer 페이스 예측",
        "QuotaPacer pace forecast",
      )}
    >
      <header className="pace-list-header">
        <div className="pace-list-title-status">
          <strong>QuotaPacer</strong>
          {headerProviderState && (
            <>
              <ExtraUsageChip status={headerProviderState.extraUsage} />
              {headerProviderState.connection === "ready" &&
                headerProviderState.windows.length > 0 &&
                headerProviderState.issueCode === "oauthConsentRequired" && (
                  <span
                    className="session-consent-hint"
                    title={consentOutsideSessionHint(language)}
                  >
                    {consentOutsideSessionHint(language)}
                  </span>
                )}
              <FreshnessIndicator providerState={headerProviderState} />
            </>
          )}
        </div>
        <div className="pace-list-header-actions">
          {canTogglePlanVisualization && (
            <button
              type="button"
              className={`large-plan-toggle ${
                planVisualizationError ? "is-error" : ""
              }`}
              aria-busy={planVisualizationPending}
              aria-describedby={
                planVisualizationError ? "large-plan-toggle-error" : undefined
              }
              aria-label={toggleDescription}
              disabled={planVisualizationPending}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => onPlanVisualizationChange(nextVisualization)}
            >
              {currentVisualizationLabel}
              <span className="large-plan-toggle-switch" aria-hidden="true">
                ⇄
              </span>
              {planVisualizationError && (
                <span className="large-plan-toggle-warning" aria-hidden="true">
                  !
                </span>
              )}
            </button>
          )}
          <MoreMenuButton onOpen={onOpenMenu} />
          {planVisualizationError && (
            <span
              id="large-plan-toggle-error"
              className="visually-hidden"
              role="status"
            >
              {text(
                language,
                `표시 방식 저장 실패: ${planVisualizationError}`,
                "Couldn't save the display mode.",
              )}
            </span>
          )}
        </div>
      </header>
      {layout.showFilterBar && (
        <div
          className="large-filter-bar"
          role="group"
          aria-label={text(language, "서비스 필터", "Service filter")}
        >
          <button
            type="button"
            className={`large-filter-button ${
              activeFilter === "all" ? "is-active" : ""
            }`}
            aria-pressed={activeFilter === "all"}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={() => onLargeFilterChange("all")}
          >
            {text(language, "전체", "All")}
          </button>
          {enabledList.map((provider) => (
            <button
              key={provider.provider}
              type="button"
              className={`large-filter-button ${
                activeFilter === provider.provider ? "is-active" : ""
              }`}
              aria-pressed={activeFilter === provider.provider}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => onLargeFilterChange(provider.provider)}
            >
              {providerShortName(provider.provider)}
            </button>
          ))}
        </div>
      )}
      <div className="pace-rows">
        {layout.sections.map((section) => {
          const providerState = providersById.get(section.provider);
          if (!providerState) return null;
          const windowsById = new Map(
            providerState.windows.map((window) => [window.id, window]),
          );
          const providerUpdatedAt =
            pace.updatedAtByProvider[providerState.provider] ??
            providerState.lastSuccessfulAt ??
            null;
          const sectionRecovery = recoveryForProvider(providerState);
          const sectionConsent = consentForProvider(providerState);

          return (
            <section
              key={section.provider}
              className={`provider-section ${
                providerState.connection === "stale" ? "is-stale" : ""
              }`}
              aria-label={providerDisplayName(section.provider)}
            >
              {section.showHeader && (
                <div className="provider-section-header">
                  <strong>{providerDisplayName(section.provider)}</strong>
                  <div className="provider-section-meta">
                    <ExtraUsageChip status={providerState.extraUsage} />
                    {providerState.connection === "ready" &&
                      providerState.windows.length > 0 &&
                      providerState.issueCode === "oauthConsentRequired" && (
                        <span
                          className="session-consent-hint"
                          title={consentOutsideSessionHint(language)}
                        >
                          {consentOutsideSessionHint(language)}
                        </span>
                      )}
                    <FreshnessIndicator providerState={providerState} />
                  </div>
                </div>
              )}
              {section.rows.map((row, index) => {
                if (row.kind === "statusBanner") {
                  return (
                    <ProviderStatusRow
                      key={`${section.provider}:status:${index}`}
                      providerState={providerState}
                      recovery={sectionRecovery}
                      consent={sectionConsent}
                    />
                  );
                }
                const window =
                  row.windowId !== null
                    ? windowsById.get(row.windowId)
                    : undefined;
                if (!window) return null;

                switch (row.kind) {
                  case "displayOnly":
                    return <DisplayOnlyRow key={window.id} window={window} />;
                  case "short":
                    return (
                      <ShortPaceRow
                        key={window.id}
                        window={window}
                        pace={paceByWindow.get(window.id)}
                        updatedAt={providerUpdatedAt}
                        extraUsage={providerState.extraUsage}
                      />
                    );
                  case "detail":
                    return (
                      <PaceRow
                        key={window.id}
                        window={window}
                        pace={paceByWindow.get(window.id)}
                        updatedAt={providerUpdatedAt}
                        visualization={planVisualization}
                        extraUsage={providerState.extraUsage}
                      />
                    );
                  case "reserveWaiting":
                  case "reserveAvailable":
                  case "reserveExhausted":
                  case "regularExhausted":
                    return (
                      <LimitStatusRow
                        key={window.id}
                        window={window}
                        status={row.kind}
                      />
                    );
                }
              })}
            </section>
          );
        })}
      </div>
    </div>
  );
}

function App() {
  const [language, setLanguage] = useState<Language>(DEFAULT_LANGUAGE);
  const [usage, setUsage] = useState<UsageViewState>(INITIAL_USAGE_STATE);
  const [pace, setPace] = useState<PaceViewState>(INITIAL_PACE_STATE);
  const [sizeMode, setSizeMode] = useState<OverlaySize>("middle");
  const [savedDisplayProvider, setSavedDisplayProvider] =
    useState<ProviderId>("codex");
  const [largeFilter, setLargeFilter] = useState<LargeProviderFilter>("all");
  const [largePlanVisualization, setLargePlanVisualization] =
    useState<LargePlanVisualization>("deviation");
  const [opacity, setOpacity] = useState(DEFAULT_OVERLAY_OPACITY);
  const [appearancePhase, setAppearancePhase] =
    useState<OverlayAppearancePhase>("committed");
  const [configuredCliPaths, setConfiguredCliPaths] = useState<
    Partial<Record<ProviderId, string | null>>
  >({});
  const [cliActionErrors, setCliActionErrors] = useState<
    Partial<Record<ProviderId, string | null>>
  >({});
  const [cliActionPending, setCliActionPending] = useState<
    Partial<Record<ProviderId, boolean>>
  >({});
  const [consentPending, setConsentPending] = useState<
    Partial<Record<ProviderId, boolean>>
  >({});
  const [consentErrors, setConsentErrors] = useState<
    Partial<Record<ProviderId, string | null>>
  >({});
  const [planVisualizationError, setPlanVisualizationError] = useState<
    string | null
  >(null);
  const [planVisualizationPending, setPlanVisualizationPending] =
    useState(false);
  const [sizeReady, setSizeReady] = useState(false);
  const draggingRef = useRef(false);
  const planVisualizationPendingRef = useRef(false);
  const lastAppearanceUpdateIdRef = useRef(-1);

  const overlayLayoutKey = useMemo(() => {
    const layout = usage.largeLayout;
    const sectionsKey = layout.sections
      .map(
        (section) =>
          `${section.provider}:${section.showHeader ? "h" : "n"}:${section.rows
            .map((row) => `${row.kind}:${row.windowId ?? ""}:${row.height}`)
            .join(",")}`,
      )
      .join("|");
    return `${layout.height}:${layout.showFilterBar ? "f" : "n"}:${layout.activeFilter}:${layout.isEmptyGuide ? "e" : "v"}:${sectionsKey}`;
  }, [usage.largeLayout]);

  const applyAppearanceUpdate = useCallback(
    (update: OverlayAppearanceUpdate) => {
      const appearance = update?.appearance;
      if (
        !Number.isInteger(update?.updateId) ||
        update.updateId <= lastAppearanceUpdateIdRef.current ||
        !Number.isInteger(appearance?.overlayOpacity) ||
        appearance.overlayOpacity < MIN_OVERLAY_OPACITY ||
        appearance.overlayOpacity > 100 ||
        !isLargePlanVisualization(appearance?.largePlanVisualization) ||
        !["preview", "committed", "reverted"].includes(update?.phase)
      ) {
        return;
      }
      lastAppearanceUpdateIdRef.current = update.updateId;
      setOpacity(appearance.overlayOpacity);
      setLargePlanVisualization(appearance.largePlanVisualization);
      setAppearancePhase(update.phase);
    },
    [],
  );

  const startDragging = useCallback(
    (event: React.PointerEvent<HTMLElement>) => {
      if (event.button !== 0) return;
      event.preventDefault();
      event.stopPropagation();
      draggingRef.current = true;
      void getCurrentWindow()
        .startDragging()
        .catch(() => undefined)
        .finally(() => {
          window.setTimeout(() => {
            draggingRef.current = false;
          }, 250);
        });
    },
    [],
  );

  const chooseCli = useCallback(
    async (provider: ProviderId) => {
      const name = providerDisplayName(provider);
      const path = await open({
        multiple: false,
        directory: false,
        title: text(
          language,
          `${name} CLI 실행 파일 선택`,
          `Choose the ${name} CLI executable`,
        ),
      });
      if (typeof path !== "string") return;
      setCliActionPending((current) => ({ ...current, [provider]: true }));
      setCliActionErrors((current) => ({ ...current, [provider]: null }));
      try {
        await invoke<CliInfo>("set_provider_executable", { provider, path });
        setConfiguredCliPaths((current) => ({ ...current, [provider]: path }));
      } catch (error) {
        setCliActionErrors((current) => ({
          ...current,
          [provider]: cliActionErrorMessage(provider, error, language),
        }));
      } finally {
        setCliActionPending((current) => ({ ...current, [provider]: false }));
      }
    },
    [language],
  );

  const useAutomaticCli = useCallback(
    async (provider: ProviderId) => {
      setCliActionPending((current) => ({ ...current, [provider]: true }));
      setCliActionErrors((current) => ({ ...current, [provider]: null }));
      try {
        await invoke("clear_provider_executable", { provider });
        setConfiguredCliPaths((current) => ({ ...current, [provider]: null }));
      } catch (error) {
        setCliActionErrors((current) => ({
          ...current,
          [provider]: cliActionErrorMessage(provider, error, language),
        }));
      } finally {
        setCliActionPending((current) => ({ ...current, [provider]: false }));
      }
    },
    [language],
  );

  const changeLargeFilter = useCallback((filter: LargeProviderFilter) => {
    setLargeFilter(filter);
    void invoke<LargeProviderFilter>("set_large_provider_filter", { filter });
  }, []);

  const openSettings = useCallback(() => {
    void invoke("show_pace_settings");
  }, []);

  const changePlanVisualization = useCallback(
    async (visualization: LargePlanVisualization) => {
      if (planVisualizationPendingRef.current) return;
      planVisualizationPendingRef.current = true;
      setPlanVisualizationPending(true);
      setPlanVisualizationError(null);
      try {
        const update = await invoke<OverlayAppearanceUpdate>(
          "set_large_plan_visualization",
          { largePlanVisualization: visualization },
        );
        applyAppearanceUpdate(update);
      } catch (error) {
        setPlanVisualizationError(String(error));
      } finally {
        planVisualizationPendingRef.current = false;
        setPlanVisualizationPending(false);
      }
    },
    [applyAppearanceUpdate],
  );

  const showContextMenu = useCallback(
    (event: React.MouseEvent<HTMLElement>) => {
      event.preventDefault();
      if (draggingRef.current) return;
      void invoke("show_overlay_context_menu");
    },
    [],
  );

  const showMenuAt = useCallback((position: OverlayMenuPosition) => {
    void invoke("show_overlay_context_menu", { position });
  }, []);

  useEffect(() => {
    void invoke<Language>("get_language").then((value) => {
      if (isLanguage(value)) setLanguage(value);
    });
    void invoke<UsageViewState>("get_usage_view").then(setUsage);
    void invoke<PaceViewState>("get_pace_state").then(setPace);
    void Promise.all([
      invoke<OverlaySize>("get_overlay_size").then((size) => {
        if (isOverlaySize(size)) setSizeMode(size);
      }),
      invoke<OverlayAppearanceUpdate>("get_effective_overlay_appearance").then(
        applyAppearanceUpdate,
      ),
      invoke<ProviderId>("get_display_provider")
        .then((provider) => {
          if (isProviderId(provider)) setSavedDisplayProvider(provider);
        })
        .catch(() => undefined),
      invoke<LargeProviderFilter>("get_large_provider_filter")
        .then((filter) => {
          if (isLargeProviderFilter(filter)) setLargeFilter(filter);
        })
        .catch(() => undefined),
      ...REGISTERED_PROVIDERS.map((provider) =>
        invoke<string | null>("get_provider_executable_preference", {
          provider,
        })
          .then((path) => {
            setConfiguredCliPaths((current) => ({
              ...current,
              [provider]: typeof path === "string" ? path : null,
            }));
          })
          .catch(() => undefined),
      ),
    ]).finally(() => setSizeReady(true));

    const unlistenUsage = listen<UsageViewState>(
      "usage://view-changed",
      (event) => setUsage(event.payload),
    );
    const unlistenOverlaySize = listen<OverlaySize>(
      "ui://overlay-size-changed",
      (event) => {
        if (isOverlaySize(event.payload)) setSizeMode(event.payload);
      },
    );
    const unlistenOverlayAppearance = listen<OverlayAppearanceUpdate>(
      "ui://overlay-appearance-updated",
      (event) => applyAppearanceUpdate(event.payload),
    );
    const unlistenPace = listen<PaceViewState>(
      "pace://state-changed",
      (event) => setPace(event.payload),
    );
    const unlistenLanguage = listen<Language>(
      "ui://language-changed",
      (event) => {
        if (isLanguage(event.payload)) setLanguage(event.payload);
      },
    );
    const unlistenDisplayProvider = listen<ProviderId>(
      "ui://display-provider-changed",
      (event) => {
        if (isProviderId(event.payload)) setSavedDisplayProvider(event.payload);
      },
    );
    const unlistenLargeFilter = listen<LargeProviderFilter>(
      "ui://large-provider-filter-changed",
      (event) => {
        if (isLargeProviderFilter(event.payload)) setLargeFilter(event.payload);
      },
    );
    return () => {
      void unlistenUsage.then((unlisten) => unlisten());
      void unlistenOverlaySize.then((unlisten) => unlisten());
      void unlistenOverlayAppearance.then((unlisten) => unlisten());
      void unlistenPace.then((unlisten) => unlisten());
      void unlistenLanguage.then((unlisten) => unlisten());
      void unlistenDisplayProvider.then((unlisten) => unlisten());
      void unlistenLargeFilter.then((unlisten) => unlisten());
    };
  }, [applyAppearanceUpdate]);

  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  useEffect(() => {
    if (!sizeReady) return;
    void invoke("set_overlay_layout", { size: sizeMode });
  }, [overlayLayoutKey, sizeMode, sizeReady]);

  const displayProvider = useMemo(
    () => resolveDisplayProvider(usage, savedDisplayProvider),
    [usage, savedDisplayProvider],
  );
  const featured = preferredCompactWindow(displayProvider);
  const featuredPace = featured
    ? pace.windows.find((window) => window.windowId === featured.id)
    : undefined;
  const displayProviderUpdatedAt = displayProvider
    ? (pace.updatedAtByProvider[displayProvider.provider] ??
      displayProvider.lastSuccessfulAt ??
      null)
    : null;
  const otherRiskProviders = useMemo(
    () =>
      otherProvidersWithExhaustionRisk(
        usage,
        pace,
        displayProvider?.provider ?? null,
      ),
    [usage, pace, displayProvider],
  );

  const recoveryForProvider = useCallback(
    (providerState: ProviderUsageState): CliRecoveryActions | undefined => {
      if (!canRecoverCli(providerState.connection)) return undefined;
      const provider = providerState.provider;
      return {
        configuredPath: configuredCliPaths[provider] ?? null,
        error: cliActionErrors[provider] ?? null,
        pending: cliActionPending[provider] ?? false,
        choose: () => chooseCli(provider),
        useAutomatic: () => useAutomaticCli(provider),
      };
    },
    [
      chooseCli,
      cliActionErrors,
      cliActionPending,
      configuredCliPaths,
      useAutomaticCli,
    ],
  );

  const grantOAuthConsent = useCallback(
    async (provider: ProviderId) => {
      setConsentPending((current) => ({ ...current, [provider]: true }));
      setConsentErrors((current) => ({ ...current, [provider]: null }));
      try {
        await invoke("set_provider_oauth_consent", {
          provider,
          consented: true,
        });
      } catch (error) {
        setConsentErrors((current) => ({
          ...current,
          [provider]:
            language === "ko" && typeof error === "string"
              ? error
              : text(
                  language,
                  "동의를 저장하지 못했습니다.",
                  "Couldn't save consent.",
                ),
        }));
      } finally {
        setConsentPending((current) => ({ ...current, [provider]: false }));
      }
    },
    [language],
  );

  const consentForProvider = useCallback(
    (providerState: ProviderUsageState): ConsentActions | undefined => {
      if (providerState.connection !== "consent_required") return undefined;
      const provider = providerState.provider;
      return {
        pending: consentPending[provider] ?? false,
        error: consentErrors[provider] ?? null,
        grant: () => grantOAuthConsent(provider),
      };
    },
    [consentErrors, consentPending, grantOAuthConsent],
  );

  const compactRecovery = displayProvider
    ? recoveryForProvider(displayProvider)
    : undefined;

  return (
    <LanguageProvider language={language}>
      <main
        className={`overlay size-${sizeMode} ${
          sizeReady ? "is-size-ready" : ""
        } ${appearancePhase === "preview" ? "is-appearance-previewing" : ""}`}
        style={
          {
            "--overlay-opacity": opacity / 100,
          } as CSSProperties
        }
        data-tauri-drag-region
        onPointerDown={startDragging}
        onContextMenu={showContextMenu}
      >
        {sizeMode === "small" ? (
          <SmallOverlay
            providerState={displayProvider}
            featured={featured}
            pace={featuredPace}
            updatedAt={displayProviderUpdatedAt}
            recovery={compactRecovery}
            onOpenSettings={openSettings}
            onOpenMenu={showMenuAt}
          />
        ) : sizeMode === "middle" ? (
          <MiddleOverlay
            providerState={displayProvider}
            featured={featured}
            pace={featuredPace}
            updatedAt={displayProviderUpdatedAt}
            otherRiskProviders={otherRiskProviders}
            recovery={compactRecovery}
            onOpenSettings={openSettings}
            onOpenMenu={showMenuAt}
          />
        ) : (
          <LargeOverlay
            usage={usage}
            pace={pace}
            largeFilter={largeFilter}
            onLargeFilterChange={changeLargeFilter}
            planVisualization={largePlanVisualization}
            planVisualizationPending={planVisualizationPending}
            planVisualizationError={planVisualizationError}
            onPlanVisualizationChange={(visualization) =>
              void changePlanVisualization(visualization)
            }
            recoveryForProvider={recoveryForProvider}
            consentForProvider={consentForProvider}
            onOpenSettings={openSettings}
            onOpenMenu={showMenuAt}
          />
        )}
      </main>
    </LanguageProvider>
  );
}

export default App;
