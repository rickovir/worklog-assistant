/** Joins class names, skipping falsy parts. */
export function cx(...parts: (string | false | null | undefined)[]): string {
  return parts.filter(Boolean).join(" ");
}

/** Shared look of every text-like control (input, select, textarea). */
export const controlClass =
  "w-full rounded-control border border-strong bg-surface px-2.5 text-base text-fg placeholder:text-faint " +
  "transition-colors hover:border-faint focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-0 " +
  "disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger";
