// What is being written in each chat: it survives a look at the terminal or at another chat.
import type { BlockId, ProjectId, SessionEventId } from "../../bindings";
import { createStore, useStore } from "../../store/store";
import { switchStep, typedStep, type UserStep } from "../../lib/steps";

/** A chat's message bar, the new chat of a project, or a message being edited. */
export type DraftKey = BlockId | `new:${ProjectId}` | `edit:${SessionEventId}`;

/** A file on its way into the artifacts. */
export type Upload = { id: number; file: File; error?: string };

export type Draft = {
  text: string;
  /** Pieces of the conversation the message answers to, sent as Markdown quotes before the text. */
  quotes: string[];
  /** Paths in the project's artifacts that go with the message. */
  attachments: string[];
  uploads: Upload[];
  /** The step this message starts; `null`: a plain message. */
  step: UserStep | null;
};

const EMPTY: Draft = { text: "", quotes: [], attachments: [], uploads: [], step: null };
export const drafts = createStore<Record<DraftKey, Draft>>({});

export const useDraft = (key: DraftKey): Draft => useStore(drafts, (s) => s[key] ?? EMPTY);

export function changeDraft(key: DraftKey, change: Partial<Draft> | ((d: Draft) => Partial<Draft>)) {
  drafts.set((s) => {
    const old = s[key] ?? EMPTY;
    return { ...s, [key]: { ...old, ...(typeof change === "function" ? change(old) : change) } };
  });
}

export function dropDraft(key: DraftKey) {
  drafts.set((s) => {
    if (!(key in s)) return s;
    const { [key]: _, ...rest } = s;
    return rest;
  });
}

/** The text as typed: `/plan ` at the start chooses that step. */
export function typeDraft(key: DraftKey, text: string) {
  changeDraft(key, (d) => {
    const typed = typedStep(text);
    return typed ? { step: typed.step, text: switchStep(typed.rest, d.step, typed.step) } : { text };
  });
}

/** Choose a step for the message (`null`: none): its instruction comes into the text, the old one goes. */
export function chooseStep(key: DraftKey, step: UserStep | null, plan?: string | null) {
  changeDraft(key, (d) => ({
    step,
    text: switchStep(d.text, d.step, step),
    // Build works from the plan the chat wrote last.
    attachments: step === "build" && plan && !d.attachments.includes(plan) ? [...d.attachments, plan] : d.attachments,
  }));
}

/** Each path once, in the order they came. */
export function attach(key: DraftKey, paths: string[]) {
  changeDraft(key, (d) => ({ attachments: [...new Set([...d.attachments, ...paths])] }));
}

/** The quote goes into the message bar, which takes the focus. */
export function quote(key: DraftKey, text: string) {
  if (!text.trim()) return;
  changeDraft(key, (d) => ({ quotes: [...d.quotes, text.trim()] }));
  document.querySelector<HTMLTextAreaElement>("[data-message-bar] textarea")?.focus();
}
