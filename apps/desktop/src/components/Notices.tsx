import type { TrackingSession } from "../api";

export function Notices({
  recovered,
  error,
  onDismissRecovered,
  onDismissError,
}: {
  recovered: TrackingSession[];
  error: string | null;
  onDismissRecovered: () => void;
  onDismissError: () => void;
}) {
  return (
    <>
      {recovered.length > 0 && (
        <div role="status" className="mb-4 rounded-md border border-warn/40 bg-warn-soft p-3 text-warn">
          {recovered.length === 1 ? "A session was" : `${recovered.length} sessions were`} interrupted when
          the app last closed unexpectedly. Tracking was not resumed; the session is marked as interrupted
          below.
          <button type="button" className="ml-2 underline" onClick={onDismissRecovered}>
            Dismiss
          </button>
        </div>
      )}
      {error && (
        <div role="alert" className="mb-4 rounded-md border border-danger/40 bg-danger-soft p-3 text-danger-text">
          {error}
          <button type="button" className="ml-2 underline" onClick={onDismissError}>
            Dismiss
          </button>
        </div>
      )}
    </>
  );
}
