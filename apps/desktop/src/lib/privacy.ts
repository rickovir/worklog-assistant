import type { PrivacyPolicy } from "../api";

/** One line on what your privacy settings let into views and exports. */
export function privacySummary(policy: PrivacyPolicy | null): string {
  if (!policy) return "Privacy settings apply to the export.";
  const enabled = policy.rules.filter((r) => r.enabled);
  const excludes = enabled.filter((r) => r.action === "exclude").length;
  const redacts = enabled.length - excludes;
  const titles =
    policy.titleMode === "full" ? "included where your privacy rules allow" : "not included (titles are off)";
  const rules = [
    excludes > 0 && `${excludes} exclude rule${excludes > 1 ? "s" : ""}`,
    redacts > 0 && `${redacts} redact rule${redacts > 1 ? "s" : ""}`,
  ].filter(Boolean);
  return `Window titles: ${titles}${rules.length ? ` (${rules.join(", ")})` : ""}. Excluded apps are exported without their names.`;
}
