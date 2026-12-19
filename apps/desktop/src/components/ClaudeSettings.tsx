// Claude Code (ADR-0022, Stage 13.4): whether it is installed and signed in, and the program
// and model to use. Opening the page or pressing Check again starts claude.exe to ask for its
// version and login; no work data is sent and no model is called.
import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Bot, RotateCw } from "lucide-react";
import { api, errorMessage, type ClaudeOverview, type ClaudeState } from "../api";
import {
  Badge,
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  ErrorState,
  Field,
  Input,
  Skeleton,
  useToast,
  type Tone,
} from "../ui";

const STATE: Record<ClaudeState, { label: string; tone: Tone }> = {
  ready: { label: "Ready", tone: "success" },
  signedOut: { label: "Not signed in", tone: "warn" },
  otherLogin: { label: "Not your subscription", tone: "warn" },
  notInstalled: { label: "Not found", tone: "neutral" },
  unusable: { label: "Cannot be used", tone: "danger" },
};

/** "Signed in", as far as it is known. */
function loginText(claude: ClaudeOverview): string {
  switch (claude.state) {
    case "ready":
      return claude.plan ? `Yes, with your Claude subscription (${claude.plan})` : "Yes, with your Claude subscription";
    case "otherLogin":
      return "With an API key or another provider";
    case "signedOut":
      return "No";
    default:
      return "Not known";
  }
}

/** A message with its `commands` shown as code. */
function withCode(message: string) {
  return message.split("`").map((part, i) => (i % 2 ? <code key={i} className="font-mono text-sm">{part}</code> : part));
}

export function ClaudeSettings() {
  const [claude, setClaude] = useState<ClaudeOverview | null>(null);
  const [path, setPath] = useState("");
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState<"check" | "save" | null>("check");
  const [checkError, setCheckError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const toast = useToast();

  const check = useCallback(async () => {
    setBusy("check");
    setCheckError(null);
    try {
      setClaude(await api.getClaudeOverview());
    } catch (e) {
      setCheckError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  }, []);

  useEffect(() => void check(), [check]);

  // The fields follow what is stored; checking again keeps what you are typing.
  const storedPath = claude?.path ?? "";
  const storedModel = claude?.model ?? "";
  useEffect(() => setPath(storedPath), [storedPath]);
  useEffect(() => setModel(storedModel), [storedModel]);
  const changed = path.trim() !== storedPath || model.trim() !== storedModel;

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy("save");
    setSaveError(null);
    try {
      const next = await api.setClaudeSettings(path, model);
      setClaude(next);
      setPath(next.path ?? "");
      setModel(next.model);
      toast.success("Claude settings saved");
    } catch (err) {
      setSaveError(errorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <Card data-claude-state={claude?.state}>
      <CardHeader
        icon={<Bot size={18} />}
        title="Claude"
        description="For drafting Jira worklogs with the Claude Code program on this computer and your own login. This page only checks that Claude Code is ready; you start a draft on the Review page with Log to Jira."
        actions={
          <Button
            size="sm"
            icon={<RotateCw size={14} />}
            loading={busy === "check"}
            disabled={busy !== null}
            onClick={() => void check()}
          >
            Check again
          </Button>
        }
      />
      <CardBody className="space-y-5">
        {checkError && <ErrorState title="Claude Code could not be checked" message={checkError} />}
        {!claude && !checkError && <Skeleton className="h-40" />}
        {claude && (
          <>
            <dl className="grid grid-cols-[7rem_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm" aria-busy={busy !== null}>
              <dt className="text-muted">Claude Code</dt>
              <dd>
                <Badge tone={STATE[claude.state].tone}>{STATE[claude.state].label}</Badge>
              </dd>
              <dt className="text-muted">Version</dt>
              <dd className="text-fg">{claude.version ?? "Not known"}</dd>
              <dt className="text-muted">Signed in</dt>
              <dd className="text-fg">{loginText(claude)}</dd>
              <dt className="text-muted">Program</dt>
              <dd className="font-mono break-all text-fg">{claude.program ?? "None"}</dd>
            </dl>
            {claude.message && <Banner tone={claude.state === "unusable" ? "danger" : "warn"}>{withCode(claude.message)}</Banner>}

            <form className="space-y-3" onSubmit={(e) => void save(e)}>
              <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_16rem]">
                <Field label="Path to claude.exe" hint="Leave empty to find it automatically.">
                  <Input
                    mono
                    spellCheck={false}
                    placeholder="Found automatically"
                    value={path}
                    onChange={(e) => setPath(e.target.value)}
                  />
                </Field>
                <Field label="Model" hint={`An alias such as ${claude.defaultModel} (the default), or a full name.`}>
                  <Input
                    mono
                    spellCheck={false}
                    placeholder={claude.defaultModel}
                    value={model}
                    onChange={(e) => setModel(e.target.value)}
                  />
                </Field>
              </div>
              {saveError && (
                <Banner tone="danger" title="Not saved">
                  {saveError}
                </Banner>
              )}
              <Button type="submit" variant="primary" loading={busy === "save"} disabled={!changed || busy !== null}>
                Save
              </Button>
            </form>
            <p className="text-sm text-muted">
              The app never reads or stores your Claude login. Checking starts Claude Code for its version and login only:
              no work data is sent.
            </p>
          </>
        )}
      </CardBody>
    </Card>
  );
}
