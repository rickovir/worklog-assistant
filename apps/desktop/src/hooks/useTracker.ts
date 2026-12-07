// Tracker status, explicit start/stop, and tracker events.
import { useCallback, useEffect, useState } from "react";
import { api, errorMessage, events, type TrackerStatus } from "../api";

export function useTracker(onError: (message: string) => void) {
  const [status, setStatus] = useState<TrackerStatus>({ session: null, current: null });
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api.getStatus().then(setStatus).catch((e) => onError(errorMessage(e)));
    const subscriptions = [
      events.onActivityChanged(setStatus),
      events.onSessionLost(() => {
        onError("The tracking session was closed by another instance.");
        api.getStatus().then(setStatus).catch(() => {});
      }),
      events.onError(onError),
    ];
    return () => {
      subscriptions.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, [onError]);

  const running = status.session !== null;

  const toggle = useCallback(async () => {
    setBusy(true);
    try {
      if (running) await api.stopTracking();
      else await api.startTracking();
      setStatus(await api.getStatus());
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }, [running, onError]);

  return { status, running, busy, toggle };
}
