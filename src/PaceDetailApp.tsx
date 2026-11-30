import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { DEFAULT_LANGUAGE, isLanguage, LanguageProvider, text } from "./i18n";
import { PaceDetailView } from "./PaceDetail";
import type { Language, PaceViewState, UsageViewState } from "./types";
import { INITIAL_USAGE_STATE } from "./usage";
import "./App.css";
import "./PaceDetail.css";

const INITIAL_PACE: PaceViewState = { windows: [], updatedAtByProvider: {} };

export default function PaceDetailApp() {
  const [language, setLanguage] = useState<Language>(DEFAULT_LANGUAGE);
  const [usage, setUsage] = useState<UsageViewState>(INITIAL_USAGE_STATE);
  const [pace, setPace] = useState<PaceViewState>(INITIAL_PACE);

  useEffect(() => {
    void invoke<Language>("get_language").then((value) => {
      if (isLanguage(value)) setLanguage(value);
    });
    void invoke<UsageViewState>("get_usage_view").then((view) => {
      if (view?.layout) setUsage(view);
    });
    void invoke<PaceViewState>("get_pace_state").then((state) => {
      if (state) setPace(state);
    });
    const unlisteners = [
      listen<UsageViewState>("usage://view-changed", (event) => {
        if (event.payload?.layout) setUsage(event.payload);
      }),
      listen<PaceViewState>("pace://state-changed", (event) =>
        setPace(event.payload),
      ),
      listen<Language>("ui://language-changed", (event) => {
        if (isLanguage(event.payload)) setLanguage(event.payload);
      }),
    ];
    return () => {
      for (const unlisten of unlisteners)
        void unlisten.then((dispose) => dispose());
    };
  }, []);

  useEffect(() => {
    document.documentElement.lang = language;
    const title = text(
      language,
      "QuotaPacer 페이스 상세",
      "QuotaPacer pace details",
    );
    document.title = title;
    void getCurrentWindow()
      .setTitle(title)
      .catch(() => undefined);
  }, [language]);

  return (
    <LanguageProvider language={language}>
      <PaceDetailView
        usage={usage}
        pace={pace}
        onOpenSettings={() => void invoke("show_pace_settings")}
      />
    </LanguageProvider>
  );
}
