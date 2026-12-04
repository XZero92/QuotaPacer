/**
 * Browser-only visual harness. Opened with `npm run dev` + `?preview=showcase`
 * (the settings window is `settings` / `settings-en`, see SettingsPreview).
 * Renders the real overlay components with fixture data at the exact pixel sizes the Rust projection would give the windows.
 * Never loaded inside Tauri (main.tsx decides before touching any Tauri API).
 */
import { type CSSProperties, type ReactNode, useMemo, useState } from "react";
import { LanguageProvider } from "./i18n";
import {
  overlayDimensions,
  OverlaySurface,
  type OverlayActions,
  type OverlaySize,
} from "./Overlay";
import { laneDrawerHeightFor } from "./LaneDrawer";
import {
  CLI_MISSING_VIEW,
  CONSENT_VIEW,
  EMPTY_VIEW,
  MAIN_PACE,
  mainView,
  MIXED_SMALL_PACE,
  MIXED_SMALL_VIEW,
  RESERVE_VIEW,
  SCROLL_PACE,
  SCROLL_VIEW,
  SESSION_PACE,
  SESSION_VIEW,
  STALE_VIEW,
  WEEKLY_ONLY_VIEW,
} from "./previewFixtures";
import type {
  Language,
  PaceViewState,
  ProviderId,
  UsageViewState,
} from "./types";
import "./base.css";
import "./atoms.css";
import "./App.css";
import "./PreviewShowcase.css";

const noop = () => undefined;

function previewActions(
  onToggle?: (provider: ProviderId, visible: boolean) => void,
): OverlayActions {
  return {
    openSettings: noop,
    openSettingsSection: noop,
    openMenu: noop,
    toggleProvider: onToggle ?? noop,
    recoveryForProvider: (providerState) =>
      providerState.connection === "cli_missing" ||
      providerState.connection === "cli_unsupported"
        ? {
            configuredPath: null,
            error: null,
            pending: false,
            choose: async () => undefined,
            useAutomatic: async () => undefined,
          }
        : undefined,
    consentForProvider: (providerState) =>
      providerState.connection === "consent_required"
        ? { pending: false, error: null, grant: async () => undefined }
        : undefined,
  };
}

function Frame({
  title,
  note,
  size,
  usage,
  pace,
  language = "ko",
  hover = false,
  saved,
  interactive = false,
  peek,
}: {
  title: string;
  note?: string;
  size: OverlaySize;
  usage: UsageViewState;
  pace: PaceViewState;
  language?: Language;
  hover?: boolean;
  saved?: ProviderId[];
  interactive?: boolean;
  /** Large: window id whose lane drawer starts open (toggles stay live). */
  peek?: string;
}) {
  const [peekId, setPeekId] = useState<string | null>(peek ?? null);
  const [savedDisplay, setSavedDisplay] = useState<ProviderId[]>(
    saved ?? usage.layout.displayProviders,
  );
  const view = useMemo(() => {
    if (!interactive) return usage;
    // Re-project with the toggled display set, exactly like Rust would.
    return mainView(savedDisplay);
  }, [interactive, savedDisplay, usage]);
  const actions = useMemo<OverlayActions>(
    () => ({
      ...previewActions(
        interactive
          ? (provider, visible) =>
              setSavedDisplay((current) =>
                visible
                  ? [...current, provider]
                  : current.filter((id) => id !== provider),
              )
          : undefined,
      ),
      togglePeek: (windowId: string) =>
        setPeekId((current) => (current === windowId ? null : windowId)),
    }),
    [interactive],
  );
  const peekWindowId = size === "large" ? peekId : null;
  const { width, height } = overlayDimensions(
    size,
    view,
    peekWindowId ? laneDrawerHeightFor(view, pace, peekWindowId) : 0,
  );
  return (
    <figure className="preview-frame">
      <figcaption>
        <strong>{title}</strong>
        <span>
          {width}×{height}
          {note ? ` · ${note}` : ""}
        </span>
      </figcaption>
      <LanguageProvider language={language}>
        <div className="preview-stage">
          <main
            className={`overlay size-${size} is-size-ready ${hover ? "force-hover" : ""}`}
            style={
              {
                "--overlay-width": `${width}px`,
                "--overlay-height": `${height}px`,
              } as CSSProperties
            }
          >
            <OverlaySurface
              size={size}
              usage={view}
              pace={pace}
              savedDisplayProviders={savedDisplay}
              actions={actions}
              peekWindowId={peekWindowId}
            />
          </main>
        </div>
      </LanguageProvider>
    </figure>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="preview-section">
      <h2>{title}</h2>
      <div className="preview-row">{children}</div>
    </section>
  );
}

export default function PreviewShowcase() {
  const three = mainView();
  const two = mainView(["codex", "claude_code"]);
  const one = mainView(["codex"]);
  const claudeOnly = mainView(["claude_code"]);

  return (
    <div className="preview-page">
      <header className="preview-header">
        <h1>QuotaPacer · UI showcase</h1>
        <p>
          Real overlay components with fixture data at the exact window sizes
          from the layout projection. Fixed clock: Thu 14:20, weekly reset Sat
          21:00.
        </p>
      </header>

      <Section title="Small">
        <Frame
          title="N=1 · Codex 5h"
          size="small"
          usage={one}
          pace={MAIN_PACE}
        />
        <Frame
          title="N=1 · Claude 5h risk"
          size="small"
          usage={claudeOnly}
          pace={MAIN_PACE}
          hover
          note="hover ⋮"
        />
        <Frame
          title="N=1 · 7d plan tick"
          size="small"
          usage={WEEKLY_ONLY_VIEW}
          pace={MAIN_PACE}
        />
        <Frame title="N=2" size="small" usage={two} pace={MAIN_PACE} />
        <Frame title="N=3" size="small" usage={three} pace={MAIN_PACE} />
        <Frame
          title="N=3 · hover"
          size="small"
          usage={three}
          pace={MAIN_PACE}
          hover
          note="hover ⋮"
        />
        <Frame
          title="N=3 · mixed"
          size="small"
          usage={MIXED_SMALL_VIEW}
          pace={MIXED_SMALL_PACE}
          note="stale 100% · 7d 0% · error"
        />
        <Frame
          title="Empty · Small"
          size="small"
          usage={EMPTY_VIEW}
          pace={MAIN_PACE}
        />
      </Section>

      <Section title="Middle">
        <Frame
          title="N=1 · Codex"
          size="middle"
          usage={one}
          pace={MAIN_PACE}
          note="hidden risk dot"
        />
        <Frame
          title="N=1 · Claude (7d risk)"
          size="middle"
          usage={claudeOnly}
          pace={MAIN_PACE}
        />
        <Frame title="N=2" size="middle" usage={two} pace={MAIN_PACE} />
        <Frame title="N=3" size="middle" usage={three} pace={MAIN_PACE} />
      </Section>

      <Section title="Large · Pace Board">
        <Frame
          title="3 providers (chips are live)"
          size="large"
          usage={three}
          pace={MAIN_PACE}
          interactive
        />
        <Frame
          title="1 of 3 shown · meta promoted"
          size="large"
          usage={claudeOnly}
          pace={MAIN_PACE}
        />
        <Frame
          title="Overflow · scroll + fade"
          size="large"
          usage={SCROLL_VIEW}
          pace={SCROLL_PACE}
        />
      </Section>

      <Section title="Large · lane drawer (full C1)">
        <Frame
          title="Drawer · 5h"
          size="large"
          usage={one}
          pace={MAIN_PACE}
          peek="codex/codex:primary"
          note="+174 drawer"
        />
        <Frame
          title="Drawer · 5h runs out"
          size="large"
          usage={claudeOnly}
          pace={MAIN_PACE}
          peek="claude_code/five_hour"
          note="+226 drawer"
        />
        <Frame
          title="Drawer · 7d"
          size="large"
          usage={one}
          pace={MAIN_PACE}
          peek="codex/codex:secondary"
          note="+270 drawer"
        />
        <Frame
          title="Drawer · 7d runs out"
          size="large"
          usage={claudeOnly}
          pace={MAIN_PACE}
          peek="claude_code/seven_day"
          note="+322 drawer"
        />
        <Frame
          title="Drawer · 3 providers (capped 520)"
          size="large"
          usage={three}
          pace={MAIN_PACE}
          peek="claude_code/seven_day"
          note="+322 drawer"
        />
        <Frame
          title="Drawer · session reported 7d"
          size="large"
          usage={SESSION_VIEW}
          pace={SESSION_PACE}
          peek="claude_code/seven_day"
          note="+270 drawer"
        />
        <Frame
          title="Drawer · EN 5h"
          size="large"
          usage={one}
          pace={MAIN_PACE}
          language="en"
          peek="codex/codex:primary"
          note="+174 drawer"
        />
        <Frame
          title="Drawer · EN 5h runs out"
          size="large"
          usage={claudeOnly}
          pace={MAIN_PACE}
          language="en"
          peek="claude_code/five_hour"
          note="+226 drawer"
        />
        <Frame
          title="Drawer · EN 7d"
          size="large"
          usage={one}
          pace={MAIN_PACE}
          language="en"
          peek="codex/codex:secondary"
          note="+270 drawer"
        />
        <Frame
          title="Drawer · EN 7d runs out"
          size="large"
          usage={claudeOnly}
          pace={MAIN_PACE}
          language="en"
          peek="claude_code/seven_day"
          note="+322 drawer"
        />
      </Section>

      <Section title="English">
        <Frame
          title="Small N=1"
          size="small"
          usage={claudeOnly}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Small N=3"
          size="small"
          usage={three}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Small N=3 · mixed"
          size="small"
          usage={MIXED_SMALL_VIEW}
          pace={MIXED_SMALL_PACE}
          language="en"
          hover
          note="hover ⋮"
        />
        <Frame
          title="Consent · Small"
          size="small"
          usage={CONSENT_VIEW}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="CLI missing · Small"
          size="small"
          usage={CLI_MISSING_VIEW}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Empty · Small"
          size="small"
          usage={EMPTY_VIEW}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Middle N=1"
          size="middle"
          usage={claudeOnly}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Middle N=3"
          size="middle"
          usage={three}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="CLI missing · Middle"
          size="middle"
          usage={CLI_MISSING_VIEW}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Large · 3 providers"
          size="large"
          usage={three}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Large · 1 of 3 shown"
          size="large"
          usage={claudeOnly}
          pace={MAIN_PACE}
          language="en"
        />
        <Frame
          title="Consent required"
          size="large"
          usage={CONSENT_VIEW}
          pace={MAIN_PACE}
          language="en"
        />
      </Section>

      <Section title="Edge cases · Small / Middle">
        <Frame
          title="Stale · Small"
          size="small"
          usage={STALE_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Consent · Small"
          size="small"
          usage={CONSENT_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="CLI missing · Small"
          size="small"
          usage={CLI_MISSING_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Session · Small"
          size="small"
          usage={SESSION_VIEW}
          pace={SESSION_PACE}
        />
        <Frame
          title="Reserve · Small"
          size="small"
          usage={RESERVE_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Empty · Small"
          size="small"
          usage={EMPTY_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Stale · Middle"
          size="middle"
          usage={STALE_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Consent · Middle"
          size="middle"
          usage={CONSENT_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="CLI missing · Middle"
          size="middle"
          usage={CLI_MISSING_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Session · Middle"
          size="middle"
          usage={SESSION_VIEW}
          pace={SESSION_PACE}
        />
        <Frame
          title="Reserve · Middle"
          size="middle"
          usage={RESERVE_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Empty · Middle"
          size="middle"
          usage={EMPTY_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Mixed · Middle"
          size="middle"
          usage={MIXED_SMALL_VIEW}
          pace={MIXED_SMALL_PACE}
        />
      </Section>

      <Section title="Edge cases · Large">
        <Frame
          title="Hidden provider risk"
          size="large"
          usage={one}
          pace={MAIN_PACE}
          note="Claude hidden · chip dot"
        />
        <Frame title="Stale" size="large" usage={STALE_VIEW} pace={MAIN_PACE} />
        <Frame
          title="Consent required"
          size="large"
          usage={CONSENT_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="CLI missing"
          size="large"
          usage={CLI_MISSING_VIEW}
          pace={MAIN_PACE}
        />
        <Frame
          title="Session reported (hollow)"
          size="large"
          usage={SESSION_VIEW}
          pace={SESSION_PACE}
        />
        <Frame
          title="Active Luna Reserve"
          size="large"
          usage={RESERVE_VIEW}
          pace={MAIN_PACE}
        />
        <Frame title="Empty" size="large" usage={EMPTY_VIEW} pace={MAIN_PACE} />
        <Frame
          title="Mixed · Large"
          size="large"
          usage={MIXED_SMALL_VIEW}
          pace={MIXED_SMALL_PACE}
        />
      </Section>
    </div>
  );
}
