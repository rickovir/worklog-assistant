import type { TrackingSession } from "../api";
import { Banner } from "../ui";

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
        <Banner
          tone="warn"
          className="mb-4"
          onDismiss={onDismissRecovered}
          title={recovered.length === 1 ? "A session was interrupted" : `${recovered.length} sessions were interrupted`}
        >
          The app last closed unexpectedly. Tracking was not resumed; the session is marked as interrupted in the
          timeline.
        </Banner>
      )}
      {error && (
        <Banner tone="danger" className="mb-4" onDismiss={onDismissError}>
          {error}
        </Banner>
      )}
    </>
  );
}
