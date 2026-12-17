import React, { type ReactNode } from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initTheme } from "./hooks/useTheme";
import { ToastProvider, TooltipProvider } from "./ui";
import "./index.css";

async function start() {
  let root: ReactNode = <App />;
  // Outside Tauri in `npm run dev` only: answer commands with fixture data
  // (src/dev/mockTauri.ts), and show the component gallery at ?kit. Never part of a
  // production build.
  if (import.meta.env.DEV && !("__TAURI_INTERNALS__" in window)) {
    const { installMockTauri } = await import("./dev/mockTauri");
    installMockTauri();
    if (new URLSearchParams(location.search).has("kit")) {
      const { KitGallery } = await import("./dev/KitGallery");
      root = <KitGallery />;
    }
  }
  initTheme();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <TooltipProvider>
        <ToastProvider>{root}</ToastProvider>
      </TooltipProvider>
    </React.StrictMode>,
  );
}

void start();
