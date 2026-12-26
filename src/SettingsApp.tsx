import {
  type CSSProperties,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import {
  isPermissionGranted,
  requestPermission,
} from "@tauri-apps/plugin-notification";
import {
  DEFAULT_OVERLAY_OPACITY,
  MIN_OVERLAY_OPACITY,
  REGISTERED_PROVIDERS,
  type BlockedReason,
  type CliInfo,
  type EditableProviderSettings,
  type EditableSettings,
  type Language,
  type PaceSettings,
  type ProviderDiscoveryInfo,
  type ProviderId,
  type SettingsSection,
  type SettingsSession,
  type StatusLineIpcIssue,
  type StatusLineProfileView,
  type StatusLineStatus,
} from "./types";
import { DEFAULT_LANGUAGE, text } from "./i18n";
import { formatResetTime, providerDisplayName, shortGroupLabel } from "./usage";
import { formatClockHour } from "./pace";
import { ProviderIcon } from "./ProviderIcon";
import "./base.css";
import "./SettingsApp.css";

const KOREAN_DAY_LABELS = ["월", "화", "수", "목", "금", "토", "일"];
const KOREAN_FULL_DAY_LABELS = [
  "월요일",
  "화요일",
  "수요일",
  "목요일",
  "금요일",
  "토요일",
  "일요일",
];
const ENGLISH_DAY_LABELS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const ENGLISH_FULL_DAY_LABELS = [
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
  "Sunday",
];
const DEFAULT_WEEKDAY_WEIGHTS = [5, 5, 5, 5, 5, 5, 5];
const WEEKDAY_WEIGHT_PRESETS = {
  even: DEFAULT_WEEKDAY_WEIGHTS,
  weekday: [8, 8, 8, 8, 8, 5, 5],
  weekdayOnly: [8, 8, 8, 8, 8, 0, 0],
  weekend: [4, 4, 4, 4, 4, 10, 10],
} as const;

const DEFAULT_PACE_SETTINGS: PaceSettings = {
  weekdayWeights: DEFAULT_WEEKDAY_WEIGHTS,
};
const DEFAULT_PROVIDERS: EditableProviderSettings[] = REGISTERED_PROVIDERS.map(
  (provider) => ({
    provider,
    enabled: false,
    executablePath: null,
    notificationsEnabled: false,
    oauthConsent: false,
    hiddenScopes: [],
  }),
);
const DEFAULT_EDITABLE_SETTINGS: EditableSettings = {
  paceSettings: DEFAULT_PACE_SETTINGS,
  providers: DEFAULT_PROVIDERS,
  overlayOpacity: DEFAULT_OVERLAY_OPACITY,
  language: DEFAULT_LANGUAGE,
};
const LANGUAGE_LISTBOX_ID = "display-language-listbox";
const LANGUAGE_OPTIONS: ReadonlyArray<{
  value: EditableSettings["language"];
  label: string;
}> = [
  { value: "ko", label: "한국어" },
  { value: "en", label: "English" },
];

type PermissionStatus = "checking" | "granted" | "denied";

function compareScopeNames(left: string, right: string) {
  const leftLower = left.toLowerCase();
  const rightLower = right.toLowerCase();
  if (leftLower < rightLower) return -1;
  if (leftLower > rightLower) return 1;
  if (left < right) return -1;
  if (left > right) return 1;
  return 0;
}

function normalizeHiddenScopes(
  scopes: readonly string[] | undefined,
): string[] {
  const unique = new Set<string>();
  for (const raw of scopes ?? []) {
    const trimmed = raw.trim();
    if (trimmed.length > 0) unique.add(trimmed);
  }
  return [...unique].sort(compareScopeNames);
}

function normalizeProviders(
  providers: EditableProviderSettings[] | undefined,
): EditableProviderSettings[] {
  const byId = new Map(
    (providers ?? []).map((entry) => [entry.provider, entry]),
  );
  return REGISTERED_PROVIDERS.map((provider) => {
    const existing = byId.get(provider);
    return {
      provider,
      enabled: existing?.enabled ?? false,
      executablePath: existing?.executablePath ?? null,
      notificationsEnabled: existing?.notificationsEnabled ?? false,
      oauthConsent: existing?.oauthConsent ?? false,
      hiddenScopes: normalizeHiddenScopes(existing?.hiddenScopes),
    };
  });
}

function providerEqual(
  entry: EditableProviderSettings,
  other: EditableProviderSettings,
) {
  const leftHidden = entry.hiddenScopes ?? [];
  const rightHidden = other.hiddenScopes ?? [];
  return (
    entry.provider === other.provider &&
    entry.enabled === other.enabled &&
    entry.executablePath === other.executablePath &&
    entry.notificationsEnabled === other.notificationsEnabled &&
    (entry.oauthConsent ?? false) === (other.oauthConsent ?? false) &&
    leftHidden.length === rightHidden.length &&
    leftHidden.every((scope, scopeIndex) => scope === rightHidden[scopeIndex])
  );
}

function settingsEqual(left: EditableSettings, right: EditableSettings) {
  const leftProviders = normalizeProviders(left.providers);
  const rightProviders = normalizeProviders(right.providers);
  return (
    left.overlayOpacity === right.overlayOpacity &&
    left.language === right.language &&
    left.paceSettings.weekdayWeights.length ===
      right.paceSettings.weekdayWeights.length &&
    left.paceSettings.weekdayWeights.every((value, index) =>
      Object.is(value, right.paceSettings.weekdayWeights[index]),
    ) &&
    leftProviders.every((entry, index) =>
      providerEqual(entry, rightProviders[index]),
    )
  );
}

function providerStatusBadge(
  draft: EditableProviderSettings,
  persisted: EditableProviderSettings | undefined,
  discovery: ProviderDiscoveryInfo | undefined,
  inspectedVersion: string | null | undefined,
  language: Language,
): { label: string; tone: "ok" | "warn" | "error" | "muted" } {
  const version = inspectedVersion ?? discovery?.version ?? null;
  const versionSuffix = version ? ` · ${version}` : "";

  if (!draft.enabled) {
    return {
      label: text(language, "꺼짐", "Off"),
      tone: "muted",
    };
  }

  if (draft.provider === "claude_code" && !draft.oauthConsent) {
    return {
      label: text(language, "조회 방식 선택", "Choose access"),
      tone: "muted",
    };
  }

  const unchangedEnabled =
    persisted?.enabled === true &&
    persisted.executablePath === draft.executablePath &&
    (persisted.oauthConsent ?? false) === (draft.oauthConsent ?? false);
  if (unchangedEnabled && discovery) {
    switch (discovery.connection) {
      case "consent_required":
        return {
          label: text(language, "동의 필요", "Consent required"),
          tone: "warn",
        };
      case "ready":
      case "no_limits":
        return {
          label: `${text(language, "탐지됨", "Detected")}${versionSuffix}`,
          tone: "ok",
        };
      case "stale":
        return {
          label: text(language, "업데이트 지연", "Update delayed"),
          tone: "warn",
        };
      case "login_required":
        return {
          label: text(language, "로그인 필요", "Login required"),
          tone: "warn",
        };
      case "unsupported_auth":
        return {
          label:
            discovery.issueCode === "apiKeyAuthUnsupported"
              ? text(language, "API 키 인증", "API key auth")
              : text(language, "지원하지 않는 인증", "Unsupported auth"),
          tone: "warn",
        };
      case "cli_unsupported":
        return {
          label: text(language, "미지원 버전", "Unsupported version"),
          tone: "error",
        };
      case "cli_missing":
        return {
          label: text(language, "미설치", "Not installed"),
          tone: "error",
        };
      case "error":
        return {
          label: text(language, "오류", "Error"),
          tone: "error",
        };
      default:
        break;
    }
  }

  if (inspectedVersion) {
    return {
      label: `${text(language, "탐지됨", "Detected")} · ${inspectedVersion}`,
      tone: "ok",
    };
  }
  if (discovery?.detected && discovery.compatible) {
    return {
      label: `${text(language, "탐지됨", "Detected")}${versionSuffix}`,
      tone: "ok",
    };
  }
  if (discovery && !discovery.detected) {
    return {
      label: text(language, "미설치", "Not installed"),
      tone: "error",
    };
  }
  return {
    label: text(language, "확인 중", "Checking"),
    tone: "muted",
  };
}

type StatusLineActionKind = "connect" | "reconnect" | "disconnect";

interface PendingStatusLineAction {
  action: StatusLineActionKind;
  profile: StatusLineProfileView;
}

function statusLineBadge(
  status: StatusLineStatus,
  language: Language,
): { label: string; tone: "ok" | "warn" | "error" | "muted" } {
  switch (status) {
    case "connected":
      return { label: text(language, "연결됨", "Connected"), tone: "ok" };
    case "connected-stale":
      return {
        label: text(language, "경로 갱신 필요", "Needs path update"),
        tone: "warn",
      };
    case "nested":
      return {
        label: text(language, "중첩 연결됨", "Nested"),
        tone: "ok",
      };
    case "external":
      return {
        label: text(language, "외부 명령 있음", "External command"),
        tone: "muted",
      };
    case "displaced":
      return {
        label: text(language, "다른 도구가 변경함", "Changed by another tool"),
        tone: "warn",
      };
    case "blocked":
      return {
        label: text(language, "정책·설정으로 차단됨", "Blocked by policy"),
        tone: "error",
      };
    case "absent":
    default:
      return {
        label: text(language, "미연결", "Not connected"),
        tone: "muted",
      };
  }
}

function blockedReasonMessage(
  reason: BlockedReason | null,
  language: Language,
) {
  switch (reason) {
    case "allowManagedHooksOnly":
      return text(
        language,
        "관리자 정책(allowManagedHooksOnly)으로 사용자 statusLine이 비활성화되어 있습니다. OAuth 사용량 조회를 이용하거나 관리자에게 문의하세요.",
        "User statusLine is disabled by managed policy (allowManagedHooksOnly). Use OAuth usage polling or contact your administrator.",
      );
    case "managedStatusLine":
      return text(
        language,
        "관리자 정책에 managed statusLine이 설정되어 사용자 설정을 연결할 수 없습니다. OAuth 사용량 조회를 이용하세요.",
        "A managed statusLine policy overrides user settings, so connecting is disabled. Use OAuth usage polling instead.",
      );
    case "disableAllHooks":
      return text(
        language,
        "disableAllHooks 설정이 켜져 있어 statusLine이 실행되지 않습니다. Claude 설정에서 disableAllHooks를 끄면 연결할 수 있습니다.",
        "statusLine does not run while disableAllHooks is enabled. Turn off disableAllHooks in Claude settings to connect.",
      );
    default:
      return text(
        language,
        "정책 또는 설정으로 statusLine이 비활성화되어 있습니다.",
        "statusLine is disabled by policy or configuration.",
      );
  }
}

function statusLineGuidance(
  profile: StatusLineProfileView,
  language: Language,
): string | null {
  switch (profile.status) {
    case "blocked":
      return blockedReasonMessage(profile.blockedReason, language);
    case "displaced":
      return profile.pingPongDetected
        ? text(
            language,
            "24시간 이내에 다른 도구가 statusLine을 다시 변경했습니다. 충돌을 피하려면 다른 도구의 체이닝 기능을 사용하거나 OAuth만 사용하세요.",
            "Another tool replaced statusLine again within 24 hours. To avoid conflicts, use that tool's chaining feature or OAuth-only mode.",
          )
        : text(
            language,
            "다른 도구가 statusLine을 변경했습니다. 자동 재연결하지 않으며, 원하면 [다시 연결]로 현재 외부 명령을 감쌀 수 있습니다.",
            "Another tool changed statusLine. QuotaPacer will not auto-reconnect; click Reconnect if you want to wrap the current command.",
          );
    case "nested":
      return text(
        language,
        "다른 도구가 QuotaPacer 브리지를 감싸고 있습니다. 연결된 상태로 간주하며 설정 파일을 수정하지 않습니다.",
        "Another tool is wrapping QuotaPacer's bridge. It is treated as connected and the settings file will not be modified.",
      );
    default:
      return null;
  }
}

function ipcIssueMessage(
  issue: StatusLineIpcIssue | null | undefined,
  language: Language,
): string | null {
  switch (issue) {
    case "socketDirSymlink":
      return text(
        language,
        "statusLine 수신 폴더가 심볼릭 링크라 보안을 위해 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
        "Live statusLine receiving is disabled for security because the socket directory is a symbolic link. Other features such as OAuth polling continue to work.",
      );
    case "socketDirNotDirectory":
      return text(
        language,
        "statusLine 수신 폴더 경로에 일반 파일이 있어 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
        "Live statusLine receiving is disabled because a non-directory entry occupies the socket directory path. Other features such as OAuth polling continue to work.",
      );
    case "socketDirWrongOwner":
      return text(
        language,
        "statusLine 수신 폴더의 소유자가 현재 사용자와 달라 보안을 위해 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
        "Live statusLine receiving is disabled for security because the socket directory is not owned by the current user. Other features such as OAuth polling continue to work.",
      );
    case "socketDirInsecurePermissions":
      return text(
        language,
        "statusLine 수신 폴더 권한이 0700(현재 사용자 전용)이 아니어서 실시간 수신을 비활성화했습니다. 폴더 권한을 확인하거나 OAuth 조회를 이용하세요.",
        "Live statusLine receiving is disabled because the socket directory does not have 0700 (owner-only) permissions. Check directory permissions or use OAuth polling.",
      );
    case "socketPathNotOwnedSocket":
      return text(
        language,
        "statusLine 소켓 경로에 현재 사용자 소유의 소켓이 아닌 파일이 있어 실시간 수신을 비활성화했습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
        "Live statusLine receiving is disabled because the socket path is occupied by a file that is not an owned Unix socket. Other features such as OAuth polling continue to work.",
      );
    case "serverStartFailed":
      return text(
        language,
        "statusLine 실시간 수신 통로를 열지 못해 비활성화되었습니다. OAuth 조회 등 다른 기능은 계속 동작합니다.",
        "Live statusLine receiving is disabled because the local IPC listener could not be started. Other features such as OAuth polling continue to work.",
      );
    default:
      return null;
  }
}

function formatStatusLineReceivedAt(
  timestamp: number | null,
  language: Language,
) {
  if (timestamp === null) {
    return text(language, "수신 기록 없음", "No data received yet");
  }
  return formatResetTime(timestamp, language);
}

function weekdayWeightsValid(weights: number[]) {
  return (
    weights.length === 7 &&
    weights.every(
      (value) => Number.isInteger(value) && value >= 0 && value <= 10,
    ) &&
    weights.some((value) => value > 0)
  );
}

export function normalizeWeekdayWeights(weights: number[]) {
  const effectiveWeights = weekdayWeightsValid(weights)
    ? weights
    : DEFAULT_WEEKDAY_WEIGHTS;
  const total = effectiveWeights.reduce((sum, value) => sum + value, 0);
  const rawTenths = effectiveWeights.map((value) => (value / total) * 1000);
  const tenths = rawTenths.map(Math.floor);
  const remaining = 1000 - tenths.reduce((sum, value) => sum + value, 0);
  const order = rawTenths
    .map((value, index) => ({
      index,
      remainder: value - Math.floor(value),
    }))
    .sort(
      (left, right) =>
        right.remainder - left.remainder || left.index - right.index,
    );

  for (let index = 0; index < remaining; index += 1) {
    tenths[order[index].index] += 1;
  }

  return tenths.map((value) => value / 10);
}

function weekdayWeightLabel(
  language: EditableSettings["language"],
  weight: number,
) {
  if (weight === 0) return text(language, "사용 안 함", "Off");
  if (weight <= 2) return text(language, "매우 낮음", "Very low");
  if (weight <= 4) return text(language, "낮음", "Low");
  if (weight === 5) return text(language, "보통", "Medium");
  if (weight <= 8) return text(language, "높음", "High");
  return text(language, "매우 높음", "Very high");
}

function isSettingsSection(value: unknown): value is SettingsSection {
  return value === "claude" || value === "weekly-plan" || value === "services";
}

function SettingsApp() {
  const [persistedSettings, setPersistedSettings] = useState(
    DEFAULT_EDITABLE_SETTINGS,
  );
  const [draftSettings, setDraftSettings] = useState(DEFAULT_EDITABLE_SETTINGS);
  const [persistedLaunchAtLogin, setPersistedLaunchAtLogin] = useState(false);
  const [draftLaunchAtLogin, setDraftLaunchAtLogin] = useState(false);
  const [providerDiscovery, setProviderDiscovery] = useState<
    ProviderDiscoveryInfo[]
  >([]);
  const [overlayVisible, setOverlayVisible] = useState(true);
  const [weeklyResets, setWeeklyResets] = useState<[ProviderId, number][]>([]);
  const [statusLineProfiles, setStatusLineProfiles] = useState<
    StatusLineProfileView[]
  >([]);
  const [statusLineActionPending, setStatusLineActionPending] = useState<
    string | null
  >(null);
  const [pendingStatusLineAction, setPendingStatusLineAction] =
    useState<PendingStatusLineAction | null>(null);
  const [statusLineFeedback, setStatusLineFeedback] = useState<string | null>(
    null,
  );
  const [inspectedVersions, setInspectedVersions] = useState<
    Partial<Record<ProviderId, string | null>>
  >({});
  const [inspectingProvider, setInspectingProvider] =
    useState<ProviderId | null>(null);
  const [sessionId, setSessionId] = useState<number | null>(null);
  const [permission, setPermission] = useState<PermissionStatus>("checking");
  const [message, setMessage] = useState("");
  const [saving, setSaving] = useState(false);
  const [requestingPermission, setRequestingPermission] = useState(false);
  const [clearingHistory, setClearingHistory] = useState(false);
  const [clearHistoryDialogOpen, setClearHistoryDialogOpen] = useState(false);
  const [closeDialogOpen, setCloseDialogOpen] = useState(false);
  const [pendingClose, setPendingClose] = useState(false);
  const [languageListboxOpen, setLanguageListboxOpen] = useState(false);
  const [activeLanguageIndex, setActiveLanguageIndex] = useState(0);
  const [opacityTooltipVisible, setOpacityTooltipVisible] = useState(false);
  const [weightMessage, setWeightMessage] = useState(
    "막대를 움직여 주간 사용 패턴을 만들어보세요.",
  );
  const sessionIdRef = useRef<number | null>(null);
  const sessionLoadRunningRef = useRef(false);
  const sessionReloadRequestedRef = useRef(false);
  const previewRevisionRef = useRef(0);
  const languagePreviewRevisionRef = useRef(0);
  const previewFrameRef = useRef<number | null>(null);
  const pendingOpacityRef = useRef(DEFAULT_OVERLAY_OPACITY);
  const requestCloseRef = useRef<() => void>(() => undefined);
  const languageListboxRef = useRef<HTMLDivElement | null>(null);
  const languageTriggerRef = useRef<HTMLButtonElement | null>(null);
  const opacityTooltipTimerRef = useRef<number | null>(null);
  const opacityPointerActiveRef = useRef(false);

  const paceSettings = draftSettings.paceSettings;
  const opacity = draftSettings.overlayOpacity;
  const language = draftSettings.language;
  const dayLabels = language === "en" ? ENGLISH_DAY_LABELS : KOREAN_DAY_LABELS;
  const fullDayLabels =
    language === "en" ? ENGLISH_FULL_DAY_LABELS : KOREAN_FULL_DAY_LABELS;
  const weekdayAllocations = useMemo(
    () => normalizeWeekdayWeights(paceSettings.weekdayWeights),
    [paceSettings.weekdayWeights],
  );
  const weightsValid = weekdayWeightsValid(paceSettings.weekdayWeights);
  const activeWeightPreset = Object.entries(WEEKDAY_WEIGHT_PRESETS).find(
    ([, weights]) =>
      weights.every(
        (weight, index) => weight === paceSettings.weekdayWeights[index],
      ),
  )?.[0];
  const [planOpened, setPlanOpened] = useState(false);
  const savedProviders = normalizeProviders(persistedSettings.providers);
  const draftProviders = normalizeProviders(draftSettings.providers);
  const needsSetup = savedProviders.every(
    (p) =>
      !p.enabled &&
      !p.executablePath &&
      providerDiscovery.some(
        (info) =>
          info.provider === p.provider &&
          info.initialScanCompleted &&
          !info.detected,
      ),
  );
  const scanning =
    !draftProviders.some((p) => p.enabled) &&
    providerDiscovery.some((info) => !info.initialScanCompleted);
  const dirty =
    !settingsEqual(persistedSettings, draftSettings) ||
    persistedLaunchAtLogin !== draftLaunchAtLogin;
  const formBusy =
    saving || requestingPermission || inspectingProvider !== null;
  const selectedLanguageIndex = Math.max(
    0,
    LANGUAGE_OPTIONS.findIndex((option) => option.value === language),
  );
  const selectedLanguageOption = LANGUAGE_OPTIONS[selectedLanguageIndex];
  const opacityTooltipPosition =
    ((opacity - MIN_OVERLAY_OPACITY) / (100 - MIN_OVERLAY_OPACITY)) * 100;
  const opacityTooltipOffset = 8 - opacityTooltipPosition * 0.16;

  const clearOpacityTooltipTimer = useCallback(() => {
    if (opacityTooltipTimerRef.current !== null) {
      window.clearTimeout(opacityTooltipTimerRef.current);
      opacityTooltipTimerRef.current = null;
    }
  }, []);

  const hideOpacityTooltip = useCallback(() => {
    clearOpacityTooltipTimer();
    opacityPointerActiveRef.current = false;
    setOpacityTooltipVisible(false);
  }, [clearOpacityTooltipTimer]);

  const showOpacityTooltip = useCallback(
    (autoHide: boolean) => {
      clearOpacityTooltipTimer();
      setOpacityTooltipVisible(true);
      if (autoHide) {
        opacityTooltipTimerRef.current = window.setTimeout(() => {
          opacityTooltipTimerRef.current = null;
          setOpacityTooltipVisible(false);
        }, 900);
      }
    },
    [clearOpacityTooltipTimer],
  );

  const cancelScheduledPreview = useCallback(() => {
    if (previewFrameRef.current !== null) {
      window.cancelAnimationFrame(previewFrameRef.current);
      previewFrameRef.current = null;
    }
  }, []);

  const applySession = useCallback(
    (session: SettingsSession) => {
      cancelScheduledPreview();
      hideOpacityTooltip();
      const launchAtLogin = session.launchAtLogin ?? false;
      const normalizedSessionSettings: EditableSettings = {
        ...session.settings,
        providers: normalizeProviders(session.settings.providers),
      };
      const recovered = !weekdayWeightsValid(
        normalizedSessionSettings.paceSettings.weekdayWeights,
      );
      const recoveredSettings = recovered
        ? {
            ...normalizedSessionSettings,
            paceSettings: {
              ...normalizedSessionSettings.paceSettings,
              weekdayWeights: [...DEFAULT_WEEKDAY_WEIGHTS],
            },
          }
        : normalizedSessionSettings;
      sessionIdRef.current = session.sessionId;
      previewRevisionRef.current = 0;
      languagePreviewRevisionRef.current = 0;
      pendingOpacityRef.current = normalizedSessionSettings.overlayOpacity;
      setSessionId(session.sessionId);
      setPersistedSettings(normalizedSessionSettings);
      setDraftSettings(recoveredSettings);
      setProviderDiscovery(session.providerDiscovery ?? []);
      setOverlayVisible(session.overlayVisible ?? true);
      setWeeklyResets(session.weeklyResets ?? []);
      setInspectedVersions({});
      setPersistedLaunchAtLogin(launchAtLogin);
      setDraftLaunchAtLogin(launchAtLogin);
      setCloseDialogOpen(false);
      setClearHistoryDialogOpen(false);
      setLanguageListboxOpen(false);
      setActiveLanguageIndex(
        Math.max(
          0,
          LANGUAGE_OPTIONS.findIndex(
            (option) => option.value === recoveredSettings.language,
          ),
        ),
      );
      setWeightMessage(
        recovered
          ? text(
              recoveredSettings.language,
              "잘못된 요일별 강도 초안을 균등 배분으로 복구했습니다.",
              "Invalid daily intensity values were restored to an even distribution.",
            )
          : text(
              recoveredSettings.language,
              "막대를 움직여 주간 사용 패턴을 만들어보세요.",
              "Move the bars to shape your weekly usage pattern.",
            ),
      );
      return recovered;
    },
    [cancelScheduledPreview, hideOpacityTooltip],
  );

  const loadSession = useCallback(async () => {
    if (sessionLoadRunningRef.current) {
      sessionReloadRequestedRef.current = true;
      return;
    }
    sessionLoadRunningRef.current = true;
    do {
      sessionReloadRequestedRef.current = false;
      cancelScheduledPreview();
      try {
        const session = await invoke<SettingsSession>("begin_settings_session");
        const profiles = await invoke<StatusLineProfileView[]>(
          "get_claude_statusline_state",
        ).catch(() => []);
        const recovered = applySession(session);
        setStatusLineProfiles(Array.isArray(profiles) ? profiles : []);
        setStatusLineFeedback(null);
        setPendingStatusLineAction(null);
        setMessage(
          recovered
            ? text(
                session.settings.language,
                "잘못된 요일별 강도 초안을 균등 배분으로 복구했습니다.",
                "Invalid daily intensity values were restored to an even distribution.",
              )
            : "",
        );
      } catch (error) {
        setMessage(String(error));
      }
    } while (sessionReloadRequestedRef.current);
    sessionLoadRunningRef.current = false;
  }, [applySession, cancelScheduledPreview]);

  const refreshPermission = useCallback(() => {
    setPermission("checking");
    void isPermissionGranted()
      .then((granted) => setPermission(granted ? "granted" : "denied"))
      .catch(() => setPermission("denied"));
  }, []);

  const scheduleOpacityPreview = useCallback((overlayOpacity: number) => {
    pendingOpacityRef.current = overlayOpacity;
    if (previewFrameRef.current !== null) return;
    previewFrameRef.current = window.requestAnimationFrame(() => {
      previewFrameRef.current = null;
      const activeSessionId = sessionIdRef.current;
      if (activeSessionId === null) return;
      const revision = ++previewRevisionRef.current;
      void invoke("preview_overlay_opacity", {
        sessionId: activeSessionId,
        revision,
        overlayOpacity: pendingOpacityRef.current,
      }).catch((error) => {
        if (sessionIdRef.current === activeSessionId) {
          setMessage(String(error));
        }
      });
    });
  }, []);

  const previewLanguage = (nextLanguage: EditableSettings["language"]) => {
    const activeSessionId = sessionIdRef.current;
    if (activeSessionId === null) return;
    const revision = ++languagePreviewRevisionRef.current;
    void invoke("preview_language", {
      sessionId: activeSessionId,
      revision,
      language: nextLanguage,
    }).catch((error) => {
      if (
        sessionIdRef.current === activeSessionId &&
        languagePreviewRevisionRef.current === revision
      ) {
        setMessage(String(error));
      }
    });
  };

  const openLanguageListbox = () => {
    if (formBusy) return;
    setActiveLanguageIndex(selectedLanguageIndex);
    setLanguageListboxOpen(true);
  };

  const closeLanguageListbox = () => {
    setLanguageListboxOpen(false);
  };

  const selectLanguage = (nextLanguage: EditableSettings["language"]) => {
    closeLanguageListbox();
    languageTriggerRef.current?.focus();
    if (nextLanguage === language) return;
    setDraftSettings((current) => ({
      ...current,
      language: nextLanguage,
    }));
    previewLanguage(nextLanguage);
    setWeightMessage(
      text(
        nextLanguage,
        "막대를 움직여 주간 사용 패턴을 만들어보세요.",
        "Move the bars to shape your weekly usage pattern.",
      ),
    );
    setMessage("");
  };

  const cancelSessionAndHide = useCallback(async () => {
    cancelScheduledPreview();
    hideOpacityTooltip();
    const activeSessionId = sessionIdRef.current;
    try {
      if (activeSessionId !== null) {
        await invoke("cancel_settings_session", {
          sessionId: activeSessionId,
        });
      }
      sessionIdRef.current = null;
      setSessionId(null);
      setDraftSettings(persistedSettings);
      setDraftLaunchAtLogin(persistedLaunchAtLogin);
      setInspectedVersions({});
      setCloseDialogOpen(false);
      setMessage("");
      await invoke("close_settings_window");
    } catch (error) {
      setMessage(String(error));
    }
  }, [
    cancelScheduledPreview,
    hideOpacityTooltip,
    persistedLaunchAtLogin,
    persistedSettings,
  ]);

  const requestClose = useCallback(() => {
    if (formBusy) {
      setPendingClose(true);
      return;
    }
    if (dirty) {
      setCloseDialogOpen(true);
      return;
    }
    void cancelSessionAndHide();
  }, [cancelSessionAndHide, dirty, formBusy]);

  useEffect(() => {
    requestCloseRef.current = requestClose;
  }, [requestClose]);

  useEffect(() => {
    const initialLoad = window.setTimeout(() => {
      void loadSession();
      refreshPermission();
    }, 0);
    const unlistenOpened = listen("ui://settings-opened", () => {
      void loadSession();
      refreshPermission();
    });
    return () => {
      window.clearTimeout(initialLoad);
      cancelScheduledPreview();
      clearOpacityTooltipTimer();
      void unlistenOpened.then((unlisten) => unlisten());
    };
  }, [
    cancelScheduledPreview,
    clearOpacityTooltipTimer,
    loadSession,
    refreshPermission,
  ]);

  useLayoutEffect(() => {
    // The settings shell and dark surface CSS have committed; show the lazily
    // created window now without waiting on throttled timers or CLI discovery.
    void invoke("settings_window_ready").catch(() => undefined);
  }, []);

  // Deep link from the overlay (e.g. the lane drawer's weekly plan link). A
  // request sent before this page loaded waits in Rust until taken here.
  const [requestedSection, setRequestedSection] =
    useState<SettingsSection | null>(null);
  useEffect(() => {
    const reveal = (section: unknown) => {
      if (!isSettingsSection(section)) return;
      if (section === "weekly-plan") setPlanOpened(true);
      setRequestedSection(section);
    };
    void invoke<string | null>("take_settings_section")
      .then(reveal)
      .catch(() => undefined);
    const unlistenFocus = listen<string>("ui://settings-focus", (event) =>
      reveal(event.payload),
    );
    return () => {
      void unlistenFocus.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    if (!requestedSection || sessionId === null) return;
    const frame = window.requestAnimationFrame(() => {
      document
        .getElementById(`settings-section-${requestedSection}`)
        ?.scrollIntoView?.({ block: "start", behavior: "smooth" });
      setRequestedSection(null);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [requestedSection, sessionId]);

  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  useEffect(() => {
    if (!languageListboxOpen) return;
    const handlePointerDown = (event: PointerEvent) => {
      if (
        event.target instanceof Node &&
        !languageListboxRef.current?.contains(event.target)
      ) {
        closeLanguageListbox();
      }
    };
    document.addEventListener("pointerdown", handlePointerDown);
    return () => document.removeEventListener("pointerdown", handlePointerDown);
  }, [languageListboxOpen]);

  useEffect(() => {
    const unlistenClose = listen("ui://settings-close-requested", () =>
      requestCloseRef.current(),
    );
    return () => {
      void unlistenClose.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    const unlistenStatusLine = listen<StatusLineProfileView[]>(
      "statusline://updated",
      (event) => {
        if (sessionIdRef.current !== null && Array.isArray(event.payload)) {
          setStatusLineProfiles(event.payload);
        }
      },
    );
    return () => {
      void unlistenStatusLine.then((unlisten) => unlisten());
    };
  }, []);

  const saveRef = useRef<() => void>(() => undefined);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
        event.preventDefault();
        if (
          !languageListboxOpen &&
          !pendingStatusLineAction &&
          !clearHistoryDialogOpen &&
          !closeDialogOpen
        ) {
          saveRef.current();
        }
        return;
      }
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (languageListboxOpen) {
        closeLanguageListbox();
      } else if (pendingStatusLineAction) {
        setPendingStatusLineAction(null);
      } else if (clearHistoryDialogOpen) {
        setClearHistoryDialogOpen(false);
      } else if (closeDialogOpen) {
        setCloseDialogOpen(false);
      } else {
        requestClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    clearHistoryDialogOpen,
    closeDialogOpen,
    languageListboxOpen,
    pendingStatusLineAction,
    requestClose,
  ]);

  useEffect(() => {
    if (!pendingClose || formBusy) return;
    const deferredClose = window.setTimeout(() => {
      setPendingClose(false);
      requestClose();
    }, 0);
    return () => window.clearTimeout(deferredClose);
  }, [formBusy, pendingClose, requestClose]);

  const setWeekdayWeight = (index: number, weight: number) => {
    const nextWeights = paceSettings.weekdayWeights.map(
      (currentWeight, item) => (item === index ? weight : currentWeight),
    );
    if (nextWeights.every((currentWeight) => currentWeight === 0)) {
      setWeightMessage(
        text(
          language,
          "최소 한 요일의 사용 강도는 1 이상이어야 합니다.",
          "At least one day must have an intensity of 1 or higher.",
        ),
      );
      setMessage("");
      return;
    }
    setDraftSettings((current) => ({
      ...current,
      paceSettings: {
        ...current.paceSettings,
        weekdayWeights: nextWeights,
      },
    }));
    setWeightMessage(
      text(
        language,
        `${fullDayLabels[index]} 강도를 ${weight}단계 · ${weekdayWeightLabel(language, weight)}으로 변경했습니다.`,
        `${fullDayLabels[index]} intensity changed to level ${weight} · ${weekdayWeightLabel(language, weight)}.`,
      ),
    );
    setMessage("");
  };

  const applyWeightPreset = (
    preset: keyof typeof WEEKDAY_WEIGHT_PRESETS,
    label: string,
  ) => {
    const weights = WEEKDAY_WEIGHT_PRESETS[preset];
    setDraftSettings((current) => ({
      ...current,
      paceSettings: {
        ...current.paceSettings,
        weekdayWeights: [...weights],
      },
    }));
    setWeightMessage(
      text(
        language,
        `${label} 강도 패턴을 적용했습니다.`,
        `${label} intensity pattern applied.`,
      ),
    );
    setMessage("");
  };

  const setOpacity = (opacityPercent: number) => {
    setDraftSettings((current) => ({
      ...current,
      overlayOpacity: opacityPercent,
    }));
    scheduleOpacityPreview(opacityPercent);
    setMessage("");
  };

  const updateProviderDraft = (
    provider: ProviderId,
    updater: (entry: EditableProviderSettings) => EditableProviderSettings,
  ) => {
    setDraftSettings((current) => ({
      ...current,
      providers: normalizeProviders(current.providers).map((entry) =>
        entry.provider === provider ? updater(entry) : entry,
      ),
    }));
  };

  const toggleProviderEnabled = (provider: ProviderId, enabled: boolean) => {
    updateProviderDraft(provider, (entry) => ({ ...entry, enabled }));
    setMessage("");
  };

  const toggleProviderOAuthConsent = (
    provider: ProviderId,
    oauthConsent: boolean,
  ) => {
    updateProviderDraft(provider, (entry) => ({ ...entry, oauthConsent }));
    setMessage("");
  };

  const toggleProviderScopeVisible = (
    provider: ProviderId,
    scope: string,
    visible: boolean,
  ) => {
    updateProviderDraft(provider, (entry) => {
      const current = normalizeHiddenScopes(entry.hiddenScopes);
      const next = visible
        ? current.filter((item) => item !== scope)
        : normalizeHiddenScopes([...current, scope]);
      return { ...entry, hiddenScopes: next };
    });
    setMessage("");
  };

  const chooseProviderExecutable = async (provider: ProviderId) => {
    const name = providerDisplayName(provider);
    const selected = await open({
      multiple: false,
      directory: false,
      title: text(
        language,
        `${name} CLI 실행 파일 선택`,
        `Choose the ${name} CLI executable`,
      ),
    });
    if (typeof selected !== "string") return;
    setInspectingProvider(provider);
    setMessage("");
    try {
      const cli = await invoke<CliInfo>("inspect_provider_cli", {
        provider,
        path: selected,
      });
      updateProviderDraft(provider, (entry) => ({
        ...entry,
        enabled: true,
        executablePath: selected,
      }));
      setInspectedVersions((current) => ({
        ...current,
        [provider]: cli.version,
      }));
    } catch (error) {
      setMessage(String(error));
    } finally {
      setInspectingProvider(null);
    }
  };

  const clearProviderExecutableDraft = (provider: ProviderId) => {
    updateProviderDraft(provider, (entry) => ({
      ...entry,
      executablePath: null,
    }));
    setInspectedVersions((current) => ({
      ...current,
      [provider]: undefined,
    }));
    setMessage("");
  };

  const toggleProviderNotifications = async (
    provider: ProviderId,
    enabled: boolean,
  ) => {
    if (!enabled) {
      updateProviderDraft(provider, (entry) => ({
        ...entry,
        notificationsEnabled: false,
      }));
      setMessage("");
      return;
    }

    setRequestingPermission(true);
    try {
      let granted = await isPermissionGranted();
      if (!granted) granted = (await requestPermission()) === "granted";
      setPermission(granted ? "granted" : "denied");
      updateProviderDraft(provider, (entry) => ({
        ...entry,
        notificationsEnabled: granted,
      }));
      if (!granted) {
        setMessage(
          text(
            language,
            "알림 권한이 거부되었습니다. 인라인 경고는 계속 표시됩니다.",
            "Notification permission was denied. Inline warnings will remain visible.",
          ),
        );
      }
    } catch {
      setPermission("denied");
      setMessage(
        text(
          language,
          "알림 권한을 확인할 수 없습니다. 인라인 경고는 계속 표시됩니다.",
          "Notification permission could not be checked. Inline warnings will remain visible.",
        ),
      );
    } finally {
      setRequestingPermission(false);
    }
  };

  const executeStatusLineAction = async () => {
    const pending = pendingStatusLineAction;
    if (!pending) return;
    setPendingStatusLineAction(null);
    setStatusLineActionPending(pending.profile.settingsPath);
    setStatusLineFeedback(null);
    try {
      const command =
        pending.action === "disconnect"
          ? "disconnect_claude_statusline"
          : "connect_claude_statusline";
      const updated = await invoke<StatusLineProfileView[]>(command, {
        settingsPath: pending.profile.settingsPath,
      });
      setStatusLineProfiles(Array.isArray(updated) ? updated : []);
      setStatusLineFeedback(
        pending.action === "disconnect"
          ? text(
              language,
              "statusLine 연결을 해제하고 원래 설정을 복원했습니다.",
              "Disconnected statusLine and restored the previous setting.",
            )
          : text(
              language,
              "statusLine을 연결했습니다.",
              "Connected statusLine.",
            ),
      );
    } catch (error) {
      setStatusLineFeedback(String(error));
    } finally {
      setStatusLineActionPending(null);
    }
  };

  const save = async (closeAfterSave = false) => {
    const activeSessionId = sessionIdRef.current;
    if (activeSessionId === null || !weightsValid || formBusy) {
      return;
    }
    cancelScheduledPreview();
    setSaving(true);
    setMessage("");
    try {
      const session = await invoke<SettingsSession>("save_editable_settings", {
        sessionId: activeSessionId,
        settings: draftSettings,
        launchAtLogin: draftLaunchAtLogin,
      });
      applySession(session);
      setMessage(
        text(
          session.settings.language,
          "설정을 저장했습니다.",
          "Settings saved.",
        ),
      );
      if (closeAfterSave) {
        await invoke("cancel_settings_session", {
          sessionId: session.sessionId,
        });
        sessionIdRef.current = null;
        setSessionId(null);
        await invoke("close_settings_window");
      }
    } catch (error) {
      setMessage(String(error));
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    saveRef.current = () => {
      if (dirty) void save();
    };
  });

  const clearHistory = async () => {
    setClearHistoryDialogOpen(false);
    setClearingHistory(true);
    setMessage("");
    try {
      await invoke("clear_pace_history");
      setMessage(
        text(
          language,
          "최근 페이스 이력과 알림 상태를 삭제했습니다.",
          "Recent pace history and notification state were deleted.",
        ),
      );
    } catch (error) {
      setMessage(String(error));
    } finally {
      setClearingHistory(false);
    }
  };

  return (
    <main className="settings-page">
      <header className="settings-header" data-tauri-drag-region>
        <div data-tauri-drag-region>
          <p data-tauri-drag-region>QuotaPacer</p>
          <h1 data-tauri-drag-region>{text(language, "설정", "Settings")}</h1>
        </div>
        <button
          className="settings-close"
          type="button"
          aria-label={text(language, "설정 닫기", "Close settings")}
          title={text(language, "닫기", "Close")}
          onClick={requestClose}
        >
          <svg viewBox="0 0 16 16" aria-hidden="true">
            <path d="M4 4l8 8M12 4l-8 8" />
          </svg>
        </button>
      </header>

      <div
        className="settings-content qp-scroll"
        onScroll={closeLanguageListbox}
      >
        <section
          id="settings-section-services"
          aria-label={text(language, "서비스 연결", "Connected services")}
        >
          <div className="services-heading">
            <h2>{text(language, "서비스 연결", "Connected services")}</h2>
            <p className="section-help">
              {needsSetup && draftProviders.some((p) => p.enabled)
                ? text(
                    language,
                    "실행 파일과 조회 방식을 확인한 뒤 저장하면 사용량 수집을 시작합니다.",
                    "Check the executable and access settings, then save to start tracking usage.",
                  )
                : needsSetup
                  ? text(
                      language,
                      "CLI를 찾지 못했습니다. 설치한 서비스의 실행 파일을 선택하거나 서비스를 켠 뒤 저장하세요.",
                      "No CLI found. Choose an installed CLI or turn on a service for automatic detection, then save.",
                    )
                  : scanning
                    ? text(
                        language,
                        "설치된 CLI를 찾고 있습니다.",
                        "Looking for installed CLIs…",
                      )
                    : text(
                        language,
                        "서비스와 실행 파일, OS 알림 변경은 저장 후 적용됩니다.",
                        "Service, executable and OS notification changes apply on save.",
                      )}
            </p>
          </div>
          <div className="provider-card-list">
            {draftProviders.map((draftEntry, index) => {
              const provider = draftEntry.provider;
              const name = providerDisplayName(provider);
              const persistedEntry = savedProviders[index];
              const pending = !providerEqual(draftEntry, persistedEntry);
              const discovery = providerDiscovery.find(
                (item) => item.provider === provider,
              );
              const badge = providerStatusBadge(
                draftEntry,
                persistedEntry,
                discovery,
                inspectedVersions[provider],
                language,
              );
              const linked = statusLineProfiles.find(
                (p) => p.status === "connected" && !p.ipcIssue,
              );
              if (
                provider === "claude_code" &&
                draftEntry.enabled &&
                !draftEntry.oauthConsent &&
                linked
              ) {
                badge.label =
                  linked.lastReceivedAt != null
                    ? text(language, "세션 연동 중", "Session linked")
                    : text(language, "세션 수신 대기", "Waiting for session");
                badge.tone = linked.lastReceivedAt != null ? "ok" : "muted";
              }
              const visibleProfiles = draftEntry.enabled
                ? statusLineProfiles
                : statusLineProfiles.filter(
                    (p) =>
                      p.status === "connected" ||
                      p.status === "connected-stale",
                  );
              const showDetectedHint =
                !draftEntry.enabled &&
                Boolean(discovery?.initialScanCompleted) &&
                Boolean(discovery?.detected) &&
                Boolean(discovery?.compatible);
              const observedScopes = normalizeHiddenScopes(
                discovery?.availableScopes,
              );
              const hasBaseWindows = Boolean(discovery?.hasBaseWindows);
              const persistedHidden = normalizeHiddenScopes(
                persistedEntry?.hiddenScopes,
              );
              const draftHidden = normalizeHiddenScopes(
                draftEntry.hiddenScopes,
              );
              const allScopes = normalizeHiddenScopes([
                ...observedScopes,
                ...persistedHidden,
                ...draftHidden,
              ]);
              const showScopes =
                allScopes.length >= 2 ||
                (allScopes.length === 1 &&
                  (hasBaseWindows ||
                    persistedHidden.length > 0 ||
                    draftHidden.length > 0));
              const visibleObservedCount = observedScopes.filter(
                (scope) => !draftHidden.includes(scope),
              ).length;

              return (
                <div
                  className={`provider-card ${!draftEntry.enabled ? "is-collapsed" : ""}`}
                  key={provider}
                  id={
                    provider === "claude_code"
                      ? "settings-section-claude"
                      : undefined
                  }
                >
                  <div className="provider-card-header">
                    <div className="provider-card-title">
                      <h3>
                        <ProviderIcon provider={provider} size={16} />
                        {name}
                      </h3>
                      <span className={`provider-badge tone-${badge.tone}`}>
                        {badge.label}
                      </span>
                      {pending && (
                        <span className="provider-pending">
                          {text(language, "저장 전", "Unsaved")}
                        </span>
                      )}
                      {!draftEntry.enabled && !pending && needsSetup && (
                        <button
                          type="button"
                          className="secondary-button compact-button"
                          aria-label={text(
                            language,
                            `${name} 실행 파일 선택 후 켜기`,
                            `Choose ${name} CLI and enable`,
                          )}
                          disabled={formBusy || sessionId === null}
                          onClick={() =>
                            void chooseProviderExecutable(provider)
                          }
                        >
                          {text(
                            language,
                            "파일 선택 후 켜기",
                            "Choose & enable",
                          )}
                        </button>
                      )}
                      {!pending && showDetectedHint && (
                        <button
                          type="button"
                          className="provider-detected-hint"
                          disabled={formBusy || sessionId === null}
                          onClick={() => toggleProviderEnabled(provider, true)}
                        >
                          {text(
                            language,
                            "발견됨 · 켜기",
                            "Detected · Turn on",
                          )}
                        </button>
                      )}
                    </div>
                    <label className="switch">
                      <input
                        type="checkbox"
                        aria-label={text(
                          language,
                          `${name} 사용`,
                          `Enable ${name}`,
                        )}
                        checked={draftEntry.enabled}
                        disabled={formBusy || sessionId === null}
                        onChange={(event) =>
                          toggleProviderEnabled(provider, event.target.checked)
                        }
                      />
                      <span />
                    </label>
                  </div>

                  {draftEntry.enabled && (
                    <>
                      {!pending &&
                        discovery?.connection === "login_required" && (
                          <p className="provider-consent-help">
                            {text(
                              language,
                              "CLI에서 로그인한 뒤 오버레이 메뉴에서 새로고침하세요.",
                              "Sign in via the CLI, then choose Refresh in the overlay menu.",
                            )}
                          </p>
                        )}
                      <div className="provider-card-row">
                        <div className="provider-path-copy">
                          <span className="provider-row-label">
                            {text(language, "실행 파일", "Executable")}
                          </span>
                          <span className="provider-path-value">
                            {draftEntry.executablePath ??
                              (discovery?.detectedPath
                                ? text(
                                    language,
                                    `자동 탐지 (${discovery.detectedPath})`,
                                    `Auto-detect (${discovery.detectedPath})`,
                                  )
                                : discovery?.initialScanCompleted &&
                                    !discovery.detected
                                  ? text(
                                      language,
                                      "자동 탐지 실패 · 실행 파일을 선택하세요",
                                      "Not found · Choose an executable",
                                    )
                                  : text(language, "자동 탐지", "Auto-detect"))}
                          </span>
                        </div>
                        <div className="provider-path-actions">
                          <button
                            type="button"
                            className="secondary-button compact-button"
                            disabled={formBusy || sessionId === null}
                            aria-label={text(
                              language,
                              `${name} 실행 파일 선택`,
                              `Choose ${name} executable`,
                            )}
                            onClick={() =>
                              void chooseProviderExecutable(provider)
                            }
                          >
                            {inspectingProvider === provider
                              ? text(language, "확인 중", "Checking")
                              : text(language, "선택", "Choose")}
                          </button>
                          {draftEntry.executablePath !== null && (
                            <button
                              type="button"
                              className="secondary-button compact-button"
                              disabled={formBusy || sessionId === null}
                              onClick={() =>
                                clearProviderExecutableDraft(provider)
                              }
                            >
                              {text(
                                language,
                                "자동 탐지로 되돌리기",
                                "Reset to auto-detect",
                              )}
                            </button>
                          )}
                        </div>
                      </div>

                      {provider === "claude_code" && (
                        <div className="provider-card-row provider-consent-row">
                          <div className="provider-consent-copy">
                            <span className="provider-row-label">
                              {text(
                                language,
                                "상시 조회 허용 · 저장 시 적용",
                                "Allow background checks · applies on save",
                              )}
                            </span>
                            <p className="provider-consent-help">
                              {text(
                                language,
                                "로컬 Claude 로그인 토큰을 조회할 때마다 읽어 Anthropic 사용량 API에만 보냅니다. 토큰을 저장하거나 갱신하지 않습니다.",
                                "Reads your local Claude login token on each check and sends it only to the Anthropic usage API. Tokens are never stored or refreshed.",
                              )}
                            </p>
                          </div>
                          <label className="switch">
                            <input
                              type="checkbox"
                              aria-label={text(
                                language,
                                "Claude Code 사용량 조회 동의",
                                "Claude Code usage API consent",
                              )}
                              checked={draftEntry.oauthConsent ?? false}
                              disabled={formBusy || sessionId === null}
                              onChange={(event) =>
                                toggleProviderOAuthConsent(
                                  provider,
                                  event.target.checked,
                                )
                              }
                            />
                            <span />
                          </label>
                        </div>
                      )}
                    </>
                  )}
                  {provider === "claude_code" &&
                    (visibleProfiles.length > 0 || statusLineFeedback) && (
                      <div
                        className="provider-card-row provider-statusline-section"
                        aria-label={text(
                          language,
                          "Claude Code statusLine 연동",
                          "Claude Code statusLine integration",
                        )}
                      >
                        {visibleProfiles.map((profile) => {
                          const slBadge = statusLineBadge(
                            profile.status,
                            language,
                          );
                          const guidance = statusLineGuidance(
                            profile,
                            language,
                          );
                          const ipcWarning = ipcIssueMessage(
                            profile.ipcIssue,
                            language,
                          );
                          const displayedCommand =
                            profile.decodedOriginalCommand ??
                            profile.currentCommand;
                          const isBusy =
                            statusLineActionPending === profile.settingsPath;
                          const canConnect =
                            profile.status === "absent" ||
                            profile.status === "external";
                          const canReconnect =
                            draftEntry.enabled &&
                            (profile.status === "displaced" ||
                              profile.status === "connected-stale");
                          const canDisconnect =
                            profile.status === "connected" ||
                            profile.status === "connected-stale";

                          return (
                            <div
                              className="statusline-profile"
                              key={profile.profileId}
                            >
                              <div className="statusline-profile-header">
                                <div className="statusline-profile-title">
                                  <span className="provider-row-label">
                                    statusLine
                                  </span>
                                  <span
                                    className={`provider-badge tone-${slBadge.tone}`}
                                  >
                                    {slBadge.label}
                                  </span>
                                </div>
                                <div className="statusline-actions">
                                  {canConnect && (
                                    <button
                                      type="button"
                                      className="secondary-button compact-button"
                                      disabled={isBusy}
                                      onClick={() =>
                                        setPendingStatusLineAction({
                                          action: "connect",
                                          profile,
                                        })
                                      }
                                    >
                                      {text(
                                        language,
                                        "statusLine 연결",
                                        "Connect statusLine",
                                      )}
                                    </button>
                                  )}
                                  {canReconnect && (
                                    <button
                                      type="button"
                                      className="secondary-button compact-button"
                                      disabled={isBusy}
                                      onClick={() =>
                                        setPendingStatusLineAction({
                                          action: "reconnect",
                                          profile,
                                        })
                                      }
                                    >
                                      {text(language, "다시 연결", "Reconnect")}
                                    </button>
                                  )}
                                  {canDisconnect && (
                                    <button
                                      type="button"
                                      className="secondary-button compact-button"
                                      disabled={isBusy}
                                      onClick={() =>
                                        setPendingStatusLineAction({
                                          action: "disconnect",
                                          profile,
                                        })
                                      }
                                    >
                                      {text(language, "해제", "Disconnect")}
                                    </button>
                                  )}
                                </div>
                              </div>

                              <p className="provider-consent-help">
                                {!draftEntry.enabled
                                  ? text(
                                      language,
                                      "서비스가 꺼져도 statusLine 연결은 유지됩니다.",
                                      "Turning off the service keeps statusLine connected.",
                                    )
                                  : profile.status === "connected" &&
                                      profile.lastReceivedAt == null &&
                                      !ipcWarning
                                    ? text(
                                        language,
                                        "첫 수신 대기 · Claude Code 세션에서 사용량이 도착하면 표시됩니다.",
                                        "Waiting for the first usage update from a Claude Code session.",
                                      )
                                    : text(
                                        language,
                                        "상시 조회 없이 세션 사용량을 받을 수 있습니다.",
                                        "Receive session usage without background checks.",
                                      )}
                              </p>
                              <p className="provider-consent-help">
                                {text(
                                  language,
                                  "연결·해제는 확인 즉시 적용되며 저장하지 않아도 유지됩니다.",
                                  "Link changes take effect immediately and are kept even if you discard edits.",
                                )}
                              </p>

                              <div className="statusline-meta">
                                <span>
                                  {text(
                                    language,
                                    "마지막 수신:",
                                    "Last received:",
                                  )}{" "}
                                  {formatStatusLineReceivedAt(
                                    profile.lastReceivedAt,
                                    language,
                                  )}
                                </span>
                                {statusLineProfiles.length > 1 && (
                                  <span
                                    className="statusline-path"
                                    title={profile.settingsPath}
                                  >
                                    {profile.settingsPath}
                                  </span>
                                )}
                              </div>

                              {displayedCommand && (
                                <div className="statusline-command-row">
                                  <span className="statusline-command-label">
                                    {text(
                                      language,
                                      "원래 명령:",
                                      "Original command:",
                                    )}
                                  </span>
                                  <code
                                    className="statusline-command-code"
                                    title={displayedCommand}
                                  >
                                    {displayedCommand}
                                  </code>
                                </div>
                              )}

                              {guidance && (
                                <p className="statusline-guidance">
                                  {guidance}
                                </p>
                              )}

                              {ipcWarning && (
                                <p
                                  className="statusline-guidance"
                                  role="status"
                                >
                                  {ipcWarning}
                                </p>
                              )}
                            </div>
                          );
                        })}
                        {statusLineFeedback && (
                          <p className="statusline-feedback" role="status">
                            {statusLineFeedback}
                          </p>
                        )}
                      </div>
                    )}

                  {draftEntry.enabled && (
                    <>
                      {showScopes && (
                        <div className="provider-card-row provider-scopes-section">
                          <div className="provider-scopes-copy">
                            <span className="provider-row-label">
                              {text(language, "표시할 모델", "Visible models")}
                            </span>
                            <p className="provider-consent-help">
                              {text(
                                language,
                                "숨긴 모델은 오버레이, 페이스 상세, 알림에서 모두 제외됩니다.",
                                "Hidden models are excluded from the overlay, pace details, and notifications.",
                              )}
                            </p>
                          </div>
                          <div
                            className="provider-scope-list"
                            role="group"
                            aria-label={text(
                              language,
                              `${name} 표시할 모델`,
                              `${name} visible models`,
                            )}
                          >
                            {allScopes.map((scope) => {
                              const visible = !draftHidden.includes(scope);
                              const isObserved = observedScopes.includes(scope);
                              const locked =
                                visible &&
                                isObserved &&
                                !hasBaseWindows &&
                                visibleObservedCount <= 1;
                              const displayLabel =
                                shortGroupLabel(scope) || scope;
                              const optionTitle = locked
                                ? text(
                                    language,
                                    "마지막으로 표시 중인 모델은 숨길 수 없습니다.",
                                    "The last visible model cannot be hidden.",
                                  )
                                : scope !== displayLabel
                                  ? scope
                                  : undefined;
                              return (
                                <label
                                  key={scope}
                                  className={`provider-scope-option ${visible ? "is-checked" : ""} ${locked ? "is-locked" : ""}`}
                                  title={optionTitle}
                                >
                                  <input
                                    type="checkbox"
                                    checked={visible}
                                    disabled={
                                      formBusy || sessionId === null || locked
                                    }
                                    aria-label={text(
                                      language,
                                      `${name} ${displayLabel} 표시`,
                                      `Show ${name} ${displayLabel}`,
                                    )}
                                    onChange={(event) => {
                                      if (locked) return;
                                      toggleProviderScopeVisible(
                                        provider,
                                        scope,
                                        event.target.checked,
                                      );
                                    }}
                                  />
                                  <span
                                    className="provider-scope-check"
                                    aria-hidden="true"
                                  >
                                    {visible ? "✓" : ""}
                                  </span>
                                  <span className="provider-scope-name">
                                    {displayLabel}
                                  </span>
                                  {!isObserved && (
                                    <small className="provider-scope-note">
                                      {text(language, "미관측", "Not observed")}
                                    </small>
                                  )}
                                </label>
                              );
                            })}
                          </div>
                        </div>
                      )}

                      <div className="provider-card-row">
                        <span className="provider-row-label">
                          {text(
                            language,
                            "OS 경고 알림",
                            "OS warning notifications",
                          )}
                        </span>
                        <label className="switch">
                          <input
                            type="checkbox"
                            aria-label={text(
                              language,
                              `${name} OS 경고 알림`,
                              `${name} OS warning notifications`,
                            )}
                            checked={draftEntry.notificationsEnabled}
                            disabled={formBusy || sessionId === null}
                            onChange={(event) =>
                              void toggleProviderNotifications(
                                provider,
                                event.target.checked,
                              )
                            }
                          />
                          <span />
                        </label>
                      </div>
                    </>
                  )}
                </div>
              );
            })}
          </div>
          <p className="permission-state">
            {text(language, "알림 권한:", "Notification permission:")}{" "}
            {permission === "checking"
              ? text(language, "확인 중", "Checking")
              : permission === "granted"
                ? text(language, "허용됨", "Granted")
                : text(language, "허용되지 않음", "Not granted")}
          </p>
        </section>

        {needsSetup && !planOpened ? (
          <section id="settings-section-weekly-plan" className="plan-collapsed">
            <h2>{text(language, "주간 사용 계획", "Weekly usage plan")}</h2>
            <button
              type="button"
              className="secondary-button compact-button"
              onClick={() => {
                setPlanOpened(true);
                setRequestedSection("weekly-plan");
                window.requestAnimationFrame(() =>
                  document
                    .querySelector<HTMLButtonElement>(
                      "#settings-section-weekly-plan .weekday-presets button",
                    )
                    ?.focus({ preventScroll: true }),
                );
              }}
            >
              {text(language, "계획 펼치기", "Show plan")}
            </button>
          </section>
        ) : (
          <section id="settings-section-weekly-plan">
            <div className="weekly-plan-heading">
              <h2>{text(language, "주간 사용 계획", "Weekly usage plan")}</h2>
              <strong>{text(language, "합계", "Total")} 100.0%</strong>
              <p className="section-help">
                {text(
                  language,
                  "요일별 상대 강도를 정하면 실제 배분을 100%로 계산합니다.",
                  "Set a relative intensity for each day; allocation is normalized to 100%.",
                )}
              </p>
            </div>

            <div
              className="weekday-distribution"
              role="img"
              aria-label={`${text(language, "요일별 계산 배분", "Calculated daily allocation")}, ${fullDayLabels
                .map(
                  (label, index) =>
                    `${label} ${weekdayAllocations[index].toFixed(1)}%`,
                )
                .join(", ")}`}
            >
              {weekdayAllocations.map((allocation, index) => (
                <span
                  key={fullDayLabels[index]}
                  style={{ width: `${allocation}%` }}
                />
              ))}
            </div>

            <div
              className="weekday-presets"
              role="group"
              aria-label={text(
                language,
                "빠른 강도 선택",
                "Quick intensity presets",
              )}
            >
              {(
                [
                  ["even", text(language, "균등 배분", "Even")],
                  ["weekday", text(language, "평일 중심", "Weekday focused")],
                  ["weekdayOnly", text(language, "평일 전용", "Weekdays only")],
                  ["weekend", text(language, "주말 중심", "Weekend focused")],
                ] as const
              ).map(([preset, label]) => (
                <button
                  key={preset}
                  type="button"
                  aria-pressed={activeWeightPreset === preset}
                  disabled={formBusy}
                  onClick={() => applyWeightPreset(preset, label)}
                >
                  {label}
                </button>
              ))}
            </div>

            <div className="weekday-editor">
              <div className="weekday-editor-heading">
                <h3>
                  {text(language, "요일별 사용 강도", "Daily usage intensity")}
                </h3>
                <span>
                  {text(
                    language,
                    "막대는 자동으로 움직이지 않습니다",
                    "Bars do not move automatically",
                  )}
                </span>
              </div>
              <div
                className="weekday-equalizer"
                aria-label={text(
                  language,
                  "요일별 상대 사용 강도",
                  "Relative daily usage intensity",
                )}
              >
                {dayLabels.map((label, index) => {
                  const inputId = `weekday-weight-${index}`;
                  const weight = paceSettings.weekdayWeights[index];
                  const allocation = weekdayAllocations[index];
                  return (
                    <div className="weekday-weight" key={inputId}>
                      <span className="weekday-weight-level">
                        {weekdayWeightLabel(language, weight)}
                      </span>
                      <div className="weekday-weight-control">
                        <span
                          className="weekday-weight-guides"
                          aria-hidden="true"
                        >
                          {Array.from({ length: 11 }, (_, guideIndex) => (
                            <i key={guideIndex} />
                          ))}
                        </span>
                        <input
                          id={inputId}
                          type="range"
                          min="0"
                          max="10"
                          step="1"
                          aria-label={text(
                            language,
                            `${fullDayLabels[index]} 상대 사용 강도`,
                            `${fullDayLabels[index]} relative usage intensity`,
                          )}
                          aria-valuetext={text(
                            language,
                            `${weekdayWeightLabel(language, weight)}, 실제 배분 ${allocation.toFixed(1)}%`,
                            `${weekdayWeightLabel(language, weight)}, actual allocation ${allocation.toFixed(1)}%`,
                          )}
                          disabled={formBusy}
                          value={weight}
                          style={
                            {
                              "--range-progress": `${weight * 10}%`,
                            } as CSSProperties
                          }
                          onChange={(event) =>
                            setWeekdayWeight(index, Number(event.target.value))
                          }
                        />
                      </div>
                      <label htmlFor={inputId}>{label}</label>
                      <output htmlFor={inputId}>
                        {allocation.toFixed(1)}%
                      </output>
                    </div>
                  );
                })}
              </div>
              <p className="weekday-weight-status" role="status">
                {weightMessage}
              </p>
            </div>

            <p className="weekday-boundary-help">
              {text(
                language,
                "요일별 비율은 모든 서비스에 공통으로 적용됩니다. 하루는 각 주간 한도의 초기화 시각부터 24시간입니다.",
                "Daily shares apply to all services. Each 24-hour day starts at the reset time of its weekly limit.",
              )}
              {Array.from(
                new Set(
                  weeklyResets.map(
                    ([provider, at]) =>
                      `${providerDisplayName(provider)} · ${formatClockHour(at, language)}`,
                  ),
                ),
              ).map((line) => (
                <span key={line}>
                  <br />
                  {line}
                </span>
              ))}
            </p>
          </section>
        )}
        <section>
          <div className="opacity-heading">
            <h2>{text(language, "오버레이 투명도", "Overlay opacity")}</h2>
            <strong className="opacity-value">{opacity}%</strong>
            <p className="section-help">
              {text(
                language,
                "낮을수록 배경이 더 많이 비칩니다. 최소 40%입니다.",
                "Lower values reveal more of the background. The minimum is 40%.",
              )}
            </p>
          </div>
          <div
            className="opacity-slider-control"
            style={
              {
                "--opacity-tooltip-position": `${opacityTooltipPosition}%`,
                "--opacity-tooltip-offset": `${opacityTooltipOffset}px`,
              } as CSSProperties
            }
          >
            <input
              id="overlay-opacity"
              className="opacity-slider"
              type="range"
              min={MIN_OVERLAY_OPACITY}
              max="100"
              step="1"
              aria-label={text(language, "오버레이 투명도", "Overlay opacity")}
              aria-valuetext={text(
                language,
                `${opacity}% · 낮을수록 더 투명함`,
                `${opacity}% · lower is more transparent`,
              )}
              disabled={formBusy || sessionId === null}
              value={opacity}
              style={
                {
                  "--range-progress": `${opacityTooltipPosition}%`,
                } as CSSProperties
              }
              onPointerDown={() => {
                opacityPointerActiveRef.current = true;
                showOpacityTooltip(false);
              }}
              onPointerUp={hideOpacityTooltip}
              onPointerCancel={hideOpacityTooltip}
              onBlur={hideOpacityTooltip}
              onChange={(event) => {
                showOpacityTooltip(!opacityPointerActiveRef.current);
                setOpacity(Number(event.target.value));
              }}
            />
            {opacityTooltipVisible && (
              <output
                className="opacity-tooltip"
                htmlFor="overlay-opacity"
                aria-hidden="true"
                data-testid="opacity-tooltip"
              >
                {opacity}%
              </output>
            )}
          </div>
          {!overlayVisible && (
            <p className="opacity-hidden-help">
              {text(
                language,
                "오버레이가 숨겨져 있어 미리보기가 보이지 않습니다.",
                "Overlay is hidden, so live preview isn't visible.",
              )}
            </p>
          )}
        </section>

        <section>
          <div className="setting-row language-setting">
            <div>
              <h2>{text(language, "언어", "Language")}</h2>
              <p className="section-help">
                {text(
                  language,
                  "오버레이, 메뉴와 알림에 사용할 언어입니다.",
                  "Used for the overlay, menus, and notifications.",
                )}
              </p>
            </div>
            <div className="language-listbox" ref={languageListboxRef}>
              <button
                ref={languageTriggerRef}
                className="language-listbox-trigger"
                type="button"
                role="combobox"
                aria-label={text(language, "표시 언어", "Display language")}
                aria-haspopup="listbox"
                aria-expanded={languageListboxOpen}
                aria-controls={LANGUAGE_LISTBOX_ID}
                aria-activedescendant={
                  languageListboxOpen
                    ? `display-language-option-${LANGUAGE_OPTIONS[activeLanguageIndex].value}`
                    : undefined
                }
                disabled={formBusy}
                onClick={() => {
                  if (languageListboxOpen) {
                    closeLanguageListbox();
                  } else {
                    openLanguageListbox();
                  }
                }}
                onKeyDown={(event) => {
                  if (event.key === "Tab") {
                    closeLanguageListbox();
                    return;
                  }
                  if (event.key === "Escape" && languageListboxOpen) {
                    event.preventDefault();
                    event.stopPropagation();
                    closeLanguageListbox();
                    return;
                  }
                  if (
                    !languageListboxOpen &&
                    ["Enter", " ", "ArrowDown", "ArrowUp"].includes(event.key)
                  ) {
                    event.preventDefault();
                    openLanguageListbox();
                    return;
                  }
                  if (!languageListboxOpen) return;
                  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                    event.preventDefault();
                    const direction = event.key === "ArrowDown" ? 1 : -1;
                    setActiveLanguageIndex((current) =>
                      Math.min(
                        LANGUAGE_OPTIONS.length - 1,
                        Math.max(0, current + direction),
                      ),
                    );
                    return;
                  }
                  if (event.key === "Home" || event.key === "End") {
                    event.preventDefault();
                    setActiveLanguageIndex(
                      event.key === "Home" ? 0 : LANGUAGE_OPTIONS.length - 1,
                    );
                    return;
                  }
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    selectLanguage(LANGUAGE_OPTIONS[activeLanguageIndex].value);
                  }
                }}
              >
                <span>{selectedLanguageOption.label}</span>
                <svg viewBox="0 0 12 8" aria-hidden="true">
                  <path d="M1 1.5 6 6.5 11 1.5" />
                </svg>
              </button>
              {languageListboxOpen && (
                <div
                  className="language-listbox-options"
                  id={LANGUAGE_LISTBOX_ID}
                  role="listbox"
                  aria-label={text(
                    language,
                    "표시 언어 선택",
                    "Select display language",
                  )}
                >
                  {LANGUAGE_OPTIONS.map((option, index) => (
                    <button
                      className={`language-listbox-option ${
                        index === activeLanguageIndex ? "is-active" : ""
                      }`}
                      id={`display-language-option-${option.value}`}
                      key={option.value}
                      type="button"
                      role="option"
                      tabIndex={-1}
                      aria-selected={option.value === language}
                      onPointerDown={(event) => event.preventDefault()}
                      onPointerMove={() => setActiveLanguageIndex(index)}
                      onClick={() => selectLanguage(option.value)}
                    >
                      <span>{option.label}</span>
                      <span
                        className="language-listbox-check"
                        aria-hidden="true"
                      >
                        {option.value === language ? "✓" : ""}
                      </span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          </div>
        </section>

        <section>
          <div className="setting-row">
            <div>
              <h2>
                {text(language, "로그인 시 자동 실행", "Launch at login")}
              </h2>
              <p className="section-help">
                {text(
                  language,
                  "시스템에 로그인하면 QuotaPacer와 오버레이를 자동으로 시작합니다.",
                  "Automatically starts QuotaPacer and its overlay when you sign in to the system.",
                )}
              </p>
            </div>
            <label className="switch">
              <input
                type="checkbox"
                aria-label={text(
                  language,
                  "로그인 시 자동 실행 사용",
                  "Launch QuotaPacer at login",
                )}
                checked={draftLaunchAtLogin}
                disabled={formBusy || sessionId === null}
                onChange={(event) => {
                  setDraftLaunchAtLogin(event.target.checked);
                  setMessage("");
                }}
              />
              <span />
            </label>
          </div>
        </section>

        <section>
          <div className="setting-row">
            <div>
              <h2>{text(language, "최근 이력", "Recent history")}</h2>
              <p className="section-help">
                {text(
                  language,
                  "최근 사용률 이력과 알림 중복 방지 상태를 최대 25시간 보존합니다. 계정 정보는 저장하지 않습니다.",
                  "Usage history and notification deduplication state are kept for up to 25 hours. Account information is not stored.",
                )}
              </p>
            </div>
            <button
              className="secondary-button"
              type="button"
              disabled={clearingHistory || saving}
              onClick={() => setClearHistoryDialogOpen(true)}
            >
              {text(language, "이력 삭제", "Delete history")}
            </button>
          </div>
        </section>
      </div>

      <footer>
        <span role="status">
          {message ||
            (dirty
              ? text(
                  language,
                  "저장되지 않은 변경사항이 있습니다.",
                  "You have unsaved changes.",
                )
              : "")}
        </span>
        <button
          className="primary-button"
          type="button"
          disabled={formBusy || !weightsValid || !dirty || sessionId === null}
          onClick={() => void save()}
        >
          {text(language, "저장", "Save")}
        </button>
      </footer>

      {clearHistoryDialogOpen && (
        <div className="confirm-backdrop">
          <div
            className="confirm-dialog"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="clear-history-title"
            aria-describedby="clear-history-description"
          >
            <h2 id="clear-history-title">
              {text(
                language,
                "최근 이력을 삭제할까요?",
                "Delete recent history?",
              )}
            </h2>
            <p id="clear-history-description">
              {text(
                language,
                "최대 25시간의 사용률 이력과 알림 중복 방지 상태가 삭제되며 예측이 다시 관측 중 상태로 돌아갑니다.",
                "Deletes up to 25 hours of pace history and notification deduplication state. Forecasts will return to observing.",
              )}
            </p>
            <div className="confirm-actions">
              <button
                className="danger-button"
                type="button"
                disabled={clearingHistory || saving}
                onClick={() => void clearHistory()}
              >
                {text(language, "삭제", "Delete")}
              </button>
              <button
                className="secondary-button"
                type="button"
                autoFocus
                onClick={() => setClearHistoryDialogOpen(false)}
              >
                {text(language, "취소", "Cancel")}
              </button>
            </div>
          </div>
        </div>
      )}

      {pendingStatusLineAction && (
        <div className="confirm-backdrop">
          <div
            className="confirm-dialog"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="statusline-confirm-title"
            aria-describedby="statusline-confirm-description"
          >
            <h2 id="statusline-confirm-title">
              {pendingStatusLineAction.action === "disconnect"
                ? text(
                    language,
                    "statusLine 연결을 해제할까요?",
                    "Disconnect statusLine?",
                  )
                : pendingStatusLineAction.action === "reconnect"
                  ? text(
                      language,
                      "statusLine을 다시 연결할까요?",
                      "Reconnect statusLine?",
                    )
                  : text(
                      language,
                      "Claude statusLine을 연결할까요?",
                      "Connect Claude statusLine?",
                    )}
            </h2>
            <p id="statusline-confirm-description">
              {text(
                language,
                "즉시 적용되며 설정을 취소해도 유지됩니다. ",
                "Applies immediately, even if you discard other settings. ",
              )}
              {pendingStatusLineAction.action === "disconnect"
                ? text(
                    language,
                    `${pendingStatusLineAction.profile.settingsPath}에서 QuotaPacer 브리지를 제거하고 원래 statusLine 설정으로 되돌립니다.`,
                    `Removes the QuotaPacer bridge from ${pendingStatusLineAction.profile.settingsPath} and restores the previous statusLine setting.`,
                  )
                : text(
                    language,
                    `~/.claude/settings.json(${pendingStatusLineAction.profile.settingsPath})의 statusLine 항목을 수정하며, 첫 수정 전 원본 백업을 QuotaPacer 앱 데이터 폴더에 저장합니다. 기존 명령이 있으면 체이닝으로 유지됩니다.`,
                    `Modifies the statusLine entry in ~/.claude/settings.json (${pendingStatusLineAction.profile.settingsPath}) and saves a backup of the original file in QuotaPacer's app data folder before the first edit. Any existing command is preserved via chaining.`,
                  )}
            </p>
            <div className="confirm-actions">
              <button
                className="primary-button"
                type="button"
                onClick={() => void executeStatusLineAction()}
              >
                {pendingStatusLineAction.action === "disconnect"
                  ? text(language, "해제", "Disconnect")
                  : text(language, "확인하고 실행", "Confirm and apply")}
              </button>
              <button
                className="secondary-button"
                type="button"
                autoFocus
                onClick={() => setPendingStatusLineAction(null)}
              >
                {text(language, "취소", "Cancel")}
              </button>
            </div>
          </div>
        </div>
      )}

      {closeDialogOpen && (
        <div className="confirm-backdrop">
          <div
            className="confirm-dialog"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="unsaved-title"
            aria-describedby="unsaved-description"
          >
            <h2 id="unsaved-title">
              {text(language, "변경사항을 저장할까요?", "Save your changes?")}
            </h2>
            <p id="unsaved-description">
              {text(
                language,
                "저장하지 않으면 오버레이 미리보기를 포함한 변경사항이 사라집니다.",
                "Unsaved changes, including the overlay preview, will be lost.",
              )}
            </p>
            <div className="confirm-actions">
              <button
                className="primary-button"
                type="button"
                disabled={formBusy || !weightsValid}
                onClick={() => void save(true)}
              >
                {text(language, "저장", "Save")}
              </button>
              <button
                className="danger-button"
                type="button"
                disabled={formBusy}
                onClick={() => void cancelSessionAndHide()}
              >
                {text(language, "변경사항 폐기", "Discard changes")}
              </button>
              <button
                className="secondary-button"
                type="button"
                disabled={formBusy}
                autoFocus
                onClick={() => setCloseDialogOpen(false)}
              >
                {text(language, "계속 편집", "Keep editing")}
              </button>
            </div>
          </div>
        </div>
      )}
    </main>
  );
}

export default SettingsApp;
