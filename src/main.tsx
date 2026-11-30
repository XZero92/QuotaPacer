import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable.css";

const root = ReactDOM.createRoot(
  document.getElementById("root") as HTMLElement,
);

// Browser preview (`npm run dev` + `?preview=showcase|detail`) must be decided before
// touching any Tauri API: outside Tauri `getCurrentWindow()` has no window metadata.
const preview = new URLSearchParams(window.location.search).get("preview");

if (preview) {
  const PreviewShowcase = lazy(() => import("./PreviewShowcase"));
  document.documentElement.classList.add("preview-view");
  root.render(
    <React.StrictMode>
      <Suspense fallback={null}>
        <PreviewShowcase mode={preview} />
      </Suspense>
    </React.StrictMode>,
  );
} else {
  void import("@tauri-apps/api/window").then(async ({ getCurrentWindow }) => {
    const label = getCurrentWindow().label;
    if (label === "settings") {
      document.documentElement.classList.add("settings-view");
      const { default: SettingsApp } = await import("./SettingsApp");
      root.render(
        <React.StrictMode>
          <SettingsApp />
        </React.StrictMode>,
      );
    } else if (label === "pace-detail") {
      document.documentElement.classList.add("pace-detail-view");
      const { default: PaceDetailApp } = await import("./PaceDetailApp");
      root.render(
        <React.StrictMode>
          <PaceDetailApp />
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
