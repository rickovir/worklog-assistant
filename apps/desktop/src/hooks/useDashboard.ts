// Loads the dashboard for one local date and keeps it fresh.
import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage, type DailyDashboard } from "../api";
import { useWindowVisible } from "./useWindowVisible";

/** How often today's dashboard is reloaded while it is on screen. */
const REFRESH_MS = 30_000;

interface DashboardState {
  data: DailyDashboard | null;
  error: string | null;
  loading: boolean;
}

/**
 * `refreshKey` reloads the date whenever it changes (tracking started/stopped, privacy
 * changed). Today is also reloaded every 30 s; past days are static. While the window is
 * hidden nothing is reloaded; showing it reloads once, whatever changed meanwhile.
 */
export function useDashboard(date: string, isToday: boolean, refreshKey: unknown) {
  const [state, setState] = useState<DashboardState>({ data: null, error: null, loading: true });
  const request = useRef(0);
  const visible = useWindowVisible();

  const load = useCallback(async () => {
    const id = ++request.current;
    // Keep an error only while it belongs to the date on screen.
    setState((s) => ({ ...s, loading: true, error: s.data?.day.date === date ? s.error : null }));
    try {
      const data = await api.getDailyDashboard(date);
      if (id === request.current) setState({ data, error: null, loading: false });
    } catch (e) {
      if (id === request.current) setState((s) => ({ ...s, error: errorMessage(e), loading: false }));
    }
  }, [date]);

  useEffect(() => {
    if (visible) load();
  }, [visible, load, refreshKey]);

  useEffect(() => {
    if (!isToday || !visible) return;
    const timer = window.setInterval(load, REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [isToday, visible, load]);

  // Only show data for the requested date; a response for the previous date is stale.
  const data = state.data?.day.date === date ? state.data : null;
  return { data, error: state.error, loading: state.loading, reload: load };
}
