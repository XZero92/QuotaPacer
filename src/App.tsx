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
  type Language,
  type OverlayAppearancePhase,
  type OverlayAppearanceUpdate,
  type PaceViewState,
  type ProviderId,
  type ProviderUsageState,
  type SettingsSection,
  type UsageViewState,
} from "./types";
import { DEFAULT_LANGUAGE, isLanguage, LanguageProvider, text } from "./i18n";
import {
  canRecoverCli,
  INITIAL_USAGE_STATE,
  isProviderId,
  providerDisplayName,
} from "./usage";
import {
  type CliRecoveryActions,
  type ConsentActions,
  type LanePopoverRequest,
  type OverlayActions,
  type OverlayMenuPosition,
  type OverlaySize,
  overlayDimensions,
  OverlaySurface,
  peekableWindowIds,
} from "./Overlay";
import "./base.css";
import "./atoms.css";
import "./App.css";

const INITIAL_PACE_STATE: PaceViewState = {
  windows: [],
  updatedAtByProvider: {},
};

function isOverlaySize(value: unknown): value is OverlaySize {
  return value === "small" || value === "middle" || value === "large";
}

function isProviderList(value: unknown): value is ProviderId[] {
  return Array.isArray(value) && value.every(isProviderId);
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

function App() {
  const [language, setLanguage] = useState<Language>(DEFAULT_LANGUAGE);
  const [usage, setUsage] = useState<UsageViewState>(INITIAL_USAGE_STATE);
  const [pace, setPace] = useState<PaceViewState>(INITIAL_PACE_STATE);
  const [sizeMode, setSizeMode] = useState<OverlaySize>("middle");
  const [peekWindowId, setPeekWindowId] = useState<string | null>(null);
  const [savedDisplayProviders, setSavedDisplayProviders] = useState<
    ProviderId[]
  >([...REGISTERED_PROVIDERS]);
  const [togglePending, setTogglePending] = useState(false);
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
  const [sizeReady, setSizeReady] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const draggingRef = useRef(false);
  const refreshTimerRef = useRef<number | null>(null);
  const lastAppearanceUpdateIdRef = useRef(-1);

  const applyAppearanceUpdate = useCallback(
    (update: OverlayAppearanceUpdate) => {
      const appearance = update?.appearance;
      if (
        !Number.isInteger(update?.updateId) ||
        update.updateId <= lastAppearanceUpdateIdRef.current ||
        !Number.isInteger(appearance?.overlayOpacity) ||
        appearance.overlayOpacity < MIN_OVERLAY_OPACITY ||
        appearance.overlayOpacity > 100 ||
        !["preview", "committed", "reverted"].includes(update?.phase)
      ) {
        return;
      }
      lastAppearanceUpdateIdRef.current = update.updateId;
      setOpacity(appearance.overlayOpacity);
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
      // The lane popover is drawn against the lanes: a drag closes it first.
      setPeekWindowId(null);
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

  const toggleProvider = useCallback(
    (provider: ProviderId, visible: boolean) => {
      setTogglePending(true);
      void invoke<ProviderId[]>("set_display_provider_visible", {
        provider,
        visible,
      })
        .then((saved) => {
          if (isProviderList(saved)) setSavedDisplayProviders(saved);
        })
        .catch(() => undefined)
        .finally(() => setTogglePending(false));
    },
    [],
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

  const actions = useMemo<OverlayActions>(
    () => ({
      openSettings: () => void invoke("show_pace_settings"),
      openSettingsSection: (section: SettingsSection) =>
        void invoke("show_pace_settings", { section }),
      togglePeek: (windowId: string) =>
        setPeekWindowId((current) => (current === windowId ? null : windowId)),
      showLanePopover: (request: LanePopoverRequest) =>
        void invoke("show_lane_popover", { ...request }),
      openMenu: (position: OverlayMenuPosition) =>
        void invoke("show_overlay_context_menu", { position }),
      toggleProvider,
      recoveryForProvider,
      consentForProvider,
    }),
    [consentForProvider, recoveryForProvider, toggleProvider],
  );

  const showContextMenu = useCallback(
    (event: React.MouseEvent<HTMLElement>) => {
      event.preventDefault();
      if (draggingRef.current) return;
      void invoke("show_overlay_context_menu");
    },
    [],
  );

  useEffect(() => {
    let active = true;
    let retryTimer: number | null = null;
    const retryDelaysMs = [50, 150, 300, 600, 1000];

    const hydrate = (attempt: number) => {
      if (!active) return;
      void invoke<Language>("get_language")
        .then((value) => {
          if (active && isLanguage(value)) setLanguage(value);
        })
        .catch(() => undefined);
      void invoke<UsageViewState>("get_usage_view")
        .then((view) => {
          if (active && view?.layout) setUsage(view);
        })
        .catch(() => undefined);
      void invoke<PaceViewState>("get_pace_state")
        .then((state) => {
          if (active && state) setPace(state);
        })
        .catch(() => undefined);

      let sizeLoaded = false;
      void Promise.all([
        invoke<OverlaySize>("get_overlay_size").then((size) => {
          if (active && isOverlaySize(size)) {
            sizeLoaded = true;
            setSizeMode(size);
          }
        }),
        invoke<OverlayAppearanceUpdate>("get_effective_overlay_appearance")
          .then((update) => {
            if (active) applyAppearanceUpdate(update);
          })
          .catch(() => undefined),
        invoke<ProviderId[]>("get_display_providers")
          .then((saved) => {
            if (active && isProviderList(saved))
              setSavedDisplayProviders(saved);
          })
          .catch(() => undefined),
        ...REGISTERED_PROVIDERS.map((provider) =>
          invoke<string | null>("get_provider_executable_preference", {
            provider,
          })
            .then((path) => {
              if (!active) return;
              setConfiguredCliPaths((current) => ({
                ...current,
                [provider]: typeof path === "string" ? path : null,
              }));
            })
            .catch(() => undefined),
        ),
      ])
        .then(() => {
          if (active && sizeLoaded) setSizeReady(true);
        })
        .catch(() => {
          // Tauri creates pre-declared webviews before `setup()` finishes `app.manage`.
          // Never mark `sizeReady` with the fallback "middle" size; retry until managed.
          const delay = retryDelaysMs[attempt];
          if (active && delay !== undefined) {
            retryTimer = window.setTimeout(() => hydrate(attempt + 1), delay);
          }
        });
    };

    hydrate(0);

    const unlisteners = [
      listen<UsageViewState>("usage://view-changed", (event) => {
        if (event.payload?.layout) setUsage(event.payload);
      }),
      listen<OverlaySize>("ui://overlay-size-changed", (event) => {
        if (isOverlaySize(event.payload)) {
          setPeekWindowId(null);
          setSizeMode(event.payload);
          setSizeReady(true);
        }
      }),
      listen<OverlayAppearanceUpdate>(
        "ui://overlay-appearance-updated",
        (event) => applyAppearanceUpdate(event.payload),
      ),
      listen<PaceViewState>("pace://state-changed", (event) =>
        setPace(event.payload),
      ),
      listen<Language>("ui://language-changed", (event) => {
        if (isLanguage(event.payload)) setLanguage(event.payload);
      }),
      listen<ProviderId[]>("ui://display-providers-changed", (event) => {
        if (isProviderList(event.payload))
          setSavedDisplayProviders(event.payload);
      }),
      // The popover closed on its own (light dismiss, Esc inside it, hidden or
      // resized overlay, settings opened): clear the open lane.
      listen("ui://lane-popover-closed", () => setPeekWindowId(null)),
      listen("ui://refresh-started", () => {
        setRefreshing(true);
        if (refreshTimerRef.current !== null) {
          window.clearTimeout(refreshTimerRef.current);
        }
        refreshTimerRef.current = window.setTimeout(() => {
          refreshTimerRef.current = null;
          setRefreshing(false);
        }, 750);
      }),
    ];
    return () => {
      active = false;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
      if (refreshTimerRef.current !== null) {
        window.clearTimeout(refreshTimerRef.current);
      }
      for (const unlisten of unlisteners) {
        void unlisten.then((dispose) => dispose());
      }
    };
  }, [applyAppearanceUpdate]);

  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  // The lane popover only exists for a Large lane that is still shown.
  const activePeek =
    sizeMode === "large" &&
    peekWindowId !== null &&
    peekableWindowIds(usage).has(peekWindowId)
      ? peekWindowId
      : null;

  // A lane that vanished (or a size change) clears the open lane.
  useEffect(() => {
    if (peekWindowId !== null && activePeek === null) setPeekWindowId(null);
  }, [activePeek, peekWindowId]);

  // Closing the lane on this side (chevron, Esc, drag, lane gone) hides the
  // popover window; opening is sent by the board once it measured the lane.
  const shownPeekRef = useRef<string | null>(null);
  useEffect(() => {
    if (shownPeekRef.current !== null && activePeek === null) {
      void invoke("hide_lane_popover");
    }
    shownPeekRef.current = activePeek;
  }, [activePeek]);

  useEffect(() => {
    if (!activePeek) return;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") setPeekWindowId(null);
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [activePeek]);

  // The overlay never changes size for the popover.
  const dimensions = overlayDimensions(sizeMode, usage);
  const layoutKey = `${sizeMode}:${dimensions.width}x${dimensions.height}`;
  useEffect(() => {
    if (!sizeReady) return;
    void invoke("set_overlay_layout", { size: sizeMode });
  }, [layoutKey, sizeMode, sizeReady]);

  return (
    <LanguageProvider language={language}>
      <main
        className={`overlay size-${sizeMode} ${sizeReady ? "is-size-ready" : ""} ${
          appearancePhase === "preview" ? "is-appearance-previewing" : ""
        } ${refreshing ? "is-refreshing" : ""}`}
        style={
          {
            "--overlay-opacity": opacity / 100,
            "--overlay-width": `${dimensions.width}px`,
            "--overlay-height": `${dimensions.height}px`,
          } as CSSProperties
        }
        data-tauri-drag-region
        onPointerDown={startDragging}
        onContextMenu={showContextMenu}
      >
        <OverlaySurface
          size={sizeMode}
          usage={usage}
          pace={pace}
          savedDisplayProviders={savedDisplayProviders}
          togglePending={togglePending}
          actions={actions}
          peekWindowId={activePeek}
        />
      </main>
    </LanguageProvider>
  );
}

export default App;
