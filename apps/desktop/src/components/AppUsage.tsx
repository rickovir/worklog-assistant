import { useState } from "react";
import { AppWindow, Lock } from "lucide-react";
import type { AppUsage as AppUsageRow } from "../api";
import { formatDuration, percent, usageLabel } from "../lib/format";
import { Button, Card, CardBody, CardHeader, Tooltip, cx } from "../ui";

const TOP = 8;

export function AppUsage({ apps }: { apps: AppUsageRow[] }) {
  const [showAll, setShowAll] = useState(false);
  const shown = showAll ? apps : apps.slice(0, TOP);
  const max = apps[0]?.activeMs ?? 0;

  return (
    <Card aria-label="Time per application">
      <CardHeader title="Applications" icon={<AppWindow size={18} />} description="Active time per application." />
      <CardBody>
        {apps.length === 0 ? (
          <p className="text-muted">No active time on this day.</p>
        ) : (
          <ul className="space-y-3">
            {shown.map((app) => {
              const excluded = app.kind !== "application";
              const label = (
                <span className={cx("min-w-0 flex-1 truncate", excluded ? "text-muted italic" : "font-medium text-fg")}>
                  {excluded && <Lock size={12} className="mr-1.5 inline -translate-y-px" aria-hidden />}
                  {usageLabel(app)}
                </span>
              );
              return (
                <li key={`${app.kind}:${app.key}`}>
                  <div className="flex items-baseline gap-3">
                    {app.executablePath ? <Tooltip content={app.executablePath}>{label}</Tooltip> : label}
                    <span className="text-fg tabular-nums">{formatDuration(app.activeMs)}</span>
                    <span className="w-10 text-right text-sm text-faint tabular-nums">{percent(app.share)}</span>
                  </div>
                  <div className="mt-1.5 h-1.5 rounded-full bg-surface-2">
                    <div
                      className={cx("h-1.5 rounded-full", excluded ? "bg-locked" : "bg-active")}
                      style={{ width: `${max > 0 ? (app.activeMs / max) * 100 : 0}%` }}
                    />
                  </div>
                </li>
              );
            })}
          </ul>
        )}
        {apps.length > TOP && (
          <Button size="sm" variant="ghost" className="mt-3 -ml-2.5" onClick={() => setShowAll((v) => !v)}>
            {showAll ? `Show top ${TOP}` : `Show all ${apps.length}`}
          </Button>
        )}
      </CardBody>
    </Card>
  );
}
