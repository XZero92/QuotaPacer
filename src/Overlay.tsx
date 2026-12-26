import {
  type CSSProperties,
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { text, useLanguage } from "./i18n";
import {
  formatWeekdayTime,
  isShortWindow,
  longWindowAction,
  paceGaugeModel,
  paceTone,
  plannedRemainingPercent,
  providerUpdatedAt,
  resetCountdown,
  shortPaceStatus,
  shortWindowVerdict,
  weeklyChipWindow,
  otherWeeklyWarning,
  windowVerdict,
  formatApproximateDuration,
  formatLeadDuration,
  compactWeekdayTime,
  hasConfirmedEarlyExhaustion,
  verdictGlyph,
  observedVerdict,
  verdictPhrase,
  type Verdict,
} from "./pace";
import { PaceGauge } from "./PaceGauge";
import { ProviderIcon } from "./ProviderIcon";
import { laneDrawerHeightFor } from "./LaneDrawer";
import type {
  ExtraUsageStatus,
  LargeLayoutRow,
  PaceViewState,
  PaceWindowView,
  ProviderId,
  ProviderUsageState,
  SettingsSection,
  UsageViewState,
  UsageWindow,
} from "./types";
import {
  consentOutsideSessionHint,
  displayedProviders,
  displayPercent,
  effectiveDisplayProviders,
  extraUsageBadgeLabel,
  extraUsageCostNotice,
  canShowDetails,
  canShowForecast,
  percentText,
  staleTiming,
  isExhausted,
  formatWindowDuration,
  formatWindowLabel,
  hiddenProvidersWithExhaustionRisk,
  isLunaReserve,
  laneWindowLabel,
  localizedConnectionTitle,
  localizedIssueDetail,
  preferredCompactWindow,
  providerDisplayName,
  providersWithExhaustionRisk,
  sessionReportedLabel,
  shortGroupLabel,
  spendManagedDetail,
  staleAgeLabel,
  staleLabel,
  staleReasonLabel,
} from "./usage";

export type OverlaySize = "small" | "middle" | "large";

export interface OverlayMenuPosition {
  x: number;
  y: number;
}

export interface CliRecoveryActions {
  configuredPath: string | null;
  error: string | null;
  pending: boolean;
  choose: () => Promise<void>;
  useAutomatic: () => Promise<void>;
}

export interface ConsentActions {
  pending: boolean;
  error: string | null;
  openSettings: () => Promise<void>;
}

/** Where the Large lane popover should open (see `show_lane_popover`). */
export interface LanePopoverRequest {
  windowId: string;
  /** Lane rect in the overlay's client area (logical px). */
  anchor: { top: number; bottom: number };
  /** Drawer height (174 / 226 / 270 / 322). */
  height: number;
}

export interface OverlayActions {
  openSettings: () => void;
  /** Opens settings scrolled to one section. */
  openSettingsSection: (section: SettingsSection) => void;
  /** Large only: opens/closes the lane popover for a window lane. */
  togglePeek?: (windowId: string) => void;
  /** Large only: places the popover against the open lane (sent on open and
   * whenever the lane moves, e.g. the board scrolls). */
  showLanePopover?: (request: LanePopoverRequest) => void;
  openMenu: (position: OverlayMenuPosition) => void;
  toggleProvider: (provider: ProviderId, visible: boolean) => void;
  recoveryForProvider: (
    providerState: ProviderUsageState,
  ) => CliRecoveryActions | undefined;
  consentForProvider: (
    providerState: ProviderUsageState,
  ) => ConsentActions | undefined;
}

export interface OverlayProps {
  size: OverlaySize;
  usage: UsageViewState;
  pace: PaceViewState;
  /** Saved display set; chips show `saved ∩ enabled` (with the same fallback as Rust). */
  savedDisplayProviders: ProviderId[];
  togglePending?: boolean;
  actions: OverlayActions;
  /** Preview-only: render hover affordances (⋯) as if hovered. */
  forceHover?: boolean;
  /** Large lane whose popover is open (see `peekableWindowIds`). */
  peekWindowId?: string | null;
}

const stopPointer = (event: React.PointerEvent) => event.stopPropagation();

/* ================================================================== */
/* Small shared pieces                                                 */
/* ================================================================== */

function extraUsageShortLabel(status: ExtraUsageStatus, language: "ko" | "en") {
  switch (status) {
    case "active":
      return text(language, "추가 사용량", "Extra usage");
    case "limitReached":
      return text(language, "추가 한도", "Extra limit");
    case "spendManaged":
      return text(language, "지출 한도", "Spend limit");
  }
}

function ExtraUsageChip({
  status,
  compact = false,
}: {
  status: ExtraUsageStatus | null | undefined;
  compact?: boolean;
}) {
  const language = useLanguage();
  const label = extraUsageBadgeLabel(status, language);
  if (!label || !status) return null;
  return (
    <span
      className={`extra-usage-chip status-${status}`}
      title={label}
      aria-label={label}
    >
      {compact ? extraUsageShortLabel(status, language) : label}
    </span>
  );
}

function SessionConsentHint({
  providerState,
}: {
  providerState: ProviderUsageState;
}) {
  const language = useLanguage();
  if (
    providerState.connection !== "ready" ||
    providerState.windows.length === 0 ||
    providerState.issueCode !== "oauthConsentRequired"
  ) {
    return null;
  }
  const hint = consentOutsideSessionHint(language);
  return (
    <span className="session-consent-hint" title={hint} aria-label={hint}>
      {text(language, "상시 갱신 동의", "Consent")}
    </span>
  );
}

export function MoreMenuButton({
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
      onPointerDown={stopPointer}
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

export function OtherProviderRiskDot({
  providers,
  onReveal,
}: {
  providers: ProviderId[];
  onReveal?: () => void;
}) {
  const language = useLanguage();
  if (providers.length === 0) return null;
  const names = providers.map(providerDisplayName).join(", ");
  const label = text(
    language,
    `숨긴 서비스 소진 위험: ${names} · 눌러서 오버레이에 추가`,
    `Exhaustion risk: ${names} · Click to add to overlay`,
  );
  return (
    <button
      type="button"
      className="other-provider-risk-button"
      title={label}
      aria-label={label}
      onPointerDown={stopPointer}
      onClick={onReveal}
    >
      <span className="other-provider-risk-dot" aria-hidden="true" />
    </button>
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
    const compact =
      staleAgeLabel(providerState.lastSuccessfulAt, undefined, language) ??
      reason ??
      text(language, "지연", "Delayed");
    const full = reason
      ? `${staleLabel(providerState.lastSuccessfulAt, undefined, language)} · ${reason}`
      : staleLabel(providerState.lastSuccessfulAt, undefined, language);
    return (
      <span className="freshness is-stale" aria-label={full} title={full}>
        <i aria-hidden="true" />
        <small aria-hidden="true">{compact}</small>
      </span>
    );
  }
  if (
    providerState.connection === "ready" ||
    providerState.connection === "no_limits"
  ) {
    const label = text(language, "최신 사용량", "Latest usage");
    return (
      <span className="freshness" aria-label={label} title={label}>
        <i aria-hidden="true" />
      </span>
    );
  }
  return null;
}

function ProviderMeta({
  providerState,
  compact = false,
}: {
  providerState: ProviderUsageState;
  compact?: boolean;
}) {
  return (
    <>
      <ExtraUsageChip status={providerState.extraUsage} compact={compact} />
      <SessionConsentHint providerState={providerState} />
      <FreshnessIndicator providerState={providerState} />
    </>
  );
}

const GLYPH_TEXT = {
  check: "✓",
  observe: "…",
  borrow: "↗",
} as const;

export function VerdictText({
  verdict,
  withDetail = false,
}: {
  verdict: Verdict;
  withDetail?: boolean;
}) {
  const glyph = verdictGlyph(verdict);
  return (
    <span className={`verdict verdict-${verdict.tone}`}>
      {glyph === "alert" ? (
        <i className="verdict-alert" aria-hidden="true">
          !
        </i>
      ) : glyph !== "none" ? (
        <i className={`verdict-glyph glyph-${glyph}`} aria-hidden="true">
          {GLYPH_TEXT[glyph]}
        </i>
      ) : null}
      <span className="verdict-text">
        {withDetail ? verdictPhrase(verdict) : verdict.text}
      </span>
    </span>
  );
}

/** Universal period tag for dense cells and strips: `5h`, `7d`, `30m`. */
export function periodTag(minutes: number | null) {
  if (minutes === null || minutes <= 0) return "—";
  if (minutes % 1_440 === 0) return `${minutes / 1_440}d`;
  if (minutes % 60 === 0) return `${minutes / 60}h`;
  return `${minutes}m`;
}

/** Unambiguous countdown: `1시간 42분` / `1h 42m`, `2일 3시간` / `2d 3h`, `42분` / `42m`. */
export function compactCountdown(
  resetsAt: number | null,
  updatedAt: number | null,
  language: "ko" | "en",
) {
  if (resetsAt === null || updatedAt === null) return "—";
  return formatLeadDuration(Math.max(0, resetsAt - updatedAt), language);
}

function isSpendManagedOnly(providerState: ProviderUsageState) {
  return (
    providerState.windows.length === 0 &&
    providerState.extraUsage === "spendManaged"
  );
}

function statusTitle(providerState: ProviderUsageState, language: "ko" | "en") {
  if (providerState.issueCode === "waitingForSession")
    return text(language, "첫 세션 수신 대기", "Waiting for session");
  return isSpendManagedOnly(providerState)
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
}

function statusDetail(
  providerState: ProviderUsageState,
  language: "ko" | "en",
  override?: string | null,
) {
  return (
    override ??
    (isSpendManagedOnly(providerState)
      ? spendManagedDetail(language)
      : localizedIssueDetail(
          providerState.provider,
          providerState.connection,
          providerState.issueCode,
          providerState.errorMessage,
          language,
        ))
  );
}

/** Lane/cell label: AGY lanes carry the short model group ("Gemini · 5시간"). */
/* ================================================================== */
/* Empty guide                                                         */
/* ================================================================== */

function EmptyGuide({
  size,
  actions,
}: {
  size: OverlaySize;
  actions: OverlayActions;
}) {
  const language = useLanguage();
  const title = text(
    language,
    "설정에서 서비스를 연결하세요",
    "Connect a service in Settings",
  );
  const actionLabel = text(language, "설정 열기", "Open settings");

  if (size === "small") {
    const compactAction = text(language, "설정 열기", "Settings");
    return (
      <div className="small-card is-empty is-empty-guide" aria-label={title}>
        <div className="small-ring" aria-hidden="true">
          <strong>—</strong>
        </div>
        <div className="small-copy">
          <strong>{text(language, "연결 없음", "No service")}</strong>
          <button
            type="button"
            className="cli-recovery-compact"
            aria-label={actionLabel}
            onPointerDown={stopPointer}
            onClick={() => actions.openSettingsSection("services")}
          >
            {compactAction}
          </button>
        </div>
        <MoreMenuButton onOpen={actions.openMenu} />
      </div>
    );
  }

  if (size === "middle") {
    return (
      <div className="middle-card is-empty-guide">
        <div className="middle-empty">
          <strong>QuotaPacer</strong>
          <small>{title}</small>
        </div>
        <button
          type="button"
          className="soft-button"
          onPointerDown={stopPointer}
          onClick={() => actions.openSettingsSection("services")}
        >
          {actionLabel}
        </button>
        <MoreMenuButton onOpen={actions.openMenu} />
      </div>
    );
  }

  return (
    <div
      className="pace-board is-empty-guide"
      role="region"
      aria-label={text(
        language,
        "QuotaPacer 사용량 안내",
        "QuotaPacer usage guide",
      )}
    >
      <header className="board-header">
        <strong className="board-title">QuotaPacer</strong>
        <div className="board-header-actions">
          <MoreMenuButton onOpen={actions.openMenu} />
        </div>
      </header>
      <div className="empty-guide-body">
        <span className="empty-guide-glyph" aria-hidden="true">
          <svg viewBox="0 0 48 12">
            <rect x="0" y="3" width="48" height="6" rx="3" />
            <rect className="fill" x="0" y="3" width="30" height="6" rx="3" />
          </svg>
        </span>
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
          className="primary-button"
          onPointerDown={stopPointer}
          onClick={() => actions.openSettingsSection("services")}
        >
          {actionLabel}
        </button>
      </div>
    </div>
  );
}

/* ================================================================== */
/* Small                                                               */
/* ================================================================== */

/** One short word that fits inside the 42px ring (inner disc 35px) in KO and EN. */
function ringStatusWord(
  providerState: ProviderUsageState,
  language: "ko" | "en",
) {
  if (isSpendManagedOnly(providerState)) return text(language, "지출", "Spend");
  switch (providerState.connection) {
    case "consent_required":
      return text(language, "조회 설정", "Set up");
    case "starting":
      return "…";
    case "no_limits":
      return "∞";
    case "cli_missing":
    case "cli_unsupported":
      return "CLI";
    case "login_required":
      return text(language, "로그인", "Login");
    case "unsupported_auth":
      return text(language, "인증", "Auth");
    case "disabled":
      return text(language, "꺼짐", "Off");
    default:
      return text(language, "오류", "Error");
  }
}

interface SmallRingModel {
  window: UsageWindow | null;
  /** `5h`, `7d`, `R` — the rail tag under the icon. Empty for status cells. */
  period: string;
  value: number | null;
  remaining: number;
  planned: number | null;
  tone: string;
  risk: boolean;
  weeklyRisk: boolean;
  stale: boolean;
  /** Compact sentence for N≥2 cells (name, window, %, verdict). */
  label: string;
  /** Full sentence for N=1 (countdown, confidence, plan, stale, extras). */
  sentence: string;
}

function smallRingModel(
  providerState: ProviderUsageState,
  pace: PaceViewState,
  updatedAt: number | null,
  language: "ko" | "en",
): SmallRingModel {
  const name = providerDisplayName(providerState.provider);
  const stale = providerState.connection === "stale";
  const featured = preferredCompactWindow(providerState);

  if (!featured) {
    const title = statusTitle(providerState, language);
    const detail = statusDetail(providerState, language);
    const full =
      detail && detail !== title
        ? `${name} · ${title}. ${detail}`
        : `${name} · ${title}`;
    return {
      window: null,
      period: "",
      value: null,
      remaining: 100,
      planned: null,
      tone: "muted",
      risk: false,
      weeklyRisk: false,
      stale,
      label: full,
      sentence: full,
    };
  }

  const warning = otherWeeklyWarning(providerState, featured, pace, language);
  const featuredPace = canShowForecast(featured)
    ? paceFor(pace, featured.id)
    : undefined;
  const short = isShortWindow(featured) && featured.resetsAt !== null;
  const status = shortPaceStatus(featuredPace, featured.resetsAt);
  const risk = short
    ? status === "risk"
    : hasConfirmedEarlyExhaustion(featuredPace, featured.resetsAt);
  const planned =
    stale || isShortWindow(featured)
      ? null
      : plannedRemainingPercent(paceFor(pace, featured.id));
  const remainingText = percentText(featured.remainingPercent);
  const windowName = formatWindowLabel(featured, language);
  const verdict = windowVerdict(featured, featuredPace, updatedAt, language);

  const riskDuration =
    featuredPace?.projectedExhaustionAt !== null &&
    featuredPace?.projectedExhaustionAt !== undefined &&
    updatedAt !== null
      ? formatApproximateDuration(
          featuredPace.projectedExhaustionAt - updatedAt,
          language,
        )
      : null;
  const confidenceSentence =
    status === "collecting"
      ? text(language, "페이스 관측 중입니다", "Pace is being observed")
      : status === "provisional"
        ? text(language, "추세를 확인 중입니다", "The trend is being checked")
        : status === "risk" && riskDuration !== null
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
  const extraLabel = extraUsageBadgeLabel(providerState.extraUsage, language);
  const suffix = `${featured.freshness === "sessionReported" && !isExhausted(featured) ? ` · ${sessionReportedLabel(language)}` : ""}${extraLabel ? ` · ${extraLabel}` : ""}`;
  const planLabel =
    planned === null
      ? ""
      : text(
          language,
          `, 현재 시각 계획 기준 ${Math.round(planned)}% 남음`,
          `, ${Math.round(planned)}% remaining by the current plan`,
        );
  const staleTag = stale
    ? text(language, " · 업데이트 지연", " · update delayed")
    : "";
  const sentence =
    short &&
    !stale &&
    !isExhausted(featured) &&
    verdictGlyph(verdict) !== "none"
      ? text(
          language,
          `${name} ${windowName} 제한은 ${remainingText} 남았습니다. ${resetCountdown(featured.resetsAt, updatedAt, language)}. ${confidenceSentence}.${suffix}`,
          `The ${name} ${windowName} limit has ${remainingText} remaining. ${resetCountdown(featured.resetsAt, updatedAt, language)}. ${confidenceSentence}.${suffix}`,
        )
      : text(
          language,
          `${name} · ${windowName} 제한 ${remainingText} 남음${planLabel} · ${verdictPhrase(verdict)}${staleTag}${suffix}`,
          `${name} · ${windowName} limit, ${remainingText} remaining${planLabel} · ${verdictPhrase(verdict)}${staleTag}${suffix}`,
        );

  return {
    window: featured,
    period: isLunaReserve(featured)
      ? "R"
      : periodTag(featured.windowDurationMins),
    value: displayPercent(featured.remainingPercent),
    remaining: Math.max(0, Math.min(100, featured.remainingPercent ?? 0)),
    planned,
    weeklyRisk: !!warning,
    tone: paceTone(featured, featuredPace),
    risk,
    stale,
    label:
      text(
        language,
        `${name} ${laneWindowLabel(featured, language)} ${remainingText} 남음 · ${verdictPhrase(verdict)}${staleTag}`,
        `${name} ${laneWindowLabel(featured, language)} ${remainingText} remaining · ${verdictPhrase(verdict)}${staleTag}`,
      ) + warning,
    sentence: sentence + warning,
  };
}

/**
 * Small ring cell (option B), identical for N=1 and N≥2: a 14px rail with the
 * official mark over the period tag, and a 42px ring (3.5px stroke) holding the
 * remaining %. Weekly windows add a radial I-shaped plan tick; risk adds a `!`
 * badge and stale a dot. Status cells hold one short word — or, when the provider
 * offers a recovery/consent action, a button with that word — inside a grey ring.
 */
function SmallRingCell({
  providerState,
  model,
  single,
  recovery,
  consent,
}: {
  providerState: ProviderUsageState;
  model: SmallRingModel;
  single: boolean;
  recovery?: CliRecoveryActions;
  consent?: ConsentActions;
}) {
  const language = useLanguage();
  const isStatus = model.window === null;
  const consentAction =
    consent && providerState.connection === "consent_required"
      ? consent
      : undefined;
  const hasAction = isStatus && (recovery || consentAction);

  let center: ReactNode;
  if (isStatus && recovery) {
    const label = recovery.pending
      ? text(language, "CLI 확인 중", "Checking CLI")
      : text(language, "CLI 선택", "Choose CLI");
    center = (
      <button
        type="button"
        className="ring-action"
        aria-label={label}
        title={statusDetail(providerState, language, recovery.error)}
        disabled={recovery.pending}
        aria-busy={recovery.pending || undefined}
        onPointerDown={stopPointer}
        onClick={() => void recovery.choose()}
      >
        {recovery.pending ? "…" : "CLI"}
      </button>
    );
  } else if (isStatus && consentAction) {
    const word = text(language, "설정", "Set up");
    center = (
      <button
        type="button"
        className="ring-action"
        aria-label={`${word} · ${statusTitle(providerState, language)}`}
        title={statusDetail(providerState, language, consentAction.error)}
        disabled={consentAction.pending}
        aria-busy={consentAction.pending || undefined}
        onPointerDown={stopPointer}
        onClick={() => void consentAction.openSettings()}
      >
        {consentAction.pending ? "…" : word}
      </button>
    );
  } else if (isStatus) {
    center = (
      <strong className="ring-word">
        {ringStatusWord(providerState, language)}
      </strong>
    );
  } else {
    center = (
      <strong
        className={`ring-value ${model.value !== null && model.value >= 100 ? "is-three-digit" : ""}`}
      >
        {model.remaining > 0 && model.remaining < 1
          ? "<1"
          : (model.value ?? "—")}
        {model.value !== null && <small>%</small>}
      </strong>
    );
  }

  // N≥2 cells announce themselves; the N=1 card carries the full sentence instead.
  const a11y = single
    ? { title: model.sentence }
    : hasAction
      ? { role: "group", "aria-label": model.label, title: model.label }
      : { role: "img", "aria-label": model.label, title: model.label };

  return (
    <div
      className={`small-ring-cell tone-${model.tone} ${model.stale ? "is-stale" : ""} ${isStatus ? "is-status" : ""}`}
      {...a11y}
    >
      <span
        className={model.weeklyRisk ? "ring-rail weekly-danger" : "ring-rail"}
        aria-hidden="true"
      >
        <ProviderIcon provider={providerState.provider} size={13} />
        {model.period && <span className="ring-period">{model.period}</span>}
        {model.weeklyRisk && <b>7d!</b>}
      </span>
      <span
        className="ring-gauge"
        style={
          {
            "--remaining": model.remaining,
            "--plan-remaining": model.planned ?? 0,
          } as CSSProperties
        }
      >
        {model.planned !== null && (
          <i className="ring-plan-tick" aria-hidden="true" />
        )}
        {model.risk && (
          <span className="small-risk-icon" aria-hidden="true">
            !
          </span>
        )}
        {model.stale && <i className="ring-stale" aria-hidden="true" />}
        <span
          className="ring-center"
          aria-hidden={hasAction ? undefined : true}
        >
          {center}
        </span>
      </span>
    </div>
  );
}

function SmallOverlay({
  usage,
  pace,
  actions,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  actions: OverlayActions;
}) {
  const language = useLanguage();
  const displayed = displayedProviders(usage);
  if (displayed.length === 0) {
    return <EmptyGuide size="small" actions={actions} />;
  }
  const single = displayed.length === 1;
  const cells = displayed.map((providerState) => ({
    providerState,
    model: smallRingModel(
      providerState,
      pace,
      providerUpdatedAt(providerState, pace.updatedAtByProvider),
      language,
    ),
  }));
  const groupLabel = single
    ? cells[0].model.sentence
    : text(language, "서비스별 남은 사용량", "Remaining usage by service");
  return (
    <div
      className={`small-card is-ring ${single ? "is-single" : "is-multi"} ${single ? `tone-${cells[0].model.tone}` : ""}`}
      role="group"
      aria-label={groupLabel}
      style={{ gridTemplateColumns: `repeat(${displayed.length}, 1fr)` }}
    >
      {cells.map(({ providerState, model }) => (
        <SmallRingCell
          key={providerState.provider}
          providerState={providerState}
          model={model}
          single={single}
          recovery={actions.recoveryForProvider(providerState)}
          consent={actions.consentForProvider(providerState)}
        />
      ))}
      <MoreMenuButton onOpen={actions.openMenu} />
    </div>
  );
}

/* ================================================================== */
/* Middle                                                              */
/* ================================================================== */

export function stripTime(
  provider: ProviderUsageState,
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updated: number | null,
  language: "ko" | "en",
  now = Date.now(),
) {
  if (provider.connection === "stale") {
    if (provider.lastSuccessfulAt === null)
      return text(language, "지연", "Late");
    const duration = formatLeadDuration(
      Math.max(0, Math.floor((now / 1000 - provider.lastSuccessfulAt) / 60)) *
        60,
      language,
    );
    return text(language, "지연 ", "Late ") + duration;
  }
  if (
    !isExhausted(window) &&
    hasConfirmedEarlyExhaustion(pace, window.resetsAt) &&
    pace?.projectedExhaustionAt != null &&
    updated !== null
  ) {
    const duration = formatLeadDuration(
      Math.max(
        60,
        Math.round((pace.projectedExhaustionAt - updated) / 300) * 300,
      ),
      language,
    );
    return text(language, "소진 약 ", "Out ~") + duration;
  }
  return (
    text(language, "리셋 ", "Reset ") +
    compactCountdown(window.resetsAt, updated, language)
  );
}

export function singleTiming(
  provider: ProviderUsageState,
  window: UsageWindow,
  updated: number | null,
  language: "ko" | "en",
  full: string,
  now = Date.now(),
) {
  const stale = provider.connection === "stale";
  if (
    stale
      ? window.resetsAt === null || window.resetsAt * 1000 > now
      : isShortWindow(window) && window.resetsAt !== null && updated !== null
  )
    return stripTime(provider, window, undefined, updated, language, now);
  return full;
}

export function buildWeeklyChip(
  providerState: ProviderUsageState,
  representative: UsageWindow | null,
  pace: PaceViewState,
  language: "ko" | "en",
) {
  const weekly = weeklyChipWindow(providerState, representative);
  if (!weekly || weekly.id === representative?.id) return null;
  const weeklyPace = canShowForecast(weekly)
    ? paceFor(pace, weekly.id)
    : undefined;
  const risk =
    (weekly.freshness !== "stale" && isExhausted(weekly)) ||
    hasConfirmedEarlyExhaustion(weeklyPace, weekly.resetsAt);
  const overPlan = paceTone(weekly, weeklyPace) === "warning";
  const state = risk ? "risk" : overPlan ? "over" : "ok";
  const value = percentText(weekly.remainingPercent);
  const action = longWindowAction(weekly, weeklyPace, language);
  const label = text(
    language,
    `주간 ${value} 남음 · ${verdictPhrase(action)}`,
    `Weekly ${value} remaining · ${verdictPhrase(action)}`,
  );
  const at =
    risk && !isExhausted(weekly) ? weeklyPace?.projectedExhaustionAt : null;
  const outAt = at == null ? null : compactWeekdayTime(at, language);
  const name = providerDisplayName(providerState.provider);
  const announcement = risk
    ? text(
        language,
        name + " 주간 한도 소진 경고",
        name + " weekly limit warning",
      )
    : null;
  return { state, value, label, outAt, announcement };
}

function WeeklyChip({ chip }: { chip: ReturnType<typeof buildWeeklyChip> }) {
  if (!chip)
    return <span className="weekly-chip is-placeholder" aria-hidden="true" />;
  const { state, value, label, outAt, announcement } = chip;
  return (
    <>
      <span className="visually-hidden" aria-live="polite">
        {announcement}
      </span>
      <span
        className={"weekly-chip state-" + state + (outAt ? " has-time" : "")}
        aria-hidden="true"
        title={label}
      >
        <span className="weekly-chip-key">7d</span>
        <span className="weekly-chip-value">{value}</span>
        {state === "risk" && (
          <i className="weekly-chip-alert" aria-hidden="true">
            !
          </i>
        )}
        {outAt && <span className="weekly-chip-time">{outAt}</span>}
      </span>
    </>
  );
}

function MiddleLane({
  providerState,
  pace,
  recovery,
  consent,
}: {
  providerState: ProviderUsageState;
  pace: PaceViewState;
  recovery?: CliRecoveryActions;
  consent?: ConsentActions;
}) {
  const language = useLanguage();
  const featured = preferredCompactWindow(providerState);
  const updatedAt = providerUpdatedAt(providerState, pace.updatedAtByProvider);
  const name = providerDisplayName(providerState.provider);
  const isStale = providerState.connection === "stale";

  const weeklyChip = featured
    ? buildWeeklyChip(providerState, featured, pace, language)
    : null;
  const identity = (
    <span className="lane-title">
      <ProviderIcon provider={providerState.provider} size={14} />
      <strong>{name}</strong>
      {featured && (
        <>
          <span className="sep" aria-hidden="true">
            ·
          </span>
          <span>
            {weeklyChip?.outAt
              ? periodTag(featured.windowDurationMins)
              : laneWindowLabel(featured, language)}
          </span>
        </>
      )}
    </span>
  );

  if (!featured) {
    const title = statusTitle(providerState, language);
    const detail = statusDetail(
      providerState,
      language,
      consent?.error ?? recovery?.error,
    );
    const consentAction =
      consent && providerState.connection === "consent_required"
        ? consent
        : undefined;
    return (
      <div
        className="middle-lane is-status is-single"
        aria-label={`${name} · ${title}`}
      >
        <span className="lane-title">
          <ProviderIcon provider={providerState.provider} size={14} />
          <strong>{name}</strong>
          <span className="sep" aria-hidden="true">
            ·
          </span>
          <span className="lane-status-title">{title}</span>
        </span>
        <div className="lane-main">
          <small className="lane-meta lane-status-detail" title={detail}>
            {detail}
          </small>
        </div>
        {consentAction ? (
          <button
            type="button"
            className="primary-button lane-action"
            disabled={consentAction.pending}
            onPointerDown={stopPointer}
            onClick={() => void consentAction.openSettings()}
          >
            {consentAction.pending
              ? text(language, "여는 중", "Opening")
              : text(language, "조회 설정", "Set up")}
          </button>
        ) : recovery ? (
          <button
            type="button"
            className="soft-button lane-action"
            disabled={recovery.pending}
            onPointerDown={stopPointer}
            onClick={() => void recovery.choose()}
          >
            {recovery.pending
              ? text(language, "확인 중", "Checking")
              : providerState.connection === "cli_unsupported"
                ? text(language, "다른 CLI", "Other CLI")
                : text(language, "CLI 선택", "Choose CLI")}
          </button>
        ) : (
          <span className="weekly-chip is-placeholder" aria-hidden="true" />
        )}
      </div>
    );
  }

  const featuredPace = canShowForecast(featured)
    ? paceFor(pace, featured.id)
    : undefined;
  const model = paceGaugeModel(featured, featuredPace);
  const verdict = representativeVerdict(
    featured,
    featuredPace,
    updatedAt,
    language,
  );
  const staleReason = staleReasonLabel(providerState.issueCode, language);
  const timing = isStale
    ? staleTiming(
        featured,
        providerState.lastSuccessfulAt,
        language,
        undefined,
        staleReason,
      )
    : isShortWindow(featured)
      ? resetCountdown(featured.resetsAt, updatedAt, language)
      : featured.resetsAt === null
        ? text(language, "리셋 시각 미정", "Reset time unknown")
        : text(
            language,
            `${formatWeekdayTime(featured.resetsAt, language)} 리셋`,
            `Resets ${formatWeekdayTime(featured.resetsAt, language)}`,
          );
  const value = percentText(featured.remainingPercent);

  const extraLabel = extraUsageBadgeLabel(providerState.extraUsage, language);
  const gaugeLabel = [
    text(
      language,
      `${name} ${laneWindowLabel(featured, language)} ${value} 남음`,
      `${name} ${laneWindowLabel(featured, language)} ${value} remaining`,
    ),
    verdictPhrase(verdict),
    timing,
    extraLabel,
    weeklyChip?.label,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div className={`middle-lane is-single ${isStale ? "is-stale" : ""}`}>
      {identity}
      <div className="lane-main">
        <div className="lane-gauge-row">
          <PaceGauge model={model} size="thin" label={gaugeLabel} />
          <strong className={`lane-value tone-text-${model.tone}`}>
            {value}
          </strong>
        </div>
        <small className="lane-meta" title={gaugeLabel}>
          <VerdictText verdict={verdict} withDetail />
          {!(verdict.tone === "warn" && verdict.detail) && (
            <>
              <span className="sep" aria-hidden="true">
                ·
              </span>
              <span className={isStale ? "is-stale-text" : ""}>
                {singleTiming(
                  providerState,
                  featured,
                  updatedAt,
                  language,
                  timing,
                )}
              </span>
            </>
          )}
        </small>
      </div>
      <WeeklyChip chip={weeklyChip} />
    </div>
  );
}

function representativeVerdict(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
  language: "ko" | "en",
): Verdict {
  const observation = observedVerdict(window, language);
  if (observation) return observation;
  if (isLunaReserve(window)) {
    return {
      text: text(language, "Reserve 사용 중", "Reserve in use"),
      tone: "ok",
      alert: false,
    };
  }
  return isShortWindow(window)
    ? shortWindowVerdict(window, pace, updatedAt, language)
    : longWindowAction(window, pace, language);
}

/**
 * One 36px row per provider when two or more are shown:
 * `[icon] 5h ▬▬▬▬ 62% Reset 1h 42m [7d 33%]`. The full sentence lives in the row's
 * accessible name and tooltip.
 */
function MiddleStrip({
  providerState,
  pace,
  recovery,
  consent,
}: {
  providerState: ProviderUsageState;
  pace: PaceViewState;
  recovery?: CliRecoveryActions;
  consent?: ConsentActions;
}) {
  const language = useLanguage();
  const featured = preferredCompactWindow(providerState);
  const updatedAt = providerUpdatedAt(providerState, pace.updatedAtByProvider);
  const name = providerDisplayName(providerState.provider);
  const isStale = providerState.connection === "stale";
  const icon = (
    <span className="strip-icon">
      <ProviderIcon provider={providerState.provider} size={14} />
    </span>
  );

  if (!featured) {
    const title = statusTitle(providerState, language);
    const detail = statusDetail(
      providerState,
      language,
      consent?.error ?? recovery?.error,
    );
    const label = `${name} · ${title}. ${detail}`;
    const consentAction =
      consent && providerState.connection === "consent_required"
        ? consent
        : undefined;
    return (
      <div
        className="middle-strip is-status"
        role="group"
        aria-label={label}
        title={label}
      >
        {icon}
        <strong className="strip-status">{title}</strong>
        {consentAction ? (
          <button
            type="button"
            className="primary-button strip-action"
            disabled={consentAction.pending}
            onPointerDown={stopPointer}
            onClick={() => void consentAction.openSettings()}
          >
            {consentAction.pending
              ? text(language, "여는 중", "Opening")
              : text(language, "조회 설정", "Set up")}
          </button>
        ) : recovery ? (
          <button
            type="button"
            className="soft-button strip-action"
            disabled={recovery.pending}
            onPointerDown={stopPointer}
            onClick={() => void recovery.choose()}
          >
            {recovery.pending
              ? text(language, "확인 중", "Checking")
              : providerState.connection === "cli_unsupported"
                ? text(language, "다른 CLI", "Other CLI")
                : text(language, "CLI 선택", "Choose CLI")}
          </button>
        ) : (
          <span className="weekly-chip is-placeholder" aria-hidden="true" />
        )}
      </div>
    );
  }

  const featuredPace = canShowForecast(featured)
    ? paceFor(pace, featured.id)
    : undefined;
  const model = paceGaugeModel(featured, featuredPace);
  const verdict = representativeVerdict(
    featured,
    featuredPace,
    updatedAt,
    language,
  );
  const value = percentText(featured.remainingPercent);
  const windowName = laneWindowLabel(featured, language);
  const countdown = compactCountdown(featured.resetsAt, updatedAt, language);
  const resetSentence = isStale
    ? staleLabel(providerState.lastSuccessfulAt, undefined, language)
    : featured.resetsAt === null
      ? text(language, "리셋 시각 미정", "Reset time unknown")
      : text(language, `${countdown} 후 리셋`, `Resets in ${countdown}`);
  const weeklyChip = buildWeeklyChip(providerState, featured, pace, language);
  const extraLabel = extraUsageBadgeLabel(providerState.extraUsage, language);
  const label = [
    text(
      language,
      `${name} ${windowName} ${value} 남음`,
      `${name} ${windowName} ${value} remaining`,
    ),
    verdictPhrase(verdict),
    resetSentence,
    extraLabel,
    weeklyChip?.label,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div
      className={`middle-strip ${isStale ? "is-stale" : ""}`}
      role="group"
      aria-label={label}
      title={label}
    >
      {icon}
      <span className="strip-period" aria-hidden="true">
        {isLunaReserve(featured) ? "R" : periodTag(featured.windowDurationMins)}
      </span>
      <div aria-hidden="true">
        <PaceGauge model={model} size="thin" />
      </div>
      <strong
        className={`strip-value tone-text-${model.tone}`}
        aria-hidden="true"
      >
        {verdict.alert && <i className="verdict-alert">!</i>}
        {value}
      </strong>
      <span
        className={`strip-countdown ${isStale ? "is-stale-text" : ""}`}
        aria-hidden="true"
      >
        {stripTime(providerState, featured, featuredPace, updatedAt, language)}
      </span>
      <WeeklyChip chip={weeklyChip} />
    </div>
  );
}

function MiddleOverlay({
  usage,
  pace,
  actions,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  actions: OverlayActions;
}) {
  const displayed = displayedProviders(usage);
  const hiddenRisk = useMemo(
    () =>
      hiddenProvidersWithExhaustionRisk(
        usage,
        pace,
        displayed.map((provider) => provider.provider),
      ),
    [usage, pace, displayed],
  );
  if (displayed.length === 0) {
    return <EmptyGuide size="middle" actions={actions} />;
  }
  const single = displayed.length === 1;
  return (
    <div
      className={`middle-card ${single ? "is-single" : "is-multi"}`}
      style={
        {
          "--lane-height": `${usage.layout.middle.laneHeight}px`,
        } as CSSProperties
      }
    >
      {displayed.map((providerState) =>
        single ? (
          <MiddleLane
            key={providerState.provider}
            providerState={providerState}
            pace={pace}
            recovery={actions.recoveryForProvider(providerState)}
            consent={actions.consentForProvider(providerState)}
          />
        ) : (
          <MiddleStrip
            key={providerState.provider}
            providerState={providerState}
            pace={pace}
            recovery={actions.recoveryForProvider(providerState)}
            consent={actions.consentForProvider(providerState)}
          />
        ),
      )}
      <div className="middle-gutter">
        <MoreMenuButton onOpen={actions.openMenu} />
        <OtherProviderRiskDot
          providers={hiddenRisk}
          onReveal={() => {
            for (const provider of hiddenRisk) {
              actions.toggleProvider(provider, true);
            }
          }}
        />
      </div>
    </div>
  );
}

/* ================================================================== */
/* Large — Pace Board                                                  */
/* ================================================================== */

function ProviderChips({
  usage,
  pace,
  savedDisplayProviders,
  pending,
  onToggle,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  savedDisplayProviders: ProviderId[];
  pending: boolean;
  onToggle: (provider: ProviderId, visible: boolean) => void;
}) {
  const language = useLanguage();
  const enabled = usage.layout.enabledProviders;
  const visible = effectiveDisplayProviders(savedDisplayProviders, enabled);
  const risky = providersWithExhaustionRisk(usage, pace);
  return (
    <div
      className="provider-chips"
      role="group"
      aria-label={text(language, "표시할 서비스", "Services to show")}
    >
      {enabled.map((provider) => {
        const active = visible.includes(provider);
        const locked = active && visible.length === 1;
        const hiddenRisk = !active && risky.includes(provider);
        const name = providerDisplayName(provider);
        const parts = [
          name,
          active
            ? text(language, "표시 중", "shown")
            : text(language, "숨김", "hidden"),
        ];
        if (locked)
          parts.push(
            text(language, "마지막 표시 서비스", "last visible service"),
          );
        if (hiddenRisk)
          parts.push(text(language, "소진 위험", "exhaustion risk"));
        const label = parts.join(" · ");
        return (
          <button
            key={provider}
            type="button"
            className={`provider-chip ${active ? "is-active" : ""} ${locked ? "is-locked" : ""}`}
            data-provider={provider}
            aria-pressed={active}
            aria-disabled={locked || undefined}
            aria-label={label}
            title={label}
            disabled={pending && !locked}
            onPointerDown={stopPointer}
            onClick={() => {
              if (locked) return;
              onToggle(provider, !active);
            }}
          >
            <ProviderIcon provider={provider} size={14} />
            {hiddenRisk && <i className="chip-risk-dot" aria-hidden="true" />}
          </button>
        );
      })}
    </div>
  );
}

function LaneShell({
  className = "",
  label,
  title,
  verdict,
  meta,
  metaTone = "muted",
  value,
  valueTone,
  gauge,
  ariaLabel,
  accessory,
  windowId,
}: {
  className?: string;
  label: ReactNode;
  title?: string;
  verdict?: Verdict | null;
  meta?: string | null;
  metaTone?: "muted" | "warn" | "danger";
  value: string;
  valueTone: string;
  gauge: ReactNode;
  ariaLabel: string;
  /** Trailing control on the first row (the lane popover chevron). */
  accessory?: ReactNode;
  /** Lets the board find the lane to anchor the popover to. */
  windowId?: string;
}) {
  return (
    <article
      className={`board-lane ${className}`}
      aria-label={ariaLabel}
      title={title}
      data-window-id={windowId}
    >
      <div className="lane-line">
        <strong className="lane-label">{label}</strong>
        {verdict && <VerdictText verdict={verdict} />}
        <strong className={`lane-value tone-text-${valueTone}`}>{value}</strong>
        {accessory}
      </div>
      <div className="lane-gauge-line">
        {gauge}
        {meta && (
          <small className={`lane-aside tone-${metaTone}`}>{meta}</small>
        )}
      </div>
    </article>
  );
}

/** Lanes with a reset-based forecast can open the lane popover. */
function isPeekableRow(row: LargeLayoutRow) {
  return row.kind === "short" || row.kind === "detail";
}

/** Window ids whose Large lane can open the lane popover right now. */
export function peekableWindowIds(usage: UsageViewState): Set<string> {
  const ids = new Set<string>();
  for (const section of usage.layout.large.sections) {
    for (const row of section.rows) {
      if (
        isPeekableRow(row) &&
        row.windowId &&
        usage.providers.some((p) =>
          p.windows.some((w) => w.id === row.windowId && canShowDetails(w)),
        )
      )
        ids.add(row.windowId);
    }
  }
  return ids;
}

function PeekToggle({
  label,
  expanded,
  onToggle,
}: {
  label: string;
  expanded: boolean;
  onToggle: () => void;
}) {
  const language = useLanguage();
  const name = text(language, "자세히 보기", "Show details");
  return (
    <button
      type="button"
      className={`peek-toggle ${expanded ? "is-expanded" : ""}`}
      aria-expanded={expanded}
      aria-label={`${label} ${name}`}
      title={name}
      onPointerDown={stopPointer}
      onClick={onToggle}
    >
      <svg viewBox="0 0 12 12" aria-hidden="true">
        <path d="M3 4.5 6 7.5 9 4.5" />
      </svg>
    </button>
  );
}

function WindowLane({
  row,
  window,
  pace,
  updatedAt,
  extraUsage,
  peekExpanded = false,
  onTogglePeek,
}: {
  row: LargeLayoutRow;
  window: UsageWindow;
  pace: PaceWindowView | undefined;
  updatedAt: number | null;
  extraUsage?: ExtraUsageStatus | null;
  peekExpanded?: boolean;
  onTogglePeek?: () => void;
}) {
  const language = useLanguage();
  const label = laneWindowLabel(window, language);
  const value = percentText(window.remainingPercent);
  const model = paceGaugeModel(window, pace);
  const resetAt =
    window.resetsAt === null
      ? null
      : formatWeekdayTime(window.resetsAt, language);

  let verdict: Verdict | null;
  let meta: string | null;
  let metaTone: "muted" | "warn" | "danger" = "muted";
  switch (row.kind) {
    case "short":
      verdict = shortWindowVerdict(window, pace, updatedAt, language);
      meta =
        window.resetsAt === null || updatedAt === null
          ? text(language, "리셋 미정", "Reset unknown")
          : text(
              language,
              `${compactCountdown(window.resetsAt, updatedAt, language)} 후`,
              `in ${compactCountdown(window.resetsAt, updatedAt, language)}`,
            );
      break;
    case "detail": {
      verdict = longWindowAction(window, pace, language);
      if (verdict.detail) {
        meta = verdict.detail;
        metaTone = verdict.tone === "danger" ? "danger" : "warn";
      } else {
        meta = resetAt;
      }
      break;
    }
    case "displayOnly":
      verdict = {
        text: text(language, "리셋 시각 미정", "Reset time unknown"),
        tone: "muted",
        alert: false,
        glyph: "none",
      };
      meta = text(language, "예측 없음", "No forecast");
      break;
    case "reserveAvailable":
      verdict = {
        text: text(language, "사용 중", "In use"),
        tone: "ok",
        alert: false,
      };
      meta = text(language, "Luna 전용", "Luna only");
      break;
    case "reserveExhausted":
      verdict = {
        text: text(language, "소진", "Exhausted"),
        tone: "danger",
        alert: true,
      };
      meta = resetAt;
      break;
    default:
      verdict = null;
      meta = null;
  }
  if (window.freshness === "stale") {
    verdict = observedVerdict(window, language);
    meta = staleTiming(window, updatedAt, language);
    metaTone = "muted";
  } else if (isExhausted(window) && !isLunaReserve(window)) {
    verdict = observedVerdict(window, language);
    if (extraUsage === "active") {
      const notice = extraUsageCostNotice(language);
      meta = resetAt
        ? text(
            language,
            `${notice} · ${resetAt} 리셋`,
            `${notice} · Resets ${resetAt}`,
          )
        : notice;
    }
  } else if (window.freshness === "sessionReported" && verdict) {
    verdict = {
      text: sessionReportedLabel(language),
      tone: "muted",
      alert: false,
      glyph: "none",
    };
  }
  const ariaLabel = [
    text(language, `${label}, ${value} 남음`, `${label}, ${value} remaining`),
    verdict ? verdictPhrase(verdict) : null,
    meta && meta !== verdict?.detail ? meta : null,
  ]
    .filter(Boolean)
    .join(". ");

  return (
    <LaneShell
      className={`lane-${row.kind} ${peekExpanded ? "is-peek-open" : ""}`}
      windowId={window.id}
      label={label}
      title={ariaLabel}
      verdict={verdict}
      meta={meta}
      metaTone={metaTone}
      value={value}
      valueTone={model.tone}
      ariaLabel={ariaLabel}
      gauge={<PaceGauge model={model} size="regular" />}
      accessory={
        onTogglePeek && canShowDetails(window) && isPeekableRow(row) ? (
          <PeekToggle
            label={label}
            expanded={peekExpanded}
            onToggle={onTogglePeek}
          />
        ) : null
      }
    />
  );
}

function StatusLane({
  providerState,
  recovery,
  consent,
}: {
  providerState: ProviderUsageState;
  recovery?: CliRecoveryActions;
  consent?: ConsentActions;
}) {
  const language = useLanguage();
  const missing = providerState.connection === "cli_missing";
  const title = missing
    ? text(language, "CLI를 찾지 못함", "CLI not found")
    : statusTitle(providerState, language);
  const detail =
    missing && !recovery?.error
      ? recovery?.configuredPath
        ? text(
            language,
            "자동 탐지로 복귀하거나 파일을 선택하세요.",
            "Try auto-detect or pick a file.",
          )
        : text(
            language,
            "설치 후 새로고침하세요.",
            "Install the CLI, then refresh.",
          )
      : statusDetail(
          providerState,
          language,
          consent?.error ?? recovery?.error,
        );
  const detailId = `status-detail-${providerState.provider}`;
  return (
    <article
      className={`board-lane status-lane connection-${providerState.connection}`}
      aria-label={`${providerDisplayName(providerState.provider)} · ${title}`}
      aria-describedby={detailId}
      title={detail}
    >
      <span className="status-glyph" aria-hidden="true" />
      <div className="status-copy">
        <strong>{title}</strong>
        <small id={detailId}>{detail}</small>
      </div>
      {consent && providerState.connection === "consent_required" && (
        <div className="status-actions">
          <button
            type="button"
            className="primary-button"
            aria-describedby={detailId}
            disabled={consent.pending}
            onPointerDown={stopPointer}
            onClick={() => void consent.openSettings()}
          >
            {consent.pending
              ? text(language, "여는 중", "Opening")
              : text(language, "조회 설정", "Set up")}
          </button>
        </div>
      )}
      {recovery && (
        <div className="status-actions">
          <button
            type="button"
            className="soft-button"
            disabled={recovery.pending}
            onPointerDown={stopPointer}
            onClick={() => void recovery.choose()}
          >
            {recovery.pending
              ? text(language, "확인 중", "Checking")
              : text(language, "파일 선택", "Pick file")}
          </button>
          {recovery.configuredPath && (
            <button
              type="button"
              className="ghost-button"
              disabled={recovery.pending}
              onPointerDown={stopPointer}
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

function FootnoteRow({
  row,
  windowsById,
}: {
  row: LargeLayoutRow;
  windowsById: Map<string, UsageWindow>;
}) {
  const language = useLanguage();
  const window = row.windowId ? windowsById.get(row.windowId) : undefined;
  let body: string;
  let tone = "muted";
  switch (row.kind) {
    case "reserveWaiting":
      body = text(
        language,
        `Luna Reserve 대기 · ${percentText(window?.remainingPercent)}`,
        `Luna Reserve standing by · ${percentText(window?.remainingPercent)}`,
      );
      break;
    case "regularExhausted": {
      const name = window
        ? formatWindowDuration(window.windowDurationMins, language)
        : "";
      const reset =
        window?.resetsAt !== null && window?.resetsAt !== undefined
          ? formatWeekdayTime(window.resetsAt, language)
          : null;
      body = reset
        ? text(
            language,
            `${name} 소진 · ${reset} 리셋`,
            `${name} exhausted · resets ${reset}`,
          )
        : text(language, `${name} 소진`, `${name} exhausted`);
      tone = "warn";
      break;
    }
    case "unusedGroup":
      body = text(
        language,
        `${shortGroupLabel(row.groupLabel ?? "")} 모델 · 미사용`,
        `${shortGroupLabel(row.groupLabel ?? "")} models · unused`,
      );
      break;
    default:
      body = "";
  }
  return (
    <div
      className={`board-footnote footnote-${row.kind} tone-${tone}`}
      title={body}
    >
      <i aria-hidden="true" />
      <span>{body}</span>
    </div>
  );
}

function LargeOverlay({
  usage,
  pace,
  savedDisplayProviders,
  togglePending,
  actions,
  peekWindowId = null,
}: {
  usage: UsageViewState;
  pace: PaceViewState;
  savedDisplayProviders: ProviderId[];
  togglePending: boolean;
  actions: OverlayActions;
  peekWindowId?: string | null;
}) {
  const language = useLanguage();
  const layout = usage.layout.large;
  const providersById = useMemo(
    () =>
      new Map(usage.providers.map((provider) => [provider.provider, provider])),
    [usage.providers],
  );
  const paceByWindow = useMemo(
    () => new Map(pace.windows.map((window) => [window.windowId, window])),
    [pace.windows],
  );
  const scrollRef = useRef<HTMLDivElement>(null);
  const [scrollState, setScrollState] = useState({ top: false, bottom: false });
  const updateScrollState = useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;
    const top = element.scrollTop > 2;
    const bottom =
      element.scrollHeight - element.clientHeight - element.scrollTop > 2;
    setScrollState((current) =>
      current.top === top && current.bottom === bottom
        ? current
        : { top, bottom },
    );
  }, []);
  const scrollable = layout.contentHeight > layout.height + 0.5;
  useEffect(() => {
    updateScrollState();
  }, [updateScrollState, layout.contentHeight, layout.height]);

  // The popover is a separate window drawn over this column, right under (or
  // above) the open lane; the overlay itself never changes size for it.
  const drawerHeight = peekWindowId
    ? laneDrawerHeightFor(usage, pace, peekWindowId)
    : 0;
  const showLanePopover = actions.showLanePopover;
  const placePopover = useCallback(
    (reveal: boolean) => {
      if (!peekWindowId || drawerHeight <= 0 || !showLanePopover) return;
      const lane = [
        ...(scrollRef.current?.querySelectorAll<HTMLElement>(
          "[data-window-id]",
        ) ?? []),
      ].find((element) => element.dataset.windowId === peekWindowId);
      if (!lane) return;
      // Near the 520px cap the board scrolls: bring the lane into view first.
      if (reveal) lane.scrollIntoView?.({ block: "nearest" });
      const rect = lane.getBoundingClientRect();
      showLanePopover({
        windowId: peekWindowId,
        anchor: { top: rect.top, bottom: rect.bottom },
        height: drawerHeight,
      });
    },
    [drawerHeight, peekWindowId, showLanePopover],
  );
  useLayoutEffect(() => {
    placePopover(true);
  }, [placePopover, layout.contentHeight, layout.height]);
  const onBoardScroll = useCallback(() => {
    updateScrollState();
    placePopover(false);
  }, [placePopover, updateScrollState]);

  if (layout.isEmptyGuide || layout.sections.length === 0) {
    return <EmptyGuide size="large" actions={actions} />;
  }

  const promoted =
    layout.sections.length === 1 && !layout.sections[0].showHeader
      ? providersById.get(layout.sections[0].provider)
      : undefined;

  return (
    <div
      className={`pace-board ${promoted?.connection === "stale" ? "is-stale" : ""}`}
      role="region"
      aria-label={text(
        language,
        "QuotaPacer 페이스 보드",
        "QuotaPacer pace board",
      )}
    >
      <header className="board-header">
        <strong className="board-title">QuotaPacer</strong>
        {layout.showProviderChips && (
          <ProviderChips
            usage={usage}
            pace={pace}
            savedDisplayProviders={savedDisplayProviders}
            pending={togglePending}
            onToggle={actions.toggleProvider}
          />
        )}
        <div className="board-header-meta">
          {promoted && (
            <>
              {!layout.showProviderChips && (
                <span className="board-provider-name">
                  <ProviderIcon provider={promoted.provider} size={14} />
                  {providerDisplayName(promoted.provider)}
                </span>
              )}
              <ProviderMeta
                providerState={promoted}
                compact={layout.showProviderChips}
              />
            </>
          )}
        </div>
        <div className="board-header-actions">
          <MoreMenuButton onOpen={actions.openMenu} />
        </div>
      </header>
      <div
        ref={scrollRef}
        className={`board-body ${scrollable ? "is-scrollable" : ""} ${
          scrollState.bottom ? "has-more-below" : ""
        } ${scrollState.top ? "has-more-above" : ""}`}
        onScroll={onBoardScroll}
      >
        {layout.sections.map((section) => {
          const providerState = providersById.get(section.provider);
          if (!providerState) return null;
          const windowsById = new Map(
            providerState.windows.map((window) => [window.id, window]),
          );
          const updatedAt = providerUpdatedAt(
            providerState,
            pace.updatedAtByProvider,
          );
          return (
            <section
              key={section.provider}
              className={`board-block ${providerState.connection === "stale" ? "is-stale" : ""}`}
              aria-label={providerDisplayName(section.provider)}
            >
              {section.showHeader && (
                <div className="block-header">
                  <strong className="block-name">
                    <ProviderIcon provider={section.provider} size={13} />
                    {providerDisplayName(section.provider)}
                  </strong>
                  <div className="block-meta">
                    <ProviderMeta providerState={providerState} />
                  </div>
                </div>
              )}
              {section.rows.map((row, index) => {
                if (row.kind === "statusBanner") {
                  return (
                    <StatusLane
                      key={`${section.provider}:status:${index}`}
                      providerState={providerState}
                      recovery={actions.recoveryForProvider(providerState)}
                      consent={actions.consentForProvider(providerState)}
                    />
                  );
                }
                if (
                  row.kind === "reserveWaiting" ||
                  row.kind === "regularExhausted" ||
                  row.kind === "unusedGroup"
                ) {
                  return (
                    <FootnoteRow
                      key={`${row.kind}:${row.windowIds.join(",")}`}
                      row={row}
                      windowsById={windowsById}
                    />
                  );
                }
                const window = row.windowId
                  ? windowsById.get(row.windowId)
                  : undefined;
                if (!window) return null;
                const togglePeek = actions.togglePeek;
                return (
                  <WindowLane
                    key={window.id}
                    row={row}
                    window={window}
                    pace={
                      canShowForecast(window)
                        ? paceByWindow.get(window.id)
                        : undefined
                    }
                    updatedAt={updatedAt}
                    extraUsage={providerState.extraUsage}
                    peekExpanded={window.id === peekWindowId}
                    onTogglePeek={
                      togglePeek ? () => togglePeek(window.id) : undefined
                    }
                  />
                );
              })}
            </section>
          );
        })}
      </div>
    </div>
  );
}

/* ================================================================== */
/* Surface                                                             */
/* ================================================================== */

function paceFor(pace: PaceViewState, windowId: string) {
  return pace.windows.find((window) => window.windowId === windowId);
}

export function overlayDimensions(size: OverlaySize, usage: UsageViewState) {
  const layout = usage.layout;
  if (size === "small")
    return { width: layout.small.width, height: layout.small.height };
  if (size === "middle")
    return { width: layout.middle.width, height: layout.middle.height };
  return {
    width: layout.large.width,
    height: layout.large.height,
  };
}

export function OverlaySurface({
  size,
  usage,
  pace,
  savedDisplayProviders,
  togglePending = false,
  actions,
  peekWindowId = null,
}: OverlayProps) {
  if (size === "small") {
    return <SmallOverlay usage={usage} pace={pace} actions={actions} />;
  }
  if (size === "middle") {
    return <MiddleOverlay usage={usage} pace={pace} actions={actions} />;
  }
  return (
    <LargeOverlay
      usage={usage}
      pace={pace}
      savedDisplayProviders={savedDisplayProviders}
      togglePending={togglePending}
      actions={actions}
      peekWindowId={peekWindowId}
    />
  );
}
