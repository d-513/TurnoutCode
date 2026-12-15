// Formulas in an agent's reply. Models write `$…$` and `$$…$$`, but just as often `\(…\)` and `\[…\]`, and they also
// write prices and shell variables. This turns what is a formula into what remark-math reads and escapes every other
// dollar sign. Code is never touched. Pure, unit-tested.

/** Fenced blocks (also one that is still being written) and inline code. */
const CODE = /^[ \t>]*(`{3,}|~{3,})[^\n]*(?:\n[\s\S]*?(?:^[ \t>]*\1[`~]*[ \t]*$|$(?![\s\S]))|$(?![\s\S]))|(?<!`)(`+)(?!`)[\s\S]*?[^`]\2(?!`)/gm;

/** In this order: what is escaped, display, inline. */
const MATH = /\\\\(?![[(])|\\\$|\\\[([\s\S]+?)\\\]|\$\$([\s\S]+?)\$\$|\\\(([\s\S]+?)\\\)|\$((?:\\.|[^$\\])+)\$|\$/g;

/** The Markdown to render with remark-math, or null: there is no formula in it. */
export function mathMarkdown(text: string): string | null {
  if (!/\$|\\[([]/.test(text)) return null;
  let found = false;
  const prose = (from: number, to: number) => {
    const part = text.slice(from, to);
    let out = "";
    let last = 0;
    MATH.lastIndex = 0;
    for (let m = MATH.exec(part); m; m = MATH.exec(part)) {
      const [whole, bracket, dollars, paren, inline] = m;
      const before = part[m.index - 1] ?? "";
      const after = part[m.index + whole.length] ?? "";
      out += part.slice(last, m.index);
      last = m.index + whole.length;
      const display = bracket ?? dollars;
      if (display?.trim() && !/\n[ \t>]*\n/.test(display)) {
        found = true;
        out += block(display, text, from + m.index, from + last);
      } else if (paren?.trim() && !/\n\s*\n/.test(paren)) {
        found = true;
        out += `$${paren.trim()}$`;
      } else if (inline && isFormula(inline, before, after)) {
        found = true;
        out += whole;
      } else if (whole.startsWith("$")) {
        // Not a formula: only this sign is done with, the next one may start one.
        out += "\\$";
        last = m.index + 1;
        MATH.lastIndex = last;
      } else out += whole;
    }
    return out + part.slice(last);
  };

  let out = "";
  let last = 0;
  for (const m of text.matchAll(CODE)) {
    out += prose(last, m.index) + m[0];
    last = m.index + m[0].length;
  }
  out += prose(last, text.length);
  return found ? out : null;
}

/** `$5 and $10`, `$HOME:$PATH` and `US$5` are not formulas. */
function isFormula(tex: string, before: string, after: string): boolean {
  if (/^\s|\s$|\n\s*\n/.test(tex) || /[\w$]/.test(before) || /[\w$]/.test(after)) return false;
  return !/^\d[\d.,]*\s*[a-z(,;]{2,}/i.test(tex);
}

/** A formula on lines of its own, as remark-math wants it: the fences alone on theirs, with the indent of the list or quote. */
function block(tex: string, text: string, from: number, to: number): string {
  const start = text.lastIndexOf("\n", from - 1) + 1;
  const head = text.slice(start, from);
  const indent = /^[ \t>]*(?:(?:[-*+]|\d+[.)])[ \t]+)?/.exec(head)![0].replace(/[^ \t>]/g, " ");
  const alone = /^[ \t>]*(?:(?:[-*+]|\d+[.)])[ \t]+)?$/.test(head);
  const end = /^[ \t]*(?:\n|$)/.test(text.slice(to));
  const body = tex
    .trim()
    .split("\n")
    .map((l) => indent + l.replace(/^[ \t>]+/, ""))
    .join("\n");
  return `${alone ? "" : `\n${indent}`}$$\n${body}\n${indent}$$${end ? "" : `\n${indent}`}`;
}
