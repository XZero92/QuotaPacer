import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable.css";
import "./base.css";

const root = ReactDOM.createRoot(
  document.getElementById("root") as HTMLElement,
);

// Browser preview (`npm run dev` + `?preview=showcase|settings|settings-en`) must be decided before
// touching any Tauri API: outside Tauri `getCurrentWindow()` has no window metadata.
const preview = new URLSearchParams(window.location.search).get("preview");

if (preview === "settings" || preview === "settings-en") {
  // Real settings window CSS graph (no overlay App.css) with mocked Tauri IPC.
  const SettingsPreview = lazy(() => import("./SettingsPreview"));
  document.documentElement.classList.add("settings-view");
  root.render(
    <React.StrictMode>
      <Suspense fallback={null}>
        <SettingsPreview mode={preview} />
      </Suspense>
    </React.StrictMode>,
  );
} else if (preview) {
  const PreviewShowcase = lazy(() => import("./PreviewShowcase"));
  document.documentElement.classList.add("preview-view");
  root.render(
    <React.StrictMode>
      <Suspense fallback={null}>
        <PreviewShowcase />
      </Suspense>
    </React.StrictMode>,
  );
} else {
  void import("@tauri-apps/api/window").then(async ({ getCurrentWindow }) => {
    const label = getCurrentWindow().label;
    if (label === "lane-popover") {
      // Lightweight entry: base + atoms + LaneDrawer.css only (no App.css).
      document.documentElement.classList.add("lane-popover-view");
      const { default: LanePopoverApp } = await import("./LanePopoverApp");
      root.render(
        <React.StrictMode>
          <LanePopoverApp />
        </React.StrictMode>,
      );
    } else if (label === "settings") {
      document.documentElement.classList.add("settings-view");
      const { default: SettingsApp } = await import("./SettingsApp");
      root.render(
        <React.StrictMode>
          <SettingsApp />
        </React.StrictMode>,
      );
    } else {
      const { default: App } = await import("./App");
      root.render(
        <React.StrictMode>
          <App />
        </React.StrictMode>,
      );
    }
  });
}
