// Words for the day review's codes (ADR-0018), shared by the review panel and the
// entry editor. Everything here is built from ids and codes; nothing holds a title.
import type { AllocationChange, SuggestedCategory, SuggestedProject } from "../api";
import { CATEGORY_LABEL } from "./categories";
import { formatTime } from "./format";

export type Names = (id: number) => string;

export function projectLabel(p: SuggestedProject, name: Names): string {
  if (p.status === "resolved") return name(p.project);
  if (p.status === "ambiguous") return `Ambiguous: ${p.projects.map(name).join(" or ")}`;
  return "No project";
}

export function categoryLabel(c: SuggestedCategory): string {
  if (c.status === "suggested") return CATEGORY_LABEL[c.category];
  if (c.status === "conflict") return `Conflict: ${c.categories.map((x) => CATEGORY_LABEL[x]).join(" or ")}`;
  return "No category";
}

export function changeLabel(c: AllocationChange, name: Names): string {
  switch (c.code) {
    case "sliceMissing":
      return `Part of this time (${formatTime(c.slice.start)}–${formatTime(c.slice.end)}) is no longer in the activity log`;
    case "sliceOutsideRow":
      return `Part of this time (${formatTime(c.slice.start)}–${formatTime(c.slice.end)}) no longer matches the recorded activity`;
    case "projectChanged":
      return `The window now points at ${projectLabel(c.after, name)} (was ${projectLabel(c.before, name)})`;
    case "categoryChanged":
      return `Your rules now give ${categoryLabel(c.after)} (was ${categoryLabel(c.before)})`;
    case "evidenceMissing":
      return "A development event it refers to is no longer recorded";
    case "evidenceNotSeenUpstream":
      return "A development event it refers to is no longer returned by its provider (kept locally)";
    case "evidenceUnavailable":
      return "Development events could not be read to check";
  }
}
