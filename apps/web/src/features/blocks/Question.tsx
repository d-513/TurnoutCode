// An agent's question on the track: a Gate with the agent's fields, then one line with what was answered.
import { useEffect, useRef, useState } from "react";
import type { BlockId, QuestionField } from "../../bindings";
import { blockAction } from "../../store/app";
import { Checkbox, CheckboxCard, Field, NumberInput, RadioCards, TextArea, TextField } from "../../components/form";
import { Button, ButtonLink, Kbd } from "../../components/ui";
import type { ItemOf } from "../../lib/timeline";
import { initialDraft, missing, summary, toAnswer, type Draft } from "./answers";
import { Gate, Mark } from "./EventStream";

export function Question({ blockId, it }: { blockId: BlockId; it: ItemOf<"question"> }) {
  const q = it.payload;
  const [draft, setDraft] = useState<Draft>(() => initialDraft(q.fields));
  const [busy, setBusy] = useState<"answer" | "skip" | null>(null);
  const [tried, setTried] = useState(false);
  const root = useRef<HTMLDivElement>(null);

  const empty = tried ? missing(q.fields, draft) : [];
  const send = async (key: "answer" | "skip") => {
    if (key === "answer" && !q.url && missing(q.fields, draft).length) return setTried(true);
    setBusy(key);
    const answer = key === "skip" ? { action: "decline" as const, values: {} } : q.url ? { action: "accept" as const, values: {} } : toAnswer(draft);
    // Failures are told in a toast; the form stays as it is.
    await blockAction(blockId, { action: "answer", request_id: q.request_id, answer }).catch(() => {});
    setBusy(null);
  };
  const set = (id: string) => (v: Draft[string]) => setDraft((d) => ({ ...d, [id]: v }));

  // Number keys pick the numbered choices, Enter sends. What the handler needs is as it is now.
  const now = useRef({ q, draft, send, set });
  now.current = { q, draft, send, set };
  const open = !it.answer;
  useEffect(() => {
    if (!open) return;
    const on = (e: KeyboardEvent) => answerKey(e, root.current, now.current);
    document.addEventListener("keydown", on);
    return () => document.removeEventListener("keydown", on);
  }, [open]);

  if (it.answer) return <Answered it={it} />;

  return (
    <div ref={root} data-open-question>
      <Gate
        label="Needs you"
        title={q.message || "The agent asks:"}
        actions={
          <>
            {q.url ? (
              <ButtonLink variant="primary" href={q.url} target="_blank" rel="noreferrer" onClick={() => void send("answer")}>
                Open page
              </ButtonLink>
            ) : (
              <Button variant="primary" busy={busy === "answer"} onClick={() => void send("answer")}>
                Answer
              </Button>
            )}
            <Button variant="ghost" busy={busy === "skip"} onClick={() => void send("skip")} title="Let the agent go on without an answer">
              Skip
            </Button>
          </>
        }
      >
        {q.url ? <p className="mt-1 text-sm break-all text-muted">{q.url}</p> : null}
        {q.fields.length ? (
          <div className="mt-3 flex max-w-xl flex-col gap-4">
            {q.fields.map((f) => (
              <QuestionInput key={f.id} f={f} only={q.fields.length === 1} draft={draft} set={set} invalid={empty.includes(f.id)} keyed={f.id === keyedField(q.fields)?.id} />
            ))}
          </div>
        ) : null}
      </Gate>
    </div>
  );
}

/** The field the number keys pick from: the first choice. */
const keyedField = (fields: QuestionField[]) => fields.find((f) => f.input.type === "choice" && f.input.options.length > 0);
/** One digit a choice, so no more than nine can be reached. */
const KEYS = 9;

type Now = { q: ItemOf<"question">["payload"]; draft: Draft; send: (key: "answer" | "skip") => Promise<void>; set: (id: string) => (v: Draft[string]) => void };

/**
 * 1–9 pick (or tick) that choice, and Enter sends: from a field of the question (a text area wants Ctrl+Enter, as in the
 * message bar). A digit does nothing while something else takes text, or a dialog is open.
 */
function answerKey(e: KeyboardEvent, root: HTMLElement | null, { q, draft, send, set }: Now) {
  const plain = !e.altKey && !((e.ctrlKey || e.metaKey) && e.key !== "Enter");
  if (e.defaultPrevented || !plain || !root) return;
  const target = e.target instanceof HTMLElement ? e.target : null;
  const inside = !!target && root.contains(target);
  if (e.key === "Enter") {
    if (!inside || q.url || target.closest("button, a, summary")) return;
    if (target instanceof HTMLTextAreaElement && !(e.ctrlKey || e.metaKey)) return;
    e.preventDefault();
    void send("answer");
    return;
  }
  if (!/^[1-9]$/.test(e.key) || e.shiftKey) return;
  // Of several that wait, the last one is the one asked now.
  if ([...document.querySelectorAll("[data-open-question]")].pop() !== root) return;
  const typing = target?.closest("input:not([type=radio], [type=checkbox]), textarea, select, [contenteditable]");
  if (typing || document.querySelector("[role=dialog], [aria-modal=true]")) return;
  const field = keyedField(q.fields);
  const i = Number(e.key) - 1;
  if (!field || field.input.type !== "choice" || i >= Math.min(field.input.options.length, KEYS)) return;
  e.preventDefault();
  const value = field.input.options[i].value;
  if (field.input.multiple) {
    const picked = Array.isArray(draft[field.id]) ? (draft[field.id] as string[]) : [];
    set(field.id)(picked.includes(value) ? picked.filter((p) => p !== value) : [...picked, value]);
  } else set(field.id)(value);
  // So that Enter is then in the question.
  root.querySelectorAll<HTMLElement>("[data-keyed] input")[i]?.focus({ preventScroll: true });
}

/** The key that picks a choice. */
const Key = ({ n }: { n: number }) => (
  <span aria-hidden className="mr-2 inline-flex pointer-coarse:hidden">
    <Kbd>{n}</Kbd>
  </span>
);

function QuestionInput({ f, only, draft, set, invalid, keyed }: { f: QuestionField; only: boolean; draft: Draft; set: (id: string) => (v: Draft[string]) => void; invalid: boolean; keyed: boolean }) {
  const label = f.title ?? f.description ?? (only ? "Your answer" : f.id);
  const hint = f.title ? (f.description ?? undefined) : undefined;
  // The agent's question reads before its options, not as small print below them.
  const asked = hint ? <p className="-mt-0.5 mb-2 text-sm text-pretty text-fg">{hint}</p> : null;
  const error = invalid ? "Needs an answer" : undefined;
  const i = f.input;
  const value = draft[f.id];
  switch (i.type) {
    case "choice": {
      const own = i.other ? (
        <TextField
          className="mt-2"
          aria-label={`Other answer to ${label}`}
          placeholder={i.multiple ? "Other: add your own" : "Other: your own words"}
          value={String(draft[i.other] ?? "")}
          onValue={set(i.other)}
        />
      ) : null;
      if (i.multiple) {
        const picked = Array.isArray(value) ? value : [];
        return (
          <Field label={label} error={error} group>
            {asked}
            <div className="grid gap-2" data-keyed={keyed || undefined}>
              {i.options.map((o, n) => (
                <CheckboxCard
                  key={o.value}
                  title={keyed && n < KEYS ? <><Key n={n + 1} />{o.label}</> : o.label}
                  description={o.description ?? undefined}
                  checked={picked.includes(o.value)}
                  onValue={(on) => set(f.id)(on ? [...picked, o.value] : picked.filter((p) => p !== o.value))}
                />
              ))}
            </div>
            {own}
          </Field>
        );
      }
      return (
        <Field label={label} error={error} group>
          {asked}
          <div data-keyed={keyed || undefined}>
            <RadioCards
              label={label}
              invalid={invalid}
              value={typeof value === "string" ? value : null}
              onChange={set(f.id)}
              options={i.options.map((o, n) => ({ value: o.value, title: keyed && n < KEYS ? <><Key n={n + 1} />{o.label}</> : o.label, description: o.description ?? undefined }))}
            />
          </div>
          {own}
        </Field>
      );
    }
    case "boolean":
      return <Checkbox label={label} description={hint} checked={value === true} onValue={set(f.id)} />;
    case "number":
      return (
        <Field label={label} error={error}>
          {asked}
          <NumberInput
            label={label}
            value={typeof value === "number" ? value : null}
            onValue={set(f.id)}
            min={i.minimum ?? undefined}
            max={i.maximum ?? undefined}
            step={i.integer ? 1 : 0.1}
            className="max-w-48"
          />
        </Field>
      );
    case "text": {
      const text = typeof value === "string" ? value : "";
      const type = { email: "email", uri: "url", date: "date", "date-time": "datetime-local" }[i.format ?? ""];
      return (
        <Field label={label} error={error}>
          {asked}
          {type ? <TextField type={type} value={text} onValue={set(f.id)} /> : <TextArea autoGrow rows={2} value={text} onValue={set(f.id)} />}
        </Field>
      );
    }
  }
}

/** One quiet line once it is over: what was asked, and what became of it. */
function Answered({ it }: { it: ItemOf<"question"> }) {
  const q = it.payload;
  const a = it.answer!;
  const said = a.answer.action === "accept" ? summary(q.fields, a.answer) : "";
  const outcome =
    a.answer.action === "accept"
      ? q.url
        ? "You opened the page."
        : `You answered: ${said || "nothing filled in"}`
      : a.answer.action === "decline"
        ? "You didn't answer."
        : "Closed without an answer.";
  return (
    <div className="flex items-start gap-2 px-1 text-[12.5px] leading-5">
      <Mark className="mt-2">
        <span className="size-1 rounded-full bg-ghost" />
      </Mark>
      <div className="min-w-0 flex-1">
        <p className="truncate text-muted" title={q.message}>
          {q.message || "The agent asked"}
        </p>
        <p className="text-pretty text-fg">{outcome}</p>
        {a.note ? <p className="text-xs text-faint">{a.note}</p> : null}
      </div>
    </div>
  );
}
