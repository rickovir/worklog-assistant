// Display names of the activity categories (ADR-0018), shared by the rule editor and
// the day review.
import type { ActivityCategory } from "../api";

export const CATEGORY_LABEL: Record<ActivityCategory, string> = {
  development: "Development",
  meeting_discussion: "Meetings and discussion",
  research_documentation: "Research and documentation",
  review_testing: "Review and testing",
  planning_coordination: "Planning and coordination",
  other_work: "Other work",
  unclassified: "Unclassified",
};
