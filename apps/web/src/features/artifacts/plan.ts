// A plan is Markdown whose `- [ ]` / `- [x]` lines are its steps. Pure, tested.

export type Task = { line: number; done: boolean; text: string };
/** `heading`: which heading of the document it is (from 0), to find it on screen. */
export type Section = { title: string; level: number; heading: number; done: number; total: number };
export type Plan = { tasks: Task[]; sections: Section[]; done: number; total: number };

/** A GFM task list item: the list marker, the box and what follows. Also inside quotes. */
const TASK = /^((?:[ \t]*>)*[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]+)\[([ xX])\](?=[ \t]|$)(.*)$/;
const HEADING = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+)?[ \t]*$/;
const FENCE = /^[ \t>]*(`{3,}|~{3,})/;

/** `---` front matter at the very top: its length in characters (0: none). */
export function frontMatterLength(text: string): number {
  const m = /^---\r?\n(?:.*\r?\n)*?---[ \t]*(?:\r?\n|$)/.exec(text);
  return m ? m[0].length : 0;
}

/** Calls `each` for every line outside fenced code, with its number (from 0). */
function proseLines(text: string, each: (line: string, n: number) => void) {
  let fence: string | null = null;
  text.split("\n").forEach((raw, n) => {
    const line = raw.replace(/\r$/, "");
    const f = FENCE.exec(line);
    if (fence) {
      if (f && f[1][0] === fence[0] && f[1].length >= fence.length && line.trim().replace(/^>\s*/, "") === f[1]) fence = null;
      return;
    }
    if (f) {
      fence = f[1];
      return;
    }
    each(line, n);
  });
}

export function parsePlan(text: string): Plan {
  const skip = frontMatterLength(text);
  const firstLine = skip ? text.slice(0, skip).split("\n").length - 1 : 0;
  const tasks: Task[] = [];
  const sections: Section[] = [];
  let current: Section | null = null;
  proseLines(text, (line, n) => {
    if (n < firstLine) return;
    const h = HEADING.exec(line);
    if (h) {
      current = { title: h[2].trim(), level: h[1].length, heading: sections.length, done: 0, total: 0 };
      sections.push(current);
      return;
    }
    const t = TASK.exec(line);
    if (!t) return;
    const done = t[2] !== " ";
    tasks.push({ line: n, done, text: t[3].trim() });
    const s = current as Section | null;
    if (s) {
      s.total++;
      if (done) s.done++;
    }
  });
  const done = tasks.filter((t) => t.done).length;
  return { tasks, sections: sections.filter((s) => s.total > 0), done, total: tasks.length };
}

/** The same text with step `index` (in the order of `parsePlan`) ticked or not; nothing else changes. */
export function toggleTask(text: string, index: number, done: boolean): string {
  const task = parsePlan(text).tasks[index];
  if (!task) return text;
  const lines = text.split("\n");
  const line = lines[task.line];
  const cr = line.endsWith("\r") ? "\r" : "";
  lines[task.line] = line.slice(0, line.length - cr.length).replace(TASK, (_, lead: string, _box: string, rest: string) => `${lead}[${done ? "x" : " "}]${rest}`) + cr;
  return lines.join("\n");
}

/** What is shown of a plan or note: the front matter only names its kind and title. */
export const withoutFrontMatter = (text: string) => text.slice(frontMatterLength(text));
