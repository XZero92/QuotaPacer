/**
 * Browser-only harness for the real settings window (`?preview=settings` or
 * `?preview=settings-en`). Mocks Tauri IPC so SettingsApp runs unchanged,
 * inside a 520×660 frame, with exactly the settings CSS graph (base +
 * SettingsApp) and never the overlay's App.css.
 */
import { useState } from "react";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import SettingsApp from "./SettingsApp";
import type {
  EditableSettings,
  Language,
  ProviderDiscoveryInfo,
  ProviderId,
  SettingsSession,
} from "./types";

const PROVIDERS: ProviderId[] = ["codex", "claude_code", "antigravity"];

function previewSession(language: Language): SettingsSession {
  const settings: EditableSettings = {
    paceSettings: { weekdayWeights: [6, 6, 6, 6, 6, 3, 3] },
    providers: PROVIDERS.map((provider) => ({
      provider,
      enabled: true,
      executablePath: null,
      notificationsEnabled: provider !== "antigravity",
      oauthConsent: provider === "claude_code",
      hiddenScopes: [],
    })),
    overlayOpacity: 90,
    language,
  };
  const providerDiscovery: ProviderDiscoveryInfo[] = PROVIDERS.map(
    (provider) => ({
      provider,
      initialScanCompleted: true,
      detected: true,
      compatible: true,
      version: provider === "codex" ? "codex-cli 0.144.6" : "1.0.0",
      detectedPath: `C:\\tools\\${provider}.cmd`,
      connection: "ready",
      issueCode: null,
      errorMessage: null,
    }),
  );
  return { sessionId: 1, settings, launchAtLogin: false, providerDiscovery };
}

function installMocks(mode: string) {
  const language: Language = mode.endsWith("-en") ? "en" : "ko";
  const session = previewSession(language);
  clearMocks();
  mockWindows("settings");
  mockIPC(
    (command) => {
      switch (command) {
        case "get_language":
          return language;
        case "begin_settings_session":
        case "save_editable_settings":
          return session;
        case "get_claude_statusline_state":
          return [];
        case "plugin:notification|is_permission_granted":
          return true;
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
}

export default function SettingsPreview({ mode }: { mode: string }) {
  // Install once, before SettingsApp's first effects call into the mocked IPC.
  useState(() => installMocks(mode));
  return (
    <div
      style={{
        display: "grid",
        minHeight: "100%",
        placeItems: "center",
        background: "#0b0d11",
      }}
    >
      <div
        data-testid="settings-preview-frame"
        style={{
          width: 520,
          height: 660,
          overflow: "hidden",
          border: "1px solid rgb(255 255 255 / 12%)",
          borderRadius: 8,
          boxShadow: "0 18px 50px rgb(0 0 0 / 45%)",
        }}
      >
        <SettingsApp />
      </div>
    </div>
  );
}
