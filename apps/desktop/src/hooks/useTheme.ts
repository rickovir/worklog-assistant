// Light / dark theme (docs/proposals/phase-ui-revamp.md §3.1, decision D). The choice
// is a frontend preference kept in localStorage, never in the database. "system"
// follows Windows' app mode and updates when it changes.
import { useCallback, useEffect, useState } from "react";

export type ThemeChoice = "system" | "light" | "dark";

const STORAGE_KEY = "worklog.theme";
const query = () => window.matchMedia("(prefers-color-scheme: dark)");

function stored(): ThemeChoice {
  const value = localStorage.getItem(STORAGE_KEY);
  return value === "light" || value === "dark" ? value : "system";
}

function apply(choice: ThemeChoice) {
  const dark = choice === "dark" || (choice === "system" && query().matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

/** Sets the theme before the first render, so the window never flashes light. */
export function initTheme() {
  apply(stored());
}

export function useTheme() {
  const [choice, setChoiceState] = useState<ThemeChoice>(stored);

  useEffect(() => {
    apply(choice);
    if (choice !== "system") return;
    const media = query();
    const onChange = () => apply("system");
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, [choice]);

  const setChoice = useCallback((next: ThemeChoice) => {
    if (next === "system") localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, next);
    setChoiceState(next);
  }, []);

  return { choice, setChoice };
}
