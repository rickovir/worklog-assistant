// Privacy settings (UI Stage U8): whether window titles are recorded, and the rules that
// exclude applications or hide their titles. Rules apply before anything is stored or
// shown, and the summary at the top is the same one the export dialog shows.
import { useState } from "react";
import { Plus, ShieldCheck, X } from "lucide-react";
import { api, type MatchKind, type PrivacyAction, type PrivacyPolicy } from "../api";
import { privacySummary } from "../lib/privacy";
import {
  Badge,
  Button,
  Card,
  CardBody,
  CardHeader,
  Field,
  IconButton,
  Input,
  NativeSelect,
  SectionLabel,
  Switch,
  cx,
} from "../ui";

const MATCH_LABEL: Record<MatchKind, string> = {
  process_name: "Process name",
  executable_path: "Executable path",
  title_contains: "Title contains",
};

export function PrivacyPanel({
  policy,
  onChange,
}: {
  policy: PrivacyPolicy;
  onChange: (change: () => Promise<PrivacyPolicy>) => Promise<void>;
}) {
  const [matchKind, setMatchKind] = useState<MatchKind>("process_name");
  const [action, setAction] = useState<PrivacyAction>("exclude");
  const [pattern, setPattern] = useState("");
  const titles = policy.titleMode === "full";

  return (
    <Card>
      <CardHeader icon={<ShieldCheck size={18} />} title="Privacy" description={privacySummary(policy)} />
      <CardBody className="space-y-6">
        <Switch
          checked={titles}
          onCheckedChange={(on) => void onChange(() => api.setTitleMode(on ? "full" : "redacted"))}
          label="Record window titles"
          description={
            titles
              ? "Titles are stored where your rules allow; they help match windows to projects."
              : "Only application names are stored. Matching windows to projects by title is not possible."
          }
        />

        <section>
          <SectionLabel>Rules</SectionLabel>
          <p className="mt-1 text-sm text-muted">
            Exclude keeps only the time, as an excluded application, without its name or title; redact keeps the
            application name but hides the title. Rules apply even when titles are recorded.
          </p>
          <ul className="mt-3 divide-y divide-subtle rounded-lg border border-subtle">
            {policy.rules.map((rule) => (
              <li
                key={rule.id}
                className={cx(
                  "grid items-center gap-x-4 gap-y-1 px-3 py-2 sm:grid-cols-[auto_minmax(0,1fr)_9rem_7.5rem_auto]",
                  !rule.enabled && "bg-surface-2/40",
                )}
                data-privacy-rule={rule.id}
              >
                <Switch
                  checked={rule.enabled}
                  onCheckedChange={(on) => void onChange(() => api.setPrivacyRuleEnabled(rule.id!, on))}
                  label={<span className="sr-only">Rule {rule.pattern} is {rule.enabled ? "on" : "off"}</span>}
                />
                <span className={cx("truncate font-mono text-sm", rule.enabled ? "text-fg" : "text-muted")}>
                  {rule.pattern}
                </span>
                <span className="text-sm text-muted">{MATCH_LABEL[rule.matchKind]}</span>
                <span>
                  <Badge tone={rule.action === "exclude" ? "danger" : "warn"}>
                    {rule.action === "exclude" ? "Exclude" : "Redact title"}
                  </Badge>
                </span>
                <IconButton
                  label={`Remove rule ${rule.pattern}`}
                  icon={<X size={14} />}
                  onClick={() => void onChange(() => api.deletePrivacyRule(rule.id!))}
                />
              </li>
            ))}
            {policy.rules.length === 0 && <li className="px-3 py-2 text-sm text-muted">No privacy rules.</li>}
          </ul>
        </section>

        <form
          className="grid items-end gap-3 sm:grid-cols-[11rem_minmax(0,1fr)_10rem_auto]"
          onSubmit={(e) => {
            e.preventDefault();
            if (!pattern.trim()) return;
            void onChange(() => api.addPrivacyRule(matchKind, pattern, action)).then(() => setPattern(""));
          }}
        >
          <Field label="Match">
            <NativeSelect value={matchKind} onChange={(e) => setMatchKind(e.target.value as MatchKind)}>
              {(Object.keys(MATCH_LABEL) as MatchKind[]).map((k) => (
                <option key={k} value={k}>
                  {MATCH_LABEL[k]}
                </option>
              ))}
            </NativeSelect>
          </Field>
          <Field label="Pattern">
            <Input mono placeholder="e.g. KeePass.exe" value={pattern} onChange={(e) => setPattern(e.target.value)} />
          </Field>
          <Field label="Action">
            <NativeSelect value={action} onChange={(e) => setAction(e.target.value as PrivacyAction)}>
              <option value="exclude">Exclude</option>
              <option value="redact_title">Redact title</option>
            </NativeSelect>
          </Field>
          <Button type="submit" variant="primary" icon={<Plus size={16} />} disabled={!pattern.trim()}>
            Add rule
          </Button>
        </form>
      </CardBody>
    </Card>
  );
}
