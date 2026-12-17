// In-app pages (docs/proposals/phase-ui-revamp.md §2): a tiny router on history state,
// so the mouse back button works, with the current page kept in sessionStorage so a
// reload in development returns to it. No router dependency.
import { useCallback, useEffect, useRef, useState } from "react";

export const PAGES = ["today", "review", "activity", "projects", "sources", "settings"] as const;
export type Page = (typeof PAGES)[number];

/** Pages that show the app-wide selected date. */
export const DATED_PAGES: ReadonlySet<Page> = new Set(["today", "review", "activity"]);

const STORAGE_KEY = "worklog.page";

function isPage(value: unknown): value is Page {
  return typeof value === "string" && (PAGES as readonly string[]).includes(value);
}

function initial(): Page {
  const fromHistory = (history.state as { page?: unknown } | null)?.page;
  if (isPage(fromHistory)) return fromHistory;
  const stored = sessionStorage.getItem(STORAGE_KEY);
  return isPage(stored) ? stored : "today";
}

export function useNavigation() {
  const [page, setPage] = useState<Page>(initial);

  useEffect(() => {
    // Give the first entry a page so going back to it restores it.
    if (!isPage((history.state as { page?: unknown } | null)?.page)) {
      history.replaceState({ ...history.state, page }, "");
    }
    const onPop = (e: PopStateEvent) => {
      const next = (e.state as { page?: unknown } | null)?.page;
      setPage(isPage(next) ? next : "today");
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
    // Runs once: `page` is only read for the first history entry.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    sessionStorage.setItem(STORAGE_KEY, page);
  }, [page]);

  // The page as last rendered, so `navigate` pushes history outside a state updater
  // (updaters may run twice under StrictMode, which would push two entries).
  const current = useRef(page);
  current.current = page;

  const navigate = useCallback((next: Page) => {
    if (current.current === next) return;
    current.current = next;
    history.pushState({ page: next }, "");
    setPage(next);
    document.getElementById("main")?.scrollTo({ top: 0 });
  }, []);

  return { page, navigate };
}

/** True while focus is in a text field, where single-key shortcuts must not fire. */
export function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName);
}
