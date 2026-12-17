// Dev-only gallery of the component kit (UI Stage U2): open http://localhost:1420/?kit
// in `npm run dev`. Not part of the production bundle.
import { useState } from "react";
import {
  Archive,
  CalendarDays,
  Check,
  Clock,
  Download,
  History,
  Pencil,
  Play,
  Scissors,
  Search,
  Trash2,
  X,
} from "lucide-react";
import { useTheme, type ThemeChoice } from "../hooks/useTheme";
import {
  Badge,
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  Checkbox,
  ConfirmDialog,
  Dialog,
  Disclosure,
  Dot,
  Drawer,
  EmptyState,
  ErrorState,
  Field,
  IconButton,
  Input,
  Kbd,
  Menu,
  NativeSelect,
  SectionLabel,
  SegmentedControl,
  Skeleton,
  Spinner,
  Stat,
  Switch,
  TabPanel,
  Tabs,
  Textarea,
  useToast,
} from "../ui";

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <Card>
      <CardHeader title={title} />
      <CardBody className="flex flex-wrap items-start gap-3">{children}</CardBody>
    </Card>
  );
}

export function KitGallery() {
  const { choice, setChoice } = useTheme();
  const toast = useToast();
  const [loading, setLoading] = useState(false);
  const [on, setOn] = useState(true);
  const [mode, setMode] = useState<"day" | "range">("day");
  const [tab, setTab] = useState<"projects" | "categories">("projects");
  const [dialog, setDialog] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [drawer, setDrawer] = useState(false);
  const [note, setNote] = useState("");

  return (
    <main className="min-h-screen bg-canvas p-8 text-fg">
      <header className="mb-6 flex items-center gap-4">
        <div className="flex-1">
          <h1 className="text-xl font-semibold">Component kit</h1>
          <p className="text-muted">Dev-only gallery of src/ui. Every component in the current theme.</p>
        </div>
        <SegmentedControl<ThemeChoice>
          label="Theme"
          value={choice}
          onChange={setChoice}
          options={[
            { value: "system", label: "System" },
            { value: "light", label: "Light" },
            { value: "dark", label: "Dark" },
          ]}
        />
      </header>

      <div className="grid gap-4 lg:grid-cols-2">
        <Section title="Buttons">
          <Button variant="primary" icon={<Check size={16} />}>Approve</Button>
          <Button>Secondary</Button>
          <Button variant="ghost">Ghost</Button>
          <Button variant="danger" icon={<Trash2 size={16} />}>Delete</Button>
          <Button variant="success" icon={<Play size={16} />}>Start tracking</Button>
          <Button variant="primary" loading={loading} onClick={() => { setLoading(true); setTimeout(() => setLoading(false), 1500); }}>
            Click to load
          </Button>
          <Button disabled>Disabled</Button>
          <div className="flex w-full flex-wrap gap-2">
            <Button size="sm" variant="primary">Small primary</Button>
            <Button size="sm">Small</Button>
            <IconButton label="Previous day" icon={<span>‹</span>} variant="secondary" />
            <IconButton label="Edit entry" icon={<Pencil size={16} />} />
            <IconButton label="Search" icon={<Search size={16} />} size="sm" />
            <Menu
              items={[
                { label: "Split", icon: <Scissors size={14} />, onSelect: () => toast.show({ tone: "info", title: "Split" }) },
                { label: "History", icon: <History size={14} />, onSelect: () => setDrawer(true) },
                { label: "Archive", icon: <Archive size={14} />, onSelect: () => {}, disabled: true },
                null,
                { label: "Reject", icon: <X size={14} />, danger: true, onSelect: () => setConfirm(true) },
              ]}
            />
          </div>
        </Section>

        <Section title="Badges, stats and dots">
          <Badge>Draft</Badge>
          <Badge tone="accent">Set by you</Badge>
          <Badge tone="success" icon={<Check size={12} />}>Approved</Badge>
          <Badge tone="warn">Fragmented</Badge>
          <Badge tone="danger">Failed</Badge>
          <Badge tone="info">Running</Badge>
          <div className="grid w-full grid-cols-3 gap-4 pt-2">
            <Stat label="Tracked" value="7h 33m" detail="5m not recorded" icon={<Clock size={12} />} />
            <Stat label="Active" value="6h 41m" />
            <Stat label="To review" value="5h 18m" size="sm" detail="3 suggestions" />
          </div>
          <div className="flex w-full gap-4 text-sm text-muted">
            <span className="inline-flex items-center gap-1.5"><Dot className="bg-active" /> Active</span>
            <span className="inline-flex items-center gap-1.5"><Dot className="bg-idle" /> Idle · no input</span>
            <span className="inline-flex items-center gap-1.5"><Dot className="bg-locked" /> Idle · locked</span>
            <span className="inline-flex items-center gap-1.5"><Dot className="bg-evidence" /> Your events</span>
          </div>
        </Section>

        <Section title="Fields">
          <div className="grid w-full gap-4 sm:grid-cols-2">
            <Field label="Project" hint="Only active projects are listed.">
              <NativeSelect defaultValue="1">
                <option value="">No project</option>
                <option value="1">Worklog Assistant</option>
                <option value="2">Customer Portal</option>
              </NativeSelect>
            </Field>
            <Field label="Pattern" error="Enter a process name such as KeePass.exe.">
              <Input mono placeholder="e.g. KeePass.exe" />
            </Field>
            <Field label="From">
              <Input type="time" defaultValue="09:00" />
            </Field>
            <Field label="Date">
              <Input type="date" defaultValue="2026-12-17" />
            </Field>
            <Field label="Note" trailing={`${note.length}/2000`} className="sm:col-span-2">
              <Textarea rows={2} value={note} maxLength={2000} onChange={(e) => setNote(e.target.value)} />
            </Field>
          </div>
          <Checkbox label="Show rejected (2)" />
          <Checkbox label="Include approved entries" description="Writes schema 1.1 with your approved entries." defaultChecked />
          <Switch
            checked={on}
            onCheckedChange={setOn}
            label="Record window titles"
            description="Your privacy rules still apply."
          />
        </Section>

        <Section title="Segmented control, tabs and disclosure">
          <SegmentedControl
            label="Export range"
            value={mode}
            onChange={setMode}
            options={[
              { value: "day", label: "One day", icon: <CalendarDays size={14} /> },
              { value: "range", label: "Range" },
            ]}
          />
          <div className="w-full">
            <Tabs
              label="Projects page"
              value={tab}
              onChange={setTab}
              tabs={[
                { value: "projects", label: "Projects", badge: <Badge>3</Badge> },
                { value: "categories", label: "Categories" },
              ]}
            >
              <TabPanel value="projects">
                <p className="text-muted">Projects panel goes here.</p>
              </TabPanel>
              <TabPanel value="categories">
                <p className="text-muted">Category rules go here.</p>
              </TabPanel>
            </Tabs>
          </div>
          <Disclosure summary="How suggestions work">
            <p className="max-w-prose text-sm text-muted">
              Suggestions are built from your windows, your projects and category rules, and your own development
              events. Idle time is shown, never counted as unproductive.
            </p>
          </Disclosure>
        </Section>

        <Section title="Banners">
          <Banner tone="info" className="w-full">Showing the first 1,000; add others by name.</Banner>
          <Banner
            tone="warn"
            className="w-full"
            title="A session was interrupted"
            onDismiss={() => {}}
          >
            The app last closed unexpectedly. Tracking was not resumed.
          </Banner>
          <Banner tone="danger" className="w-full" title="Sync failed" action={<Button size="sm">Retry</Button>}>
            The token was rejected (401).
          </Banner>
        </Section>

        <Section title="Overlays and toasts">
          <Button icon={<Download size={16} />} onClick={() => setDialog(true)}>Open dialog</Button>
          <Button variant="danger" onClick={() => setConfirm(true)}>Confirm dialog</Button>
          <Button onClick={() => setDrawer(true)} icon={<History size={16} />}>Open drawer</Button>
          <Button onClick={() => toast.success("Entry approved", "09:02–10:25 · Worklog Assistant")}>Success toast</Button>
          <Button onClick={() => toast.error("Could not save", "The entry changed since you opened it.")}>Error toast</Button>
          <p className="w-full text-sm text-muted">
            Toasts: <Kbd>F8</Kbd> jumps to them. Errors stay until dismissed.
          </p>
        </Section>

        <Section title="States">
          <div className="grid w-full gap-3">
            <div className="flex gap-3">
              <Skeleton className="h-16 flex-1" />
              <Skeleton className="h-16 flex-1" />
              <Skeleton className="h-16 flex-1" />
            </div>
            <Spinner label="Updating…" />
            <ErrorState title="Could not load this day." message="Database is locked (code 5)." onRetry={() => {}} />
            <EmptyState
              icon={<Clock size={20} />}
              title="No activity yet today"
              action={<Button variant="success" icon={<Play size={16} />}>Start tracking</Button>}
            >
              Press Start tracking when you begin working. Tracking never starts on its own.
            </EmptyState>
          </div>
        </Section>

        <Section title="Typography">
          <div className="space-y-1">
            <p className="text-2xl font-semibold">2xl · 7h 33m</p>
            <p className="text-xl font-semibold">xl · Page title</p>
            <p className="text-md font-semibold">md · Card title</p>
            <p className="text-base">base · Body text for descriptions and rows.</p>
            <p className="text-sm text-muted">sm · Secondary text and hints.</p>
            <SectionLabel>xs · Section label</SectionLabel>
            <p className="font-mono text-sm">mono · C:\Program Files\Git\cmd\git.exe</p>
          </div>
        </Section>
      </div>

      <Dialog
        open={dialog}
        onOpenChange={setDialog}
        title="Export JSON"
        description="One day or a range of up to 31 days."
        footer={
          <>
            <Button onClick={() => setDialog(false)}>Cancel</Button>
            <Button variant="primary" icon={<Download size={16} />}>Export…</Button>
          </>
        }
      >
        <div className="space-y-4">
          <SegmentedControl label="Range" value={mode} onChange={setMode} options={[{ value: "day", label: "One day" }, { value: "range", label: "Range" }]} />
          <Switch checked={on} onCheckedChange={setOn} label="Include approved entries" description="Schema 1.1; off writes 1.0." />
        </div>
      </Dialog>
      <ConfirmDialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Remove this privacy rule?"
        confirmLabel="Remove rule"
        danger
        onConfirm={() => new Promise((r) => setTimeout(r, 800))}
      >
        Activity already recorded is not changed.
      </ConfirmDialog>
      <Drawer open={drawer} onOpenChange={setDrawer} title="History of entry #7" description="Every change, newest first.">
        <ol className="space-y-3">
          {["Approved", "Edited note", "Accepted suggestion"].map((t, i) => (
            <li key={t} className="rounded-lg border border-subtle p-3">
              <p className="font-medium">{t}</p>
              <p className="text-sm text-muted">Today, {16 - i}:0{i} PM</p>
            </li>
          ))}
        </ol>
      </Drawer>
    </main>
  );
}
