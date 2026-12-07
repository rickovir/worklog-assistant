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
        <div role="status" className="mt-4 rounded-md border border-amber-300 bg-amber-50 p-3 text-amber-900">
          {recovered.length === 1 ? "A session was" : `${recovered.length} sessions were`} interrupted when
          the app last closed unexpectedly. Tracking was not resumed; the session is marked as interrupted
          below.
          <button type="button" className="ml-2 underline" onClick={onDismissRecovered}>
            Dismiss
          </button>
        </div>
      )}
      {error && (
        <div role="alert" className="mt-4 rounded-md border border-rose-300 bg-rose-50 p-3 text-rose-900">
          {error}
          <button type="button" className="ml-2 underline" onClick={onDismissError}>
            Dismiss
          </button>
        </div>
      )}
    </>
  );
}
