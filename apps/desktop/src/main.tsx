import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initTheme } from "./hooks/useTheme";
import "./index.css";

async function start() {
  // Outside Tauri in `npm run dev` only: answer commands with fixture data
  // (src/dev/mockTauri.ts). Never part of a production build.
  if (import.meta.env.DEV && !("__TAURI_INTERNALS__" in window)) {
    const { installMockTauri } = await import("./dev/mockTauri");
    installMockTauri();
  }
  initTheme();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
}

void start();
