// What the user fills in for an agent's question, and how an answer reads afterwards. Pure + tested.
import type { Answer, AnswerValue, QuestionField } from "../../bindings";

/** By field id (and a choice's `other` id). Empty text and no picks count as not filled in. */
export type Draft = Record<string, AnswerValue | null>;

export function initialDraft(fields: QuestionField[]): Draft {
  const d: Draft = {};
  for (const f of fields) {
    const i = f.input;
    if (i.type === "choice") {
      d[f.id] = i.multiple ? i.default : (i.default[0] ?? null);
      if (i.other) d[i.other] = "";
    } else d[f.id] = i.default ?? (i.type === "text" ? "" : null);
  }
  return d;
}

const filled = (v: AnswerValue | null | undefined): v is AnswerValue =>
  v !== null && v !== undefined && !(typeof v === "string" && !v.trim()) && !(Array.isArray(v) && !v.length);

/** Required fields that are still empty. A choice's own words count for it. */
export function missing(fields: QuestionField[], draft: Draft): string[] {
  return fields
    .filter((f) => f.required && f.input.type !== "boolean")
    .filter((f) => !filled(draft[f.id]) && !(f.input.type === "choice" && f.input.other && filled(draft[f.input.other])))
    .map((f) => f.id);
}

export function toAnswer(draft: Draft): Answer {
  const values: Record<string, AnswerValue> = {};
  for (const [k, v] of Object.entries(draft)) if (filled(v)) values[k] = typeof v === "string" ? v.trim() : v;
  return { action: "accept", values };
}

/** "Postgres, with pgvector; 3": what was answered, in the order of the fields. */
export function summary(fields: QuestionField[], answer: Answer): string {
  const parts: string[] = [];
  for (const f of fields) {
    const i = f.input;
    const v = answer.values?.[f.id];
    const label = (s: string) => (i.type === "choice" ? (i.options.find((o) => o.value === s)?.label ?? s) : s);
    const words: string[] = [];
    if (typeof v === "boolean") words.push(v ? "yes" : "no");
    else if (typeof v === "number") words.push(String(v));
    else if (typeof v === "string") words.push(label(v));
    else if (Array.isArray(v)) words.push(...v.map(label));
    const own = i.type === "choice" && i.other ? answer.values?.[i.other] : undefined;
    if (typeof own === "string" && own.trim()) words.push(own.trim());
    if (words.length) parts.push(words.join(", "));
  }
  return parts.join("; ");
}
