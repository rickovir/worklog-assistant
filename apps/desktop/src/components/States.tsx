// Loading, error and empty states of the Today page.
import { CalendarX2, Clock3, Play } from "lucide-react";
import { Button, EmptyState as Empty, ErrorState as Failed, Skeleton } from "../ui";

export function LoadingState() {
  return (
    <div className="space-y-4" aria-busy="true" aria-label="Loading">
      <div className="grid gap-4 lg:grid-cols-[minmax(0,2fr)_minmax(18rem,1fr)]">
        <Skeleton className="h-40 rounded-card" />
        <Skeleton className="h-40 rounded-card" />
      </div>
      <div className="grid gap-4 lg:grid-cols-[minmax(16rem,2fr)_minmax(0,3fr)]">
        <Skeleton className="h-72 rounded-card" />
        <Skeleton className="h-72 rounded-card" />
      </div>
    </div>
  );
}

export function ErrorState({ message, onRetry }: { message: string; onRetry: () => void }) {
  return <Failed title="Could not load this day." message={message} onRetry={onRetry} />;
}

/**
 * Nothing tracked on the date. Offers Start tracking only for today when not running;
 * it calls the same explicit toggle as the sidebar. Tracking never starts on its own.
 */
export function EmptyState({
  isToday,
  running,
  busy,
  onStart,
}: {
  isToday: boolean;
  running: boolean;
  busy: boolean;
  onStart: () => void;
}) {
  if (!isToday) {
    return (
      <Empty icon={<CalendarX2 size={20} />} title="Nothing tracked on this day">
        No tracking session overlapped this date.
      </Empty>
    );
  }
  if (running) {
    return (
      <Empty icon={<Clock3 size={20} />} title="Tracking started">
        Your first activity will appear here within a few seconds.
      </Empty>
    );
  }
  return (
    <Empty
      icon={<Clock3 size={20} />}
      title="No activity yet today"
      action={
        <Button variant="success" loading={busy} icon={<Play size={14} fill="currentColor" />} onClick={onStart}>
          Start tracking
        </Button>
      }
    >
      Press Start tracking when you begin working. Tracking never starts on its own.
    </Empty>
  );
}
