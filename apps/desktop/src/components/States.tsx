// Loading, error and empty states of the dashboard.

export function LoadingState() {
  return (
    <div className="mt-4 animate-pulse space-y-3" aria-busy="true" aria-label="Loading">
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        {[0, 1, 2, 3].map((i) => (
          <div key={i} className="h-20 rounded-md bg-slate-200" />
        ))}
      </div>
      <div className="h-12 rounded-md bg-slate-200" />
      <div className="h-48 rounded-md bg-slate-200" />
    </div>
  );
}

export function ErrorState({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div role="alert" className="mt-4 rounded-md border border-rose-300 bg-rose-50 p-4 text-rose-900">
      <p className="font-medium">Could not load this day.</p>
      <p className="mt-1">{message}</p>
      <button type="button" className="mt-2 rounded-md bg-rose-600 px-3 py-1 text-white hover:bg-rose-700" onClick={onRetry}>
        Retry
      </button>
    </div>
  );
}

export function EmptyState({ isToday, running }: { isToday: boolean; running: boolean }) {
  let title: string;
  let body: string;
  if (!isToday) {
    title = "Nothing tracked on this day";
    body = "No tracking session overlapped this date.";
  } else if (running) {
    title = "Tracking started";
    body = "Your first activity will appear here within a few seconds.";
  } else {
    title = "No activity yet today";
    body = "Press Start tracking when you begin working. Tracking never starts on its own.";
  }
  return (
    <div className="mt-4 rounded-md border border-dashed border-slate-300 bg-white p-8 text-center">
      <p className="font-medium">{title}</p>
      <p className="mt-1 text-slate-500">{body}</p>
    </div>
  );
}
