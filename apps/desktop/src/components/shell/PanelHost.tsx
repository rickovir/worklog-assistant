// Temporary host for the Phase 2–4 panels while they move onto pages (UI Stage U3).
// Each panel is still a <details> that loads its data when opened; on a page it should
// simply be open, and its summary line duplicates the page or tab title. PanelHost opens
// the panel's own <details> (which fires its toggle handler and loads it, exactly as
// opening it by hand did) and hides that summary. Some panels render their <details>
// only after their first load, so new ones are watched for and opened once. Stages
// U5–U8 replace each panel's markup and drop this wrapper.
import { useLayoutEffect, useRef, type ReactNode } from "react";

export function PanelHost({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const host = ref.current;
    if (!host) return;
    const opened = new WeakSet<HTMLDetailsElement>();
    const openPanels = () => {
      for (const details of host.querySelectorAll<HTMLDetailsElement>(":scope > details")) {
        if (opened.has(details)) continue;
        opened.add(details);
        details.open = true;
      }
    };
    openPanels();
    const observer = new MutationObserver(openPanels);
    observer.observe(host, { childList: true });
    return () => observer.disconnect();
  }, []);
  return (
    <div
      ref={ref}
      className="[&>details]:mt-0 [&>details]:rounded-card [&>details]:p-5 [&>details>summary]:hidden [&+&]:mt-4"
    >
      {children}
    </div>
  );
}
