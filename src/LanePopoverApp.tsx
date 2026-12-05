import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Language, PaceViewState, UsageViewState } from "./types";
import { DEFAULT_LANGUAGE, isLanguage, LanguageProvider } from "./i18n";
import { INITIAL_USAGE_STATE } from "./usage";
import { LaneDrawerFor, laneDrawerHeightFor } from "./LaneDrawer";
import "./base.css";
import "./atoms.css";
import "./LaneDrawer.css";

/** What Rust asked this popover to render (`ui://lane-popover-show`). */
interface LanePopoverContent {
  requestId: number;
  windowId: string;
}

const INITIAL_PACE_STATE: PaceViewState = {
  windows: [],
  updatedAtByProvider: {},
};

function isContent(value: unknown): value is LanePopoverContent {
  const content = value as LanePopoverContent | null;
  return (
    typeof content?.requestId === "number" &&
    typeof content?.windowId === "string"
  );
}

/** Runs `callback` once the DOM has committed: immediately on hidden windows
 * (where Chromium throttles rAF), or on the next frame (capped at 16ms) when
 * switching lanes while visible. */
function afterCommit(callback: () => void) {
  let done = false;
  const run = () => {
    if (done) return;
    done = true;
    callback();
  };
  if (document.hidden) {
    const timer = window.setTimeout(run, 0);
    return () => {
      done = true;
      window.clearTimeout(timer);
    };
  }
  const timer = window.setTimeout(run, 16);
  const frame = window.requestAnimationFrame(run);
  return () => {
    done = true;
    window.clearTimeout(timer);
    window.cancelAnimationFrame(frame);
  };
}

/**
 * The `lane-popover` window: one Large lane's drawer, drawn over the overlay's
 * lane column. Rust sizes and places the window only after this page reports
 * it rendered the requested lane (`lane_popover_ready`).
 */
export default function LanePopoverApp() {
  const [language, setLanguage] = useState<Language>(DEFAULT_LANGUAGE);
  const [usage, setUsage] = useState<UsageViewState>(INITIAL_USAGE_STATE);
  const [pace, setPace] = useState<PaceViewState>(INITIAL_PACE_STATE);
  const [content, setContent] = useState<LanePopoverContent | null>(null);
  const [usageLoaded, setUsageLoaded] = useState(false);
  const reportedRef = useRef<string | null>(null);

  useEffect(() => {
    let active = true;
    // Listen first, then read: a show sent while loading is never lost.
    const unlisteners = [
      listen<LanePopoverContent>("ui://lane-popover-show", (event) => {
        if (isContent(event.payload)) setContent(event.payload);
      }),
      listen("ui://lane-popover-clear", () => {
        reportedRef.current = null;
        setContent(null);
      }),
      listen<UsageViewState>("usage://view-changed", (event) => {
        if (event.payload?.layout) {
          setUsage(event.payload);
          setUsageLoaded(true);
        }
      }),
      listen<PaceViewState>("pace://state-changed", (event) => {
        if (event.payload) setPace(event.payload);
      }),
      listen<Language>("ui://language-changed", (event) => {
        if (isLanguage(event.payload)) setLanguage(event.payload);
      }),
    ];
    void invoke<Language>("get_language")
      .then((value) => {
        if (active && isLanguage(value)) setLanguage(value);
      })
      .catch(() => undefined);
    void Promise.all([
      invoke<UsageViewState>("get_usage_view").then((view) => {
        if (active && view?.layout) setUsage(view);
      }),
      invoke<PaceViewState>("get_pace_state").then((state) => {
        if (active && state) setPace(state);
      }),
    ])
      .catch(() => undefined)
      .finally(() => {
        if (active) setUsageLoaded(true);
      });
    void invoke<LanePopoverContent | null>("get_lane_popover_request")
      .then((request) => {
        if (active && isContent(request))
          setContent((current) =>
            current && current.requestId > request.requestId
              ? current
              : request,
          );
      })
      .catch(() => undefined);
    return () => {
      active = false;
      for (const unlisten of unlisteners) {
        void unlisten.then((dispose) => dispose());
      }
    };
  }, []);

  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  // Esc works whichever window has focus (the overlay handles its own).
  useEffect(() => {
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") void invoke("close_lane_popover");
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, []);

  const height = content
    ? laneDrawerHeightFor(usage, pace, content.windowId)
    : 0;

  // Tell Rust once this request is on the page (and again if its height
  // changes, e.g. a new forecast turns it into the run-out drawer).
  useLayoutEffect(() => {
    if (!content || height <= 0) return;
    const key = `${content.requestId}:${height}`;
    if (reportedRef.current === key) return;
    return afterCommit(() => {
      reportedRef.current = key;
      void invoke("lane_popover_ready", {
        requestId: content.requestId,
        height,
      });
    });
  }, [content, height]);

  // The lane is gone from the snapshot: nothing to show.
  const missing = content !== null && usageLoaded && height <= 0;
  useEffect(() => {
    if (missing) void invoke("close_lane_popover");
  }, [missing]);

  return (
    <LanguageProvider language={language}>
      <main className="lane-popover">
        {content && (
          <LaneDrawerFor
            key={content.requestId}
            usage={usage}
            pace={pace}
            windowId={content.windowId}
            onOpenWeeklyPlan={() =>
              // Rust closes the popover as settings takes focus.
              void invoke("show_pace_settings", { section: "weekly-plan" })
            }
          />
        )}
      </main>
    </LanguageProvider>
  );
}
