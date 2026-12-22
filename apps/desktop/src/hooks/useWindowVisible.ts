// Whether anyone can see the page (ADR-0023). The app hides the webview together with the
// window (src-tauri/src/window.rs), which changes `document.visibilityState`. Hooks that
// reload pause while this is false and reload once when it is true again; events and
// running commands are not affected.
import { useSyncExternalStore } from "react";

function subscribe(onChange: () => void) {
  document.addEventListener("visibilitychange", onChange);
  return () => document.removeEventListener("visibilitychange", onChange);
}

const isVisible = () => document.visibilityState === "visible";

export function useWindowVisible(): boolean {
  return useSyncExternalStore(subscribe, isVisible);
}
