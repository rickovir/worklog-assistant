# Worklog Assistant – UI revamp proposal

- Status: **Approved** on 2026-12-17, decisions A–H as proposed (no bulk actions, no
  mock-up first). U1 (foundations), U2 (component kit), U3 (app shell), U4 (Today), U5 (Review), U6 (Export dialog), U7 (Projects & Activity), U8 (Sources & Settings) and U9 (polish and accessibility) implemented 2026-12-17; all stages done.
- Date: 2026-12-17
- Scope: the desktop frontend only (`apps/desktop/src`). The look, navigation and
  copy change; **behaviour does not**. No Rust, command, schema, storage or export
  change. Every `api.*` call stays as it is, with the same arguments, and in the same
  situations as today. Tracking still never starts on its own.

Direction you chose on 2026-12-17:

| Question | Answer |
|---|---|
| Navigation | Left sidebar with pages |
| Theme | Light and dark, following Windows, with an override in Settings |
| Look | Indigo accent, comfortable density |
| Libraries | Radix primitives (`radix-ui`) + `lucide-react` icons, styled with our own Tailwind |
| Home screen | **Today**, with a "to review" card that leads into Review |

## 1. Where the UI is today

`App.tsx` renders one long `<main>`: header with the Start/Stop button, notices, a date
bar with "Export JSON…", the daily summary (4 cards, distribution bar, Applications,
Timeline), then **eight `<details>` sections** stacked underneath: Day review, Privacy
settings, Local Git repositories, GitHub, GitLab Self-Managed, Projects, Window activity
by project, Activity categories. About 5,600 lines of TSX; `index.css` is just
`@import "tailwindcss"`.

Pain points:

1. **No navigation.** Everything is one scroll. Day review – the thing you do every
   day – is the first collapsed section under the dashboard, and closed by default.
   Settings-like panels (Git, GitHub, GitLab, Privacy) sit at the same level as daily work.
2. **Walls of explanation.** Most sections open with a 3–6 line `text-xs` paragraph
   (Day review's is 5 sentences) before any control. Precise and accurate, but it reads
   as fine print and pushes the actual work down.
3. **No visual hierarchy.** Every section is the same white `rounded-md border` box; h3,
   h4 and body text are nearly the same size; primary and secondary actions look alike
   (`rounded border px-2 py-0.5 text-xs` is used for Accept, Reject, Edit, Split…).
4. **No shared components.** Button, badge, select and input styles are re-typed in each
   file (`BUTTON`, `PRIMARY`, `navButton` constants per file; several badge variants).
   Inconsistent sizes, radii and colours follow.
5. **Plain forms.** Native selects and inputs with 1 px slate borders and `py-0.5`,
   labels sometimes inline, sometimes stacked; little focus styling; errors as red text
   in different places.
6. **Feedback is inconsistent.** Global errors are a banner at the top (off-screen when
   you act at the bottom); per-panel "Loading…" text; no success feedback after
   accept/approve/save other than the list changing.
7. **Small, dense review rows.** A suggestion shows time, duration, project, category,
   confidence, flags, a sub-line of confidence details and interleaved time, a bulleted
   explanation list and actions – all at `text-xs`, all always visible.
8. **Glyph icons and no dark mode.** `◀ ▶` buttons render as blue emoji on Windows
   (visible in `dashboard-top.png`); the app ignores the OS theme.

What is already good and stays: the data model and wording (privacy-accurate, "idle is
shown, never judged"), the Day review timeline lanes, the loading / error / empty
states of the dashboard, `data-*` hooks on review rows, and the state handling in the
hooks (`useDashboard`, `useTracker`).

## 2. Information architecture

```
┌──────────────┬──────────────────────────────────────────────────────┐
│ ● Worklog    │  Page header: title · date switcher · page actions     │
│              ├──────────────────────────────────────────────────────┤
│ [■ Stop]     │                                                        │
│ Tracking     │  Page content                                          │
│ since 09:02  │                                                        │
│ Now: Code    │                                                        │
│──────────────│                                                        │
│ ◷ Today      │                                                        │
│ ✓ Review  3  │                                                        │
│ ▤ Activity   │                                                        │
│ ◫ Projects   │                                                        │
│ ⇄ Sources    │                                                        │
│──────────────│                                                        │
│ ⚙ Settings   │                                                        │
│ ⇩ Export     │                                                        │
└──────────────┴──────────────────────────────────────────────────────┘
```

The **sidebar** (240 px; collapses to a 64 px icon rail below 900 px window width) holds
the app name, the **tracking control** (status dot, Start/Stop, "since", current app) so
it is always one click away on every page, and the navigation. The Review item shows a
count of suggestions left for the selected date.

The **selected date is app-wide**: Today, Review and Activity share it (as `date` does
today in `App.tsx`). The date switcher lives in the page header of those three pages.
It keeps today's rule: an open "today" follows midnight.

| Page | What lives there (from today's components) | Purpose |
|---|---|---|
| **Today** (home) | `SummaryCards`, `Distribution`, `AppUsage`, `Timeline`, `EmptyState`/`LoadingState`/`ErrorState`, recovered-session notice; **new** "Review" card (counts from `getDayReview`) with a button into Review | See the day at a glance |
| **Review** | `DayReviewPanel` + `DayReviewEntries`: overview totals, review timeline, suggestions, your entries, time not observed, history | The daily accept / edit / approve work |
| **Activity** | `WindowContextPanel` (window activity by project) and the "most unclassified time" / conflicts part of `CategoryRulesPanel` | Understand where time went, fix mappings |
| **Projects** | `ProjectsPanel` (projects, aliases, repositories, ambiguous mappings, unassigned repos, archived) and category rules from `CategoryRulesPanel` as a "Categories" tab | Set up how time is matched |
| **Sources** | Tabs: Local Git (`GitPanel`), GitHub (`GitHubPanel`), GitLab Self-Managed (`GitLabPanel`) | Development evidence connections |
| **Settings** | Privacy (`PrivacyPanel`), Appearance (theme: System / Light / Dark), About (version, data location *as text*, links to docs) | App configuration |
| **Export** | `ExportPanel` opened as a **dialog** from the sidebar and from Review's "Export…" button, prefilled with the selected date | One-off action, not a page |

Routing: a tiny in-app router (`useState<Page>` + `history.pushState`/`popstate` so the
mouse back button works); no router dependency. The current page is kept in
`sessionStorage` so a reload in dev returns to it. Keyboard: `Ctrl+1…6` switch pages,
`Alt+←/→` previous/next day, `T` today (only when focus is not in a field).

## 3. Design system

### 3.1 Tokens (`src/styles/tokens.css`)

Semantic CSS variables per theme, exposed to Tailwind 4 with `@theme inline` so classes
read as intent (`bg-surface`, `text-muted`, `border-subtle`) and switch with the theme.
Dark mode uses `@custom-variant dark (&:where([data-theme=dark], [data-theme=dark] *))`;
a small `useTheme` hook sets `data-theme` on `<html>` from the Settings choice or
`matchMedia('(prefers-color-scheme: dark)')` and listens for OS changes.

| Token | Light | Dark | Use |
|---|---|---|---|
| `--bg` canvas | slate-50 | `#0b0d12` | Window background |
| `--surface` | white | slate-900 | Cards, sidebar |
| `--surface-2` | slate-100 | slate-800 | Inset areas, table headers, hover |
| `--border` / `--border-strong` | slate-200 / slate-300 | slate-800 / slate-700 | Dividers / inputs |
| `--text` / `--muted` / `--faint` | slate-900 / slate-600 / slate-400 | slate-100 / slate-400 / slate-500 | Text levels |
| `--accent` (+ `-hover`, `-soft`, `-fg`) | indigo-600 / 700 / indigo-50 / white | indigo-400 / 300 / indigo-950 / slate-950 | Primary buttons, focus ring, selection, active nav |
| `--active` | emerald-500 | emerald-400 | Active time, tracking dot, approved |
| `--idle` | amber-400 | amber-300 | Idle (no input) – a neutral data colour, never "bad" |
| `--locked` | slate-400 | slate-500 | Locked |
| `--warn` (+`-soft`) | amber-700 / amber-50 | amber-300 / amber-950 | Warnings, fragmented, changed-since-decided |
| `--danger` (+`-soft`) | rose-600 / rose-50 | rose-400 / rose-950 | Errors, Stop tracking, destructive |
| `--info` (+`-soft`) | sky-700 / sky-50 | sky-300 / sky-950 | Suggestions, running |
| `--evidence` | violet-500 | violet-400 | Development-event markers |

Rule: the accent colour is for **interaction**; emerald/amber/slate are **data**
colours, used the same way in every chart and badge. All text/background pairs meet
WCAG AA (4.5:1 body, 3:1 large text and UI), checked when the tokens land.

### 3.2 Typography, spacing, shape

- Font: system UI stack (`"Segoe UI Variable", "Segoe UI", system-ui, sans-serif`) – native
  on Windows 11, no font files. Monospace: `"Cascadia Mono", Consolas, monospace` for
  patterns, paths and times in tables. `tabular-nums` for all durations.
- Scale (comfortable): `xs` 12 / `sm` 13 / **base 14** / `md` 16 / `lg` 18 / `xl` 22 / `2xl` 28.
  Page title `xl` semibold; card title `md` semibold; section label `xs` uppercase muted
  tracking-wide; stat values `2xl` semibold.
- Spacing: 4 px grid. Page padding 32 px; card padding 20 px; gap between cards 16 px;
  row height 40 px (list rows), controls 36 px (`sm` 30 px).
- Radius: 6 px controls, 10 px cards, 14 px dialogs. Shadow: cards use a border only;
  popovers/dialogs/toasts use one soft shadow token.
- Motion: 150 ms ease-out for hover/press, 200 ms for drawer/dialog; all disabled under
  `prefers-reduced-motion`.

### 3.3 Shared components (`src/ui/`)

Small, typed, Tailwind-styled; Radix only where focus, layering or a11y are hard.

| Component | Built on | Notes |
|---|---|---|
| `Button` | `<button>` | Variants `primary`, `secondary`, `ghost`, `danger`, `success`; sizes `sm`/`md`; `loading` (spinner + `aria-busy`, keeps width); optional leading icon; `IconButton` with required `label` (→ `aria-label` + tooltip) |
| `Card`, `CardHeader`, `CardBody` | `<section>` | Title, optional description (1 line), actions slot |
| `Field` | `<label>` | Label, control, hint (1 line), error (`aria-describedby`, `aria-invalid`) |
| `Input`, `Textarea`, `NativeSelect`, `Checkbox`, `Switch` | native + Radix `Switch` | One look and one focus ring; native `<select>` kept for long lists (keyboard type-ahead, no regression) |
| `SegmentedControl` | Radix `ToggleGroup` | Day/Range in Export, list filters |
| `Tabs` | Radix `Tabs` | Projects / Categories, Local Git / GitHub / GitLab |
| `Badge` | `<span>` | Tones `neutral`, `accent`, `success`, `warn`, `danger`, `info`; replaces the per-file badge classes, incl. confidence badges |
| `Stat` | – | Label, value, detail (summary cards, review overview) |
| `EmptyState` | – | Icon, title, one sentence, optional action |
| `ErrorState`, `Skeleton` | – | Generalised from `States.tsx` |
| `Banner` | – | Inline notice (`info`/`warn`/`danger`) with dismiss; for persistent page-level messages |
| `Toast` | Radix `Toast` | Bottom-right; success after accept/reject/approve/save/export ("Entry approved", "Saved to …\\file.json") and errors from actions; errors stay until dismissed |
| `Dialog` | Radix `Dialog` | Export, confirmations (remove rule, disconnect, delete) |
| `Drawer` | Radix `Dialog` (side sheet) | Entry history, entry editing on narrow windows, project detail |
| `Tooltip` | Radix `Tooltip` | Icon buttons, timeline bars (replaces `title=`), truncated titles |
| `DropdownMenu` | Radix `DropdownMenu` | Row "More" menus (Split, Merge, History, Reopen, Remove) |
| `Disclosure` | Radix `Collapsible` | "Why?" / "Details" on demand – replaces `<details>` in content |
| `Kbd`, `Spinner`, `Divider` | – | Small helpers |

Icons: `lucide-react`, 16 px in controls, 18 px in nav, `aria-hidden` unless standalone.

New dependencies: `radix-ui` (one tree-shakeable package), `lucide-react`. No CSS-in-JS,
no class-variance library – variants are plain maps in each component.

## 4. UX per screen

General rules applied everywhere:

- **Copy: one sentence, details on demand.** Each card keeps at most one line of
  description. The current explanatory paragraphs move into a `Disclosure` ("How this
  works") or a `?` tooltip – the text keeps its meaning and privacy accuracy, it is
  only shortened where it repeats. Wording like "idle is shown, never judged", "nothing
  is approved without you", "tracking never starts on its own" stays visible where it
  matters (Review header, empty states).
- **One primary action per view**, in the accent colour, top-right of the page header
  or card. Destructive actions are `danger` and confirm in a `Dialog` when not undoable.
- **States:** every async area has a skeleton, an inline `ErrorState` with Retry, and an
  `EmptyState` that says what to do next. Action errors become toasts near where you
  look rather than a banner at the top of a long page; load errors stay inline.
- **Accessibility:** visible focus ring (2 px accent, offset) on everything; all icon
  buttons labelled; landmarks (`nav`, `main`, one `h1` per page); `aria-live` for the
  tracking status and toasts; colour never the only signal (badges carry text, bars
  carry tooltips and a legend); targets ≥ 30 px; full keyboard paths through review.

### Today (home)

- Page header: "Today" / long date, date switcher (`‹` `›` icon buttons, "Today" button,
  calendar input), "Updating…" as a small spinner.
- Row 1 – four `Stat` cards (Tracked, Active, Idle, Sessions) as now, with icons; Idle's
  detail stays "no input · locked".
- Row 2 – **Review card** (new): "3 suggestions to review · 1h 20m", "2 drafts not yet
  approved", progress bar of observed activity in entries; primary button **Review
  day** → Review page. When all is done: "Day reviewed" with a check.
  Loaded with the existing `getDayReview(date)` (today Day review only loads it when the
  section is opened; the card loads it once per date and on the same `refreshKey`).
- Distribution bar merged into the Tracked/Active/Idle area as one stacked bar with legend.
- Row 3 – Applications (left) and Timeline (right) as today, restyled: app rows with a
  thin bar, excluded apps in italics with a lock icon; timeline sessions as rows with a
  status badge (stopped / interrupted / tracking), expandable to entries.
- Empty states keep today's three messages, with a **Start tracking** button only in the
  "No activity yet today" case (it calls the same toggle; still only on your click).
- Recovered-session notice becomes a `Banner` (warn) on Today.

### Review (most polish)

- Page header: "Review" + date switcher; actions: Refresh (icon), "Show rejected (n)"
  toggle, **Export…** (secondary, opens the Export dialog for this date).
- One-line subtitle: "Accept suggestions as drafts, then approve your entries. Idle time
  is shown, never judged." + `Disclosure` "How suggestions work" holding today's
  full paragraph.
- **Overview strip**: the six totals as compact `Stat`s; "still being tracked" and
  overlapping-records notes as small muted lines below.
- **Review timeline**: same four lanes, taller (20 px), rounded, token colours, Radix
  tooltips instead of `title`, an hour axis with ticks instead of only start/end, and a
  legend. Hovering a suggestion row highlights its bars and vice versa.
- **Two-column layout ≥ 1100 px**: left "To review" (suggestions), right "Your entries"
  (drafts, approved, then "Added, not observed" with its own total). Below 1100 px they
  stack with sticky section headers.
- **Suggestion card** – collapsed by default to one line:
  `09:10–10:25 · 1h 15m · Project Alpha · Development · [High]  [Accept] [Reject]`
  Flags (Fragmented, Running) as badges. "Why?" (`Disclosure`) reveals the confidence
  breakdown, interleaved time and the explanation list (same `explain()` text). The
  ambiguous-project select appears inline only when needed. Accept is the primary button;
  its disabled reason shows as a tooltip and as a short muted line. Bulk: "Accept all
  high-confidence" is **not** added (behaviour change) – listed in §7 as a possible later
  stage.
- **Entry card**: status badge (Draft / Approved / Rejected / changed-since-decided in
  warn), time range, duration, project, category, note preview. Actions: **Approve**
  (primary, drafts), Edit (secondary), and a `DropdownMenu` for Split, Merge, History,
  Reopen, Reject. Edit/Split open **inline** under the card (as today) with proper
  `Field`s; History opens in a `Drawer`. Multi-select checkboxes and the "Approve
  selected" / "Merge selected" bar stick to the bottom of the column while a selection
  exists. The approve warning (Stage 10.5) becomes a `Dialog` with the same text and the
  same two choices.
- "New entry from recorded time" and "Add time not observed" become two secondary
  buttons at the top of Your entries, each opening its inline form.
- Empty states: "No activity recorded for this day" / "Nothing left to review – approve
  your drafts to include them in the export".

### Activity

- Window activity by project as a table (project, time, windows, share) with
  expandable rows, the totals line as `Stat`s, and the explanation as a one-liner + tooltip.
- "Most unclassified time" and conflicts from Activity categories as a second card with a
  "Create rule" action that jumps to Projects › Categories with the pattern prefilled
  (prefill is UI state only; the rule is still created only when you press Add).

### Projects

- Tabs: **Projects** | **Categories**.
- Projects: a list (name, repo count, alias count, archived badge) on the left and the
  selected project's detail on the right (≥ 1100 px) or in a `Drawer` (narrower). "New
  project" is the primary action. Ambiguous mappings and Unassigned repositories as
  warn/info `Banner`s with counts that open their lists. Archived in a `Disclosure`.
- Categories: rules table with enable `Switch`, pattern in mono, target category badge,
  remove in the row menu; add-rule form as one `Field` row.

### Sources

- Tabs **Local Git** / **GitHub** / **GitLab Self-Managed**, each with a status line
  (connected accounts / repositories / last sync) and a single primary action (Add scan
  root / Connect account / Connect instance). Connection forms in cards with `Field`s;
  token inputs keep today's behaviour exactly (masked, never shown again).
- Repository lists as tables with status badges; per-repo errors as inline danger text
  under the row; "Showing the first 1,000" as an info `Banner`.
- Disconnect / remove in a confirmation `Dialog`.

### Settings

- **Privacy**: "Record window titles" as a `Switch` with a one-line consequence;
  rules as a table (enable `Switch`, pattern, match kind, action badge, remove); add-rule
  form as `Field`s. The live summary used by Export ("titles included where rules allow
  · 2 exclude rules") shown at the top.
- **Appearance**: Theme System / Light / Dark (stored in `localStorage`, frontend only).
- **About**: version and a short privacy statement; no paths opened, nothing new read.

### Export dialog

- `SegmentedControl` Day / Range; date fields; `Switch` "Include approved entries"
  (default on) with its 1.0/1.1 line; the privacy summary; **Export…** primary (opens
  the native Save dialog via the same command). Result as a success panel in the dialog
  (path, size, counts) plus a toast; the review note (drafts not exported / changed
  entries) as a warn `Banner` with a "Go to Review" button.

## 5. Implementation stages

Each stage leaves the app building (`npx tsc --noEmit`, `npm run build`) and working, and
is checked visually in the Vite dev server with a mocked `window.__TAURI_INTERNALS__.invoke`
(light and dark, 1280×800 and 900×700). The real app and the live database are never
used. One commit per stage when you ask for it.

| Stage | Content | Visible result |
|---|---|---|
| **U1. Foundations** | Add `radix-ui`, `lucide-react`. `styles/tokens.css` (tokens, `@theme inline`, dark variant, base styles, focus ring, reduced motion), `useTheme`. A dev-only mock (`src/dev/mockTauri.ts`, loaded only when `import.meta.env.DEV` and `window.__TAURI_INTERNALS__` is missing) with fixture data for every command used, so all screens can be checked without the app. | Same one-page app, new colours/typography, dark mode works |
| **U2. Component kit** | `src/ui/*` from §3.3, plus a dev-only `?kit` gallery page (not in production build). | Gallery shows every component in both themes |
| **U3. App shell** | `AppShell` with sidebar, tracking control (moved from `Header`), nav, page header, the mini router, keyboard shortcuts, toasts provider. Pages initially host the **existing** components unchanged (Review page = `DayReviewPanel` forced open, etc.). | Navigation works; every feature reachable; nothing lost |
| **U4. Today** | Restyle summary, distribution, apps, timeline, empty/error/loading; Review card; recovered banner. | Polished home |
| **U5. Review** | Rebuild `DayReviewPanel`/`DayReviewEntries` presentation with the kit: header, overview, timeline polish, two columns, collapsible suggestion cards, entry cards with menus, history drawer, approve dialog, toasts. Split into U5a (suggestions + timeline) and U5b (entries) if large. All `api.*` calls and `data-*` attributes kept. | Polished review flow |
| **U6. Export dialog** | `ExportPanel` → `Dialog`; entry points in sidebar and Review. | |
| **U7. Projects & Activity** | `ProjectsPanel`, `CategoryRulesPanel`, `WindowContextPanel` restyled and split across the two pages. | |
| **U8. Sources & Settings** | `GitPanel`, `GitHubPanel`, `GitLabPanel`, `PrivacyPanel`, Appearance, About. | |
| **U9. Polish & a11y pass** | Keyboard walk-through of every page, contrast check of both themes, narrow-window check, remove dead code (`Header`, `Notices`, old `States`), README screenshots refreshed from the mocked frontend. | Done: `Header` and `PanelHost` removed (`Notices` and `States` were restyled and stay in use); skip link, focus return from dialogs, faint text raised to 4.5:1; checked at 860 and 640 px. The README had no screenshots, so its page descriptions were updated instead. |

Rough size: U1–U3 one session each; U5 is the largest (≈ the size of today's two review
files); the others are mostly restyling.

## 6. Risks and how they are handled

- **Behaviour drift while restyling.** Presentation is rewritten, logic is not: state,
  `act()`, `refresh()`, validation and API calls are moved as-is; each stage diffs the
  `api.*` call sites before/after. `data-*` attributes stay for future tests.
- **Privacy wording shortened too far.** Every shortened sentence keeps the full text
  one click away; statements about what is recorded, excluded or exported are not
  reworded in meaning. Reviewed in U9.
- **Extra load from the Review card on Today.** `getDayReview(date)` already runs on the
  same `refreshKey`; on Today it runs once per date/refresh, not on the 30 s timer.
  If that is still too heavy, the card shows counts only after you open Review once.
- **Bundle size.** Radix and lucide are tree-shaken; measured after U2 (target: < +80 kB
  gzipped over today).
- **Tauri webview (WebView2) quirks** with `backdrop-filter`/`:has()`: avoided in the
  design.

## 7. Decisions for you

| # | Question | Proposal |
|---|---|---|
| A | Page set and names: Today, Review, Activity, Projects, Sources, Settings + Export dialog | As listed |
| B | Review card on Today loads `getDayReview` for the date (existing command, no backend change) | Yes |
| C | Suggestions collapsed to one line with "Why?" on demand | Yes |
| D | Theme override stored in `localStorage` (frontend only, not in the database) | Yes |
| E | Keyboard shortcuts as in §2 | Yes |
| F | Dev-only Tauri mock + `?kit` gallery checked into `src/dev/` (excluded from production build) | Yes |
| G | Bulk actions such as "Accept all high-confidence" | **Not** in this revamp (behaviour change); possible later stage |
| H | Mock-up before U3 | Optional: I can publish a static HTML mock of Today and Review first |
