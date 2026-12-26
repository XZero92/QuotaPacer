import { describe, expect, it } from "vitest";
import rawFixture from "../test-fixtures/overlay-contract-fixture.json";
import rawGolden from "../test-fixtures/overlay-contract-golden.json";
import { text } from "./i18n";
import { projectOverlayLayout } from "./layoutProjection";
import { laneDrawerHeight, drawerShape } from "./LaneDrawer";
import { compactCountdown, periodTag } from "./Overlay";
import { gaugeDescription } from "./PaceGauge";
import {
  allocationOverrunPieces,
  clampPercent,
  confidenceLabel,
  formatApproximateDuration,
  formatClockHour,
  formatLeadDuration,
  formatObservedDuration,
  formatSegmentRange,
  formatWeekdayTime,
  hasConfirmedEarlyExhaustion,
  hasEarlyExhaustion,
  isShortWindow,
  longWindowAction,
  paceDisplayStatus,
  paceGaugeModel,
  planColorStage,
  planColorStageLabel,
  plannedRemainingPercent,
  providerUpdatedAt,
  resetCountdown,
  shortPaceStatus,
  shortWindowVerdict,
  verdictGlyph,
  observedVerdict,
  verdictPhrase,
  weekdayLabel,
  weeklyChipWindow,
  otherWeeklyWarning,
  windowVerdict,
  type Verdict,
} from "./pace";
import { cardStats } from "./paceStats";
import type {
  ExtraUsageStatus,
  Language,
  LargeLayoutRow,
  PaceViewState,
  PaceWindowView,
  ProviderId,
  ProviderUsageState,
  UsageViewState,
  UsageWindow,
} from "./types";
import {
  canRecoverCli,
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
  formatResetTime,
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
  usageTone,
} from "./usage";

interface ContractScenario {
  id: string;
  savedDisplayProviders: ProviderId[];
  providers: ProviderUsageState[];
  pace: PaceViewState;
  drawerWindowIds?: string[];
  configuredCliProviders?: ProviderId[];
}

interface ContractFixture {
  nowMs: number;
  dateSamples: number[];
  groupLabels: [string, string][];
  scenarios: ContractScenario[];
}

/**
 * Shifts a UTC wall-clock timestamp so that `new Date(shifted * 1000)` has the
 * exact same local year/month/day/weekday/hour/minute in any runner timezone.
 */
function shiftTimestampToLocalWall(unixSecs: number): number {
  const probe = new Date(unixSecs * 1_000);
  return unixSecs + probe.getTimezoneOffset() * 60;
}

function shiftScenarioTimestamps(scenario: ContractScenario): ContractScenario {
  const shiftOpt = (ts: number | null | undefined) =>
    ts === null || ts === undefined ? null : shiftTimestampToLocalWall(ts);
  return {
    ...scenario,
    providers: scenario.providers.map((p) => ({
      ...p,
      lastSuccessfulAt: shiftOpt(p.lastSuccessfulAt),
      windows: p.windows.map((w) => ({
        ...w,
        resetsAt: shiftOpt(w.resetsAt),
        observedAt: shiftOpt(w.observedAt),
      })),
    })),
    pace: {
      windows: scenario.pace.windows.map((pw) => ({
        ...pw,
        projectedExhaustionAt: shiftOpt(pw.projectedExhaustionAt),
        currentSegmentEndsAt: shiftOpt(pw.currentSegmentEndsAt),
        planBreakdown: pw.planBreakdown
          ? {
              ...pw.planBreakdown,
              segments: pw.planBreakdown.segments.map((s) => ({
                ...s,
                startsAt: shiftTimestampToLocalWall(s.startsAt),
                endsAt: shiftTimestampToLocalWall(s.endsAt),
              })),
            }
          : null,
      })),
      updatedAtByProvider: Object.fromEntries(
        Object.entries(scenario.pace.updatedAtByProvider).map(([k, v]) => [
          k,
          typeof v === "number" ? shiftTimestampToLocalWall(v) : v,
        ]),
      ),
    },
  };
}

function normalizeVerdict(verdict: Verdict) {
  const out: Record<string, unknown> = {
    text: verdict.text,
    tone: verdict.tone,
    alert: verdict.alert,
    glyph: verdictGlyph(verdict),
  };
  if (verdict.detail !== undefined) {
    out.detail = verdict.detail;
  }
  return out;
}

function isSpendManagedOnly(providerState: ProviderUsageState) {
  return (
    providerState.windows.length === 0 &&
    providerState.extraUsage === "spendManaged"
  );
}

function statusTitle(providerState: ProviderUsageState, language: Language) {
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

function statusDetail(providerState: ProviderUsageState, language: Language) {
  return isSpendManagedOnly(providerState)
    ? spendManagedDetail(language)
    : localizedIssueDetail(
        providerState.provider,
        providerState.connection,
        providerState.issueCode,
        providerState.errorMessage,
        language,
      );
}

function extraUsageShortLabel(status: ExtraUsageStatus, language: Language) {
  switch (status) {
    case "active":
      return text(language, "추가 사용량", "Extra usage");
    case "limitReached":
      return text(language, "추가 한도", "Extra limit");
    case "spendManaged":
      return text(language, "지출 한도", "Spend limit");
  }
}

function buildEmptyGuide(language: Language) {
  return {
    title: text(
      language,
      "설정에서 서비스를 연결하세요",
      "Connect a service in Settings",
    ),
    smallHeading: text(language, "연결 없음", "No service"),
    smallAction: text(language, "설정 열기", "Settings"),
    actionLabel: text(language, "설정 열기", "Open settings"),
    largeAriaLabel: text(
      language,
      "QuotaPacer 사용량 안내",
      "QuotaPacer usage guide",
    ),
    largeDescription: text(
      language,
      "연결할 AI 서비스를 켜면 사용량과 페이스를 바로 확인할 수 있습니다.",
      "Enable an AI service to track usage and pace here.",
    ),
  };
}

function ringStatusWord(providerState: ProviderUsageState, language: Language) {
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

function buildProviderMeta(
  providerState: ProviderUsageState,
  compact: boolean,
  nowMs: number,
  language: Language,
) {
  const fullExtra = extraUsageBadgeLabel(providerState.extraUsage, language);
  const extraUsage =
    providerState.extraUsage && fullExtra
      ? {
          status: providerState.extraUsage,
          text: compact
            ? extraUsageShortLabel(providerState.extraUsage, language)
            : fullExtra,
          fullLabel: fullExtra,
        }
      : null;

  const hasConsentHint =
    providerState.connection === "ready" &&
    providerState.windows.length > 0 &&
    providerState.issueCode === "oauthConsentRequired";

  let freshness = null;
  if (providerState.connection === "stale") {
    const reason = staleReasonLabel(providerState.issueCode, language);
    const compactText =
      staleAgeLabel(providerState.lastSuccessfulAt, nowMs, language) ??
      reason ??
      text(language, "지연", "Delayed");
    const base = staleLabel(providerState.lastSuccessfulAt, nowMs, language);
    freshness = {
      isStale: true,
      label: reason ? `${base} · ${reason}` : base,
      compactText,
    };
  } else if (
    providerState.connection === "ready" ||
    providerState.connection === "no_limits"
  ) {
    freshness = {
      isStale: false,
      label: text(language, "최신 사용량", "Latest usage"),
      compactText: null,
    };
  }

  return {
    extraUsage,
    sessionConsentHint: hasConsentHint
      ? consentOutsideSessionHint(language)
      : null,
    sessionConsentLabel: hasConsentHint
      ? text(language, "상시 갱신 동의", "Consent")
      : null,
    freshness,
  };
}

function buildWeeklyChip(
  providerState: ProviderUsageState,
  representative: UsageWindow | null,
  pace: PaceViewState,
  language: Language,
) {
  const weekly = weeklyChipWindow(providerState, representative);
  if (!weekly || weekly.id === representative?.id) return null;
  const weeklyPace = canShowForecast(weekly)
    ? pace.windows.find((w) => w.windowId === weekly.id)
    : undefined;
  const risk =
    (weekly.freshness !== "stale" && isExhausted(weekly)) ||
    hasConfirmedEarlyExhaustion(weeklyPace, weekly.resetsAt);
  const overPlan =
    !risk &&
    weeklyPace?.planDeltaPercentPoints !== null &&
    weeklyPace?.planDeltaPercentPoints !== undefined &&
    weeklyPace.planDeltaPercentPoints > 1;
  const state = risk ? "risk" : overPlan ? "over" : "ok";
  const value = percentText(weekly.remainingPercent);
  const action = longWindowAction(weekly, weeklyPace, language);
  const label = text(
    language,
    `주간 ${value} 남음 · ${verdictPhrase(action)}`,
    `Weekly ${value} remaining · ${verdictPhrase(action)}`,
  );
  return { state, value, label };
}

function representativeVerdict(
  window: UsageWindow,
  pace: PaceWindowView | undefined,
  updatedAt: number | null,
  language: Language,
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

function projectSmall(
  usage: UsageViewState,
  pace: PaceViewState,
  language: Language,
) {
  const displayed = displayedProviders(usage);
  const { width, height } = usage.layout.small;
  if (displayed.length === 0) {
    const guide = buildEmptyGuide(language);
    return {
      emptyGuide: guide,
      single: false,
      groupLabel: guide.title,
      cells: [],
      width,
      height,
    };
  }
  const single = displayed.length === 1;
  const cells = displayed.map((providerState) => {
    const updatedAt = providerUpdatedAt(
      providerState,
      pace.updatedAtByProvider,
    );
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
      const label = full;
      const sentence = full;
      let action = null;
      if (canRecoverCli(providerState.connection)) {
        action = {
          kind: "chooseCli",
          text: "CLI",
          ariaLabel: text(language, "CLI 선택", "Choose CLI"),
          tooltip: detail,
          pending: false,
        };
      } else if (providerState.connection === "consent_required") {
        const word = text(language, "설정", "Set up");
        action = {
          kind: "openClaudeSettings",
          text: word,
          ariaLabel: `${word} · ${title}`,
          tooltip: detail,
          pending: false,
        };
      }
      return {
        provider: providerState.provider,
        isStatus: true,
        period: "",
        value: null,
        remaining: 100,
        planned: null,
        tone: "muted",
        risk: false,
        weeklyRisk: false,
        stale,
        statusWord: ringStatusWord(providerState, language),
        action,
        label,
        sentence,
      };
    }

    const warning = otherWeeklyWarning(providerState, featured, pace, language);
    const featuredPace = canShowForecast(featured)
      ? pace.windows.find((w) => w.windowId === featured.id)
      : undefined;
    const short = isShortWindow(featured) && featured.resetsAt !== null;
    const status = shortPaceStatus(featuredPace, featured.resetsAt);
    const risk = short
      ? status === "risk"
      : hasConfirmedEarlyExhaustion(featuredPace, featured.resetsAt);
    const planned =
      stale || isShortWindow(featured)
        ? null
        : plannedRemainingPercent(
            pace.windows.find((w) => w.windowId === featured.id),
          );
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
      provider: providerState.provider,
      isStatus: false,
      period: isLunaReserve(featured)
        ? "R"
        : periodTag(featured.windowDurationMins),
      value: displayPercent(featured.remainingPercent),
      remaining: Math.max(0, Math.min(100, featured.remainingPercent ?? 0)),
      planned,
      weeklyRisk: !!warning,
      tone: risk ? "danger" : usageTone(featured.remainingPercent),
      risk,
      stale,
      statusWord: null,
      action: null,
      label:
        text(
          language,
          `${name} ${laneWindowLabel(featured, language)} ${remainingText} 남음 · ${verdictPhrase(verdict)}${staleTag}`,
          `${name} ${laneWindowLabel(featured, language)} ${remainingText} remaining · ${verdictPhrase(verdict)}${staleTag}`,
        ) + warning,
      sentence: sentence + warning,
    };
  });

  return {
    emptyGuide: null,
    single,
    groupLabel: single
      ? cells[0].sentence
      : text(language, "서비스별 남은 사용량", "Remaining usage by service"),
    cells,
    width,
    height,
  };
}

function projectMiddle(
  usage: UsageViewState,
  pace: PaceViewState,
  nowMs: number,
  language: Language,
) {
  const displayed = displayedProviders(usage);
  const { width, height, laneHeight } = usage.layout.middle;
  const moreMenuLabel = text(language, "더보기 메뉴", "More menu");
  if (displayed.length === 0) {
    return {
      emptyGuide: buildEmptyGuide(language),
      single: null,
      strips: [],
      hiddenRiskLabel: null,
      moreMenuLabel,
      width,
      height,
      laneHeight,
    };
  }
  const hiddenRisk = hiddenProvidersWithExhaustionRisk(
    usage,
    pace,
    displayed.map((p) => p.provider),
  );
  const hiddenRiskLabel =
    hiddenRisk.length === 0
      ? null
      : text(
          language,
          `숨긴 서비스 소진 위험: ${hiddenRisk.map(providerDisplayName).join(", ")} · 눌러서 오버레이에 추가`,
          `Exhaustion risk: ${hiddenRisk.map(providerDisplayName).join(", ")} · Click to add to overlay`,
        );

  const statusAction = (p: ProviderUsageState) => {
    if (p.connection === "consent_required") {
      return {
        actionKind: "openClaudeSettings" as const,
        action: {
          label: text(language, "조회 설정", "Set up"),
          pending: false,
        },
      };
    }
    if (canRecoverCli(p.connection)) {
      return {
        actionKind: "chooseCli" as const,
        action: {
          label:
            p.connection === "cli_unsupported"
              ? text(language, "다른 CLI", "Other CLI")
              : text(language, "CLI 선택", "Choose CLI"),
          pending: false,
        },
      };
    }
    return { actionKind: null, action: null };
  };

  if (displayed.length === 1) {
    const providerState = displayed[0];
    const featured = preferredCompactWindow(providerState);
    const updatedAt = providerUpdatedAt(
      providerState,
      pace.updatedAtByProvider,
    );
    const name = providerDisplayName(providerState.provider);
    const isStale = providerState.connection === "stale";
    if (!featured) {
      const title = statusTitle(providerState, language);
      const detail = statusDetail(providerState, language);
      return {
        emptyGuide: null,
        single: {
          provider: providerState.provider,
          providerName: name,
          isStatus: true,
          isStale,
          windowLabel: null,
          statusTitle: title,
          statusDetail: detail,
          ...statusAction(providerState),
          gauge: null,
          value: null,
          verdict: null,
          timing: null,
          ariaLabel: `${name} · ${title}`,
          weeklyChip: null,
        },
        strips: [],
        hiddenRiskLabel,
        moreMenuLabel,
        width,
        height,
        laneHeight,
      };
    }

    const featuredPace = canShowForecast(featured)
      ? pace.windows.find((w) => w.windowId === featured.id)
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
          nowMs,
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
    const windowLabel = laneWindowLabel(featured, language);
    const extraLabel = extraUsageBadgeLabel(providerState.extraUsage, language);
    const ariaLabel = [
      text(
        language,
        `${name} ${windowLabel} ${value} 남음`,
        `${name} ${windowLabel} ${value} remaining`,
      ),
      verdictPhrase(verdict),
      timing,
      extraLabel,
    ]
      .filter(Boolean)
      .join(" · ");

    return {
      emptyGuide: null,
      single: {
        provider: providerState.provider,
        providerName: name,
        isStatus: false,
        isStale,
        windowLabel,
        statusTitle: null,
        statusDetail: null,
        action: null,
        actionKind: null,
        gauge: model,
        value,
        verdict: normalizeVerdict(verdict),
        timing,
        ariaLabel,
        weeklyChip: buildWeeklyChip(providerState, featured, pace, language),
      },
      strips: [],
      hiddenRiskLabel,
      moreMenuLabel,
      width,
      height,
      laneHeight,
    };
  }

  const strips = displayed.map((providerState) => {
    const featured = preferredCompactWindow(providerState);
    const updatedAt = providerUpdatedAt(
      providerState,
      pace.updatedAtByProvider,
    );
    const name = providerDisplayName(providerState.provider);
    const isStale = providerState.connection === "stale";
    if (!featured) {
      const title = statusTitle(providerState, language);
      const detail = statusDetail(providerState, language);
      return {
        provider: providerState.provider,
        providerName: name,
        isStatus: true,
        isStale,
        statusTitle: title,
        ...statusAction(providerState),
        period: null,
        gauge: null,
        value: null,
        alert: false,
        countdownText: null,
        ariaLabel: `${name} · ${title}. ${detail}`,
        weeklyChip: null,
      };
    }

    const featuredPace = canShowForecast(featured)
      ? pace.windows.find((w) => w.windowId === featured.id)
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
    const staleText = isStale
      ? (staleAgeLabel(providerState.lastSuccessfulAt, nowMs, language) ??
        text(language, "지연", "Delayed"))
      : null;
    const countdown = compactCountdown(featured.resetsAt, updatedAt, language);
    const resetSentence = isStale
      ? staleLabel(providerState.lastSuccessfulAt, nowMs, language)
      : featured.resetsAt === null
        ? text(language, "리셋 시각 미정", "Reset time unknown")
        : text(language, `${countdown} 후 리셋`, `Resets in ${countdown}`);
    const extraLabel = extraUsageBadgeLabel(providerState.extraUsage, language);
    const ariaLabel = [
      text(
        language,
        `${name} ${windowName} ${value} 남음`,
        `${name} ${windowName} ${value} remaining`,
      ),
      verdictPhrase(verdict),
      resetSentence,
      extraLabel,
    ]
      .filter(Boolean)
      .join(" · ");

    return {
      provider: providerState.provider,
      providerName: name,
      isStatus: false,
      isStale,
      statusTitle: null,
      action: null,
      actionKind: null,
      period: isLunaReserve(featured)
        ? "R"
        : periodTag(featured.windowDurationMins),
      gauge: model,
      value,
      alert: verdict.alert,
      countdownText: staleText ?? countdown,
      ariaLabel,
      weeklyChip: buildWeeklyChip(providerState, featured, pace, language),
    };
  });

  return {
    emptyGuide: null,
    single: null,
    strips,
    hiddenRiskLabel,
    moreMenuLabel,
    width,
    height,
    laneHeight,
  };
}

function projectLarge(
  usage: UsageViewState,
  pace: PaceViewState,
  savedDisplayProviders: ProviderId[],
  configuredCliProviders: ProviderId[],
  nowMs: number,
  language: Language,
) {
  const layout = usage.layout.large;
  const ariaLabel = text(
    language,
    "QuotaPacer 페이스 보드",
    "QuotaPacer pace board",
  );
  const chipsGroupLabel = text(language, "표시할 서비스", "Services to show");
  const moreMenuLabel = text(language, "더보기 메뉴", "More menu");

  if (layout.isEmptyGuide || layout.sections.length === 0) {
    return {
      emptyGuide: buildEmptyGuide(language),
      ariaLabel,
      chipsGroupLabel,
      moreMenuLabel,
      showProviderChips: false,
      chips: [],
      promotedProvider: null,
      promotedProviderName: null,
      promotedIsStale: false,
      promotedMeta: null,
      sections: [],
      width: layout.width,
      height: layout.height,
      contentHeight: layout.contentHeight,
    };
  }

  const enabled = usage.layout.enabledProviders;
  const visible = effectiveDisplayProviders(savedDisplayProviders, enabled);
  const risky = providersWithExhaustionRisk(usage, pace);
  const chips = layout.showProviderChips
    ? enabled.map((provider) => {
        const active = visible.includes(provider);
        const locked = active && visible.length === 1;
        const hiddenRisk = !active && risky.includes(provider);
        const parts = [
          providerDisplayName(provider),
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
        return {
          provider,
          active,
          locked,
          hiddenRisk,
          label: parts.join(" · "),
        };
      })
    : [];

  const providersById = new Map(usage.providers.map((p) => [p.provider, p]));
  const paceByWindow = new Map(pace.windows.map((w) => [w.windowId, w]));

  const promoted =
    layout.sections.length === 1 && !layout.sections[0].showHeader
      ? providersById.get(layout.sections[0].provider)
      : undefined;

  const sections = layout.sections
    .map((section) => {
      const providerState = providersById.get(section.provider);
      if (!providerState) return null;
      const windowsById = new Map(providerState.windows.map((w) => [w.id, w]));
      const updatedAt = providerUpdatedAt(
        providerState,
        pace.updatedAtByProvider,
      );
      const rows = section.rows
        .map((row: LargeLayoutRow) => {
          if (row.kind === "statusBanner") {
            const hasConfigured = configuredCliProviders.includes(
              providerState.provider,
            );
            const missing = providerState.connection === "cli_missing";
            const title = missing
              ? text(language, "CLI를 찾지 못함", "CLI not found")
              : statusTitle(providerState, language);
            const detail = missing
              ? hasConfigured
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
              : statusDetail(providerState, language);
            return {
              rowType: "status",
              provider: providerState.provider,
              connection: providerState.connection,
              title,
              detail,
              ariaLabel: `${providerDisplayName(providerState.provider)} · ${title}`,
              consentButton:
                providerState.connection === "consent_required"
                  ? {
                      label: text(language, "조회 설정", "Set up"),
                      pending: false,
                    }
                  : null,
              cliChooseButton: canRecoverCli(providerState.connection)
                ? {
                    label: text(language, "파일 선택", "Pick file"),
                    pending: false,
                  }
                : null,
              cliAutoButton:
                canRecoverCli(providerState.connection) && hasConfigured
                  ? text(language, "자동 탐지", "Auto-detect")
                  : null,
            };
          }
          if (
            row.kind === "reserveWaiting" ||
            row.kind === "regularExhausted" ||
            row.kind === "unusedGroup"
          ) {
            const w = row.windowId ? windowsById.get(row.windowId) : undefined;
            let body: string;
            let tone = "muted";
            if (row.kind === "reserveWaiting") {
              body = text(
                language,
                `Luna Reserve 대기 · ${percentText(w?.remainingPercent)}`,
                `Luna Reserve standing by · ${percentText(w?.remainingPercent)}`,
              );
            } else if (row.kind === "regularExhausted") {
              const name = w
                ? formatWindowDuration(w.windowDurationMins, language)
                : "";
              const reset =
                w?.resetsAt !== null && w?.resetsAt !== undefined
                  ? formatWeekdayTime(w.resetsAt, language)
                  : null;
              body = reset
                ? text(
                    language,
                    `${name} 소진 · ${reset} 리셋`,
                    `${name} exhausted · resets ${reset}`,
                  )
                : text(language, `${name} 소진`, `${name} exhausted`);
              tone = "warn";
            } else {
              body = text(
                language,
                `${shortGroupLabel(row.groupLabel ?? "")} 모델 · 미사용`,
                `${shortGroupLabel(row.groupLabel ?? "")} models · unused`,
              );
            }
            return {
              rowType: "footnote",
              kind: row.kind,
              text: body,
              tone,
            };
          }
          const w = row.windowId ? windowsById.get(row.windowId) : undefined;
          if (!w) return null;
          const pw = canShowForecast(w) ? paceByWindow.get(w.id) : undefined;
          const label = laneWindowLabel(w, language);
          const value = percentText(w.remainingPercent);
          const model = paceGaugeModel(w, pw);
          const resetAt =
            w.resetsAt === null
              ? null
              : formatWeekdayTime(w.resetsAt, language);
          let verdict: Verdict | null = null;
          let meta: string | null = null;
          let metaTone: "muted" | "warn" | "danger" = "muted";
          if (row.kind === "short") {
            verdict = shortWindowVerdict(w, pw, updatedAt, language);
            meta =
              w.resetsAt === null || updatedAt === null
                ? text(language, "리셋 미정", "Reset unknown")
                : text(
                    language,
                    `${compactCountdown(w.resetsAt, updatedAt, language)} 후`,
                    `in ${compactCountdown(w.resetsAt, updatedAt, language)}`,
                  );
          } else if (row.kind === "detail") {
            verdict = longWindowAction(w, pw, language);
            const delta = pw?.planDeltaPercentPoints ?? null;
            if (verdict.detail) {
              meta = verdict.detail;
              metaTone = "danger";
            } else if (
              delta !== null &&
              delta >= 1.5 &&
              !w.freshness.startsWith("session")
            ) {
              meta = text(
                language,
                `계획 +${Math.round(delta)}%p`,
                `+${Math.round(delta)} pp vs plan`,
              );
              metaTone = "warn";
            } else {
              meta = resetAt;
            }
          } else if (row.kind === "displayOnly") {
            verdict = {
              text: text(language, "리셋 시각 미정", "Reset time unknown"),
              tone: "muted",
              alert: false,
              glyph: "none",
            };
            meta = text(language, "예측 없음", "No forecast");
          } else if (row.kind === "reserveAvailable") {
            verdict = {
              text: text(language, "사용 중", "In use"),
              tone: "ok",
              alert: false,
            };
            meta = text(language, "Luna 전용", "Luna only");
          } else if (row.kind === "reserveExhausted") {
            verdict = {
              text: text(language, "소진", "Exhausted"),
              tone: "danger",
              alert: true,
            };
            meta = resetAt;
          }
          if (w.freshness === "stale") {
            verdict = observedVerdict(w, language);
            meta = staleTiming(w, updatedAt, language, nowMs);
            metaTone = "muted";
          } else if (isExhausted(w) && !isLunaReserve(w)) {
            verdict = observedVerdict(w, language);
            if (providerState.extraUsage === "active") {
              const notice = extraUsageCostNotice(language);
              meta = resetAt
                ? text(
                    language,
                    `${notice} · ${resetAt} 리셋`,
                    `${notice} · Resets ${resetAt}`,
                  )
                : notice;
            }
          } else if (w.freshness === "sessionReported" && verdict) {
            verdict = {
              text: sessionReportedLabel(language),
              tone: "muted",
              alert: false,
              glyph: "none",
            };
          }
          const laneAria = [
            text(
              language,
              `${label}, ${value} 남음`,
              `${label}, ${value} remaining`,
            ),
            verdict ? verdictPhrase(verdict) : null,
            meta && meta !== verdict?.detail ? meta : null,
          ]
            .filter(Boolean)
            .join(". ");
          const peekable =
            canShowDetails(w) &&
            (row.kind === "short" || row.kind === "detail");
          return {
            rowType: "window",
            kind: row.kind,
            windowId: w.id,
            label,
            isReserveAvailable: row.kind === "reserveAvailable",
            verdict: verdict ? normalizeVerdict(verdict) : null,
            meta,
            metaTone,
            value,
            valueTone: model.tone,
            gauge: model,
            gaugeDescription: gaugeDescription(model, language),
            ariaLabel: laneAria,
            peekable,
            peekAriaLabel: peekable
              ? `${label} ${text(language, "자세히 보기", "Show details")}`
              : null,
          };
        })
        .filter((r) => r !== null);

      return {
        provider: section.provider,
        providerName: providerDisplayName(section.provider),
        showHeader: section.showHeader,
        isStale: providerState.connection === "stale",
        meta: buildProviderMeta(providerState, false, nowMs, language),
        rows,
        height: section.height,
      };
    })
    .filter((s) => s !== null);

  return {
    emptyGuide: null,
    ariaLabel,
    chipsGroupLabel,
    moreMenuLabel,
    showProviderChips: layout.showProviderChips,
    chips,
    promotedProvider: promoted?.provider ?? null,
    promotedProviderName:
      promoted && !layout.showProviderChips
        ? providerDisplayName(promoted.provider)
        : null,
    promotedIsStale: promoted?.connection === "stale",
    promotedMeta: promoted
      ? buildProviderMeta(promoted, layout.showProviderChips, nowMs, language)
      : null,
    sections,
    width: layout.width,
    height: layout.height,
    contentHeight: layout.contentHeight,
  };
}

function projectDrawer(
  usage: UsageViewState,
  pace: PaceViewState,
  windowId: string,
  language: Language,
) {
  for (const provider of usage.providers) {
    const window = provider.windows.find((w) => w.id === windowId);
    if (!window || !canShowDetails(window)) continue;
    const pw = pace.windows.find((w) => w.windowId === windowId);
    const updatedAt = providerUpdatedAt(provider, pace.updatedAtByProvider);
    const sessionReported = window.freshness === "sessionReported";
    const shape = drawerShape(window, pw, updatedAt);
    const height = laneDrawerHeight(shape);
    const label = `${providerDisplayName(provider.provider)} ${laneWindowLabel(window, language)}`;
    const stats = cardStats(pw, !shape.long, sessionReported, language).map(
      (s) => ({
        label: s.label,
        value: s.value,
        detail: s.detail ?? null,
        tone: s.tone ?? "neutral",
      }),
    );

    const breakdown =
      shape.long &&
      pw?.planBreakdown?.kind === "weekly" &&
      pw.plannedUsedPercent !== null
        ? pw.planBreakdown
        : null;

    let allocation = null;
    let allocationPending = null;
    if (shape.long) {
      if (breakdown && pw) {
        const usedPercent = clampPercent(
          window.usedPercent ?? 100 - (window.remainingPercent ?? 100),
        );
        const plannedPercent = pw.plannedUsedPercent ?? 0;
        const delta = pw.planDeltaPercentPoints ?? usedPercent - plannedPercent;
        const stage = planColorStage(delta, plannedPercent, breakdown);
        const overrunPieces = allocationOverrunPieces(
          usedPercent,
          plannedPercent,
          breakdown,
        );
        const current = breakdown.segments[breakdown.currentSegmentIndex];
        const stageLabel = planColorStageLabel(stage, language);
        const summary = text(
          language,
          `누적 사용 · ${stageLabel}`,
          `Used · ${stageLabel}`,
        );
        allocation = {
          stage,
          summary,
          currentRange: current
            ? formatSegmentRange(current.startsAt, current.endsAt, language)
            : null,
          usedPercent,
          plannedPercent,
          days: breakdown.segments.map((seg, idx) => ({
            weekday: weekdayLabel(seg.startsAt, language),
            allocationPercent: seg.allocationPercent,
            roundedPercent: Math.round(seg.allocationPercent),
            cumulativePercent: seg.cumulativePercent,
            isPast: idx < breakdown.currentSegmentIndex,
            isCurrent: idx === breakdown.currentSegmentIndex,
          })),
          overrunPieces,
          ariaLabel: text(
            language,
            `요일별 누적 사용 배분. ${Math.round(usedPercent)}% 사용, 계획선 ${Math.round(plannedPercent)}%, ${stageLabel}`,
            `Cumulative daily usage allocation. ${Math.round(usedPercent)}% used, plan line ${Math.round(plannedPercent)}%, ${stageLabel}`,
          ),
        };
      } else {
        allocationPending = {
          heading: text(language, "요일별 배분", "Allocation by day"),
          message: text(
            language,
            "주간 계획 정보 대기 중",
            "Waiting for plan data",
          ),
        };
      }
    }

    const durationHours = (window.windowDurationMins ?? 0) / 60;
    const used = window.usedPercent ?? 100 - (window.remainingPercent ?? 100);
    const elapsedHours =
      window.resetsAt !== null && updatedAt !== null && durationHours > 0
        ? Math.max(0, durationHours - (window.resetsAt - updatedAt) / 3600)
        : null;
    const average =
      elapsedHours !== null && elapsedHours > 0.05 ? used / elapsedHours : null;
    const forecast =
      pw?.projectedEndPercent != null &&
      window.resetsAt !== null &&
      updatedAt !== null &&
      window.resetsAt > updatedAt
        ? Math.max(
            0,
            (pw.projectedEndPercent - used) /
              ((window.resetsAt - updatedAt) / 3600),
          )
        : null;
    const fmtRate = (v: number | null) => {
      if (v === null) return "—";
      const digits = v < 1 ? 2 : 1;
      return text(
        language,
        `${v.toFixed(digits)}%p/h`,
        `${v.toFixed(digits)} pp/h`,
      );
    };
    const basis = {
      basisKey: shape.long ? text(language, "예측 기준", "Basis") : null,
      basisValue: shape.long
        ? sessionReported
          ? sessionReportedLabel(language)
          : pw?.forecastBasis === "recent"
            ? text(
                language,
                `최근 ${formatObservedDuration(pw.observedSeconds, language)} 관측`,
                `Last ${formatObservedDuration(pw.observedSeconds, language)} observed`,
              )
            : pw?.forecastBasis === "periodAverage"
              ? text(language, "누적 평균", "Period average")
              : text(language, "근거 없음", "No basis yet")
        : null,
      confidenceLabel: shape.long ? confidenceLabel(pw, language) : null,
      confidence: pw?.forecastConfidence ?? "unavailable",
      forecastKey: text(language, "예측", "Forecast"),
      forecastRate: sessionReported ? "—" : fmtRate(forecast),
      averageKey: text(language, "누적 평균", "Average"),
      averageRate: fmtRate(average),
    };

    const durationSecs = (window.windowDurationMins ?? 0) * 60;
    let timeline = null;
    let riskBlock = null;
    if (window.resetsAt !== null && durationSecs > 0 && updatedAt !== null) {
      const startsAt = window.resetsAt - durationSecs;
      const at = (ts: number) =>
        clampPercent(((ts - startsAt) / durationSecs) * 100);
      const nowAt = at(updatedAt);
      const exhaustionAt =
        hasEarlyExhaustion(pw, window.resetsAt) && pw?.projectedExhaustionAt
          ? pw.projectedExhaustionAt
          : null;
      if (exhaustionAt !== null) {
        const tone =
          paceDisplayStatus(pw, window.resetsAt) === "earlyRisk"
            ? "warn"
            : "danger";
        const clock = (ts: number) =>
          isShortWindow(window)
            ? formatWeekdayTime(ts, language).split(" ").slice(1).join(" ")
            : formatWeekdayTime(ts, language);
        const lead = formatLeadDuration(
          window.resetsAt - exhaustionAt,
          language,
        );
        riskBlock = {
          tone,
          milestonesAriaLabel: text(
            language,
            "현재, 소진 예상, 리셋 시각",
            "Now, expected run-out and reset",
          ),
          nowKey: text(language, "현재", "Now"),
          nowClock: clock(updatedAt),
          exhaustionKey: text(language, "소진 예상", "Runs out"),
          exhaustionClock: clock(exhaustionAt),
          resetKey: text(language, "리셋", "Reset"),
          resetClock: clock(window.resetsAt),
          leadText: text(
            language,
            `리셋보다 ${lead} 일찍 소진`,
            `Runs out ${lead} before reset`,
          ),
          nowAt,
          exhaustionAtPct: at(exhaustionAt),
        };
      } else {
        const clock = (ts: number) =>
          isShortWindow(window)
            ? formatClockHour(ts, language)
            : formatWeekdayTime(ts, language);
        const now = Math.round(nowAt);
        timeline = {
          pendingMessage: null,
          nowAt,
          startLabel: clock(startsAt),
          nowLabel: text(language, `지금 ${now}%`, `Now ${now}%`),
          resetLabel: text(
            language,
            `${clock(window.resetsAt)} 리셋`,
            `Reset ${clock(window.resetsAt)}`,
          ),
          ariaLabel: text(
            language,
            `${clock(startsAt)} 시작, 지금 ${now}% 지점, ${clock(window.resetsAt)} 리셋`,
            `Started ${clock(startsAt)}, now ${now}% through, resets ${clock(window.resetsAt)}`,
          ),
        };
      }
    } else {
      timeline = {
        pendingMessage: text(
          language,
          "리셋 시각 대기 중",
          "Waiting for reset time",
        ),
        nowAt: 0,
        startLabel: "",
        nowLabel: "",
        resetLabel: "",
        ariaLabel: "",
      };
    }

    const footer = {
      asOf:
        updatedAt === null
          ? text(language, "갱신 대기 중", "Waiting for data")
          : text(
              language,
              `${formatClockHour(updatedAt, language)} 기준`,
              `As of ${formatClockHour(updatedAt, language)}`,
            ),
      sessionBadge: sessionReported ? sessionReportedLabel(language) : null,
      sessionBadgeTooltip: sessionReported
        ? text(
            language,
            "Claude Code 상태줄이 보고한 값이라 예측하지 않습니다.",
            "Reported by the Claude Code status line, so no forecast is made.",
          )
        : null,
      legendAriaLabel: text(
        language,
        "게이지 읽는 법",
        "How to read the gauge",
      ),
      legendLines: [
        text(
          language,
          "게이지: 왼쪽 0% → 오른쪽 100% (남은 비율)",
          "Gauge: 0% left → 100% right (remaining)",
        ),
        text(language, "초록: 리셋 때 남을 몫", "Green: left at reset"),
        text(
          language,
          "빗금: 현재 속도의 예상 소모",
          "Hatched: projected use at this pace",
        ),
        text(
          language,
          "주황: 계획보다 당겨 쓴 폭",
          "Orange: borrowed ahead of plan",
        ),
        text(
          language,
          "세로선: 지금 계획상 위치",
          "Tick: where the plan is right now",
        ),
      ],
      weeklyPlanLink: shape.long
        ? text(language, "주간 계획 설정 ↗", "Weekly plan ↗")
        : null,
    };

    return {
      windowId: window.id,
      long: shape.long,
      risk: shape.risk,
      height,
      ariaLabel: text(language, `${label} 자세히`, `${label} details`),
      stats,
      allocation,
      allocationPending,
      basis,
      timeline,
      riskBlock,
      footer,
    };
  }
  return null;
}

describe("TS ↔ Rust overlay display contract", () => {
  it("matches the shared golden JSON for ko and en across all states", () => {
    const fixture = rawFixture as unknown as ContractFixture;
    for (const [label, expected] of fixture.groupLabels) {
      expect(shortGroupLabel(label)).toBe(expected);
    }
    const shiftedNowMs =
      shiftTimestampToLocalWall(Math.floor(fixture.nowMs / 1_000)) * 1_000;

    const produced: Record<string, unknown> = {};
    for (const language of ["ko", "en"] as const) {
      const dates = fixture.dateSamples.map((ts) => {
        const localTs = shiftTimestampToLocalWall(ts);
        return {
          ts,
          clockHour: formatClockHour(localTs, language),
          weekdayTime: formatWeekdayTime(localTs, language),
          weekday: weekdayLabel(localTs, language),
          resetTime: formatResetTime(localTs, language),
          riskShortClock: formatWeekdayTime(localTs, language)
            .split(" ")
            .slice(1)
            .join(" "),
        };
      });

      const scenarios: Record<string, unknown> = {};
      for (const rawScenario of fixture.scenarios) {
        const scenario = shiftScenarioTimestamps(rawScenario);
        const layout = projectOverlayLayout(
          scenario.providers,
          scenario.savedDisplayProviders,
        );
        const usage: UsageViewState = {
          revision: 1,
          providers: scenario.providers,
          layout,
        };
        const drawers: Record<string, unknown> = {};
        for (const wid of scenario.drawerWindowIds ?? []) {
          const d = projectDrawer(usage, scenario.pace, wid, language);
          if (d) drawers[wid] = d;
        }
        scenarios[scenario.id] = {
          small: projectSmall(usage, scenario.pace, language),
          middle: projectMiddle(usage, scenario.pace, shiftedNowMs, language),
          large: projectLarge(
            usage,
            scenario.pace,
            scenario.savedDisplayProviders,
            scenario.configuredCliProviders ?? [],
            shiftedNowMs,
            language,
          ),
          drawers,
        };
      }

      produced[language] = { dates, scenarios };
    }

    expect(produced).toEqual(rawGolden);
  });
});
