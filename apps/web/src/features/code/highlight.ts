// Small, deliberately modest syntax colouring: comments, strings, numbers and keywords only.
// Output is plain text spans, and anything it doesn't recognise stays uncoloured.
import type { DiffRow } from "./parsePatch";

export type Token = { text: string; kind?: "comment" | "string" | "number" | "keyword" };

type Lang = { comment: string; string: string; keywords: string };

const C_COMMENT = String.raw`\/\/[^\n]*|\/\*[\s\S]*?(?:\*\/|$)`;
const HASH_COMMENT = String.raw`(?<![^\s;])#[^\n]*`;
const DOUBLE = String.raw`"(?:\\.|[^"\\\n])*"`;
/** Not after a letter, so `don't` and Rust lifetimes are left alone. */
const SINGLE = String.raw`(?<!\w)'(?:\\.|[^'\\\n])*'`;
const CHAR = String.raw`'(?:\\[^\n']+|[^'\\\n])'`;
const BACKTICK = "`(?:\\\\[\\s\\S]|[^`\\\\])*`";

const js: Lang = {
  comment: C_COMMENT,
  string: [DOUBLE, SINGLE, BACKTICK].join("|"),
  keywords:
    "abstract as async await break case catch class const continue declare default delete do else enum export extends false finally for from function if implements import in instanceof interface let new null of private protected public readonly return satisfies static super switch this throw true try type typeof undefined var void while yield",
};
const rust: Lang = {
  comment: C_COMMENT,
  string: `${DOUBLE}|${CHAR}`,
  keywords:
    "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while",
};
const go: Lang = {
  comment: C_COMMENT,
  string: [DOUBLE, CHAR, BACKTICK].join("|"),
  keywords:
    "break case chan const continue default defer else false for func go goto if import interface map nil package range return select struct switch true type var",
};
const c: Lang = {
  comment: C_COMMENT,
  string: `${DOUBLE}|${CHAR}`,
  keywords:
    "abstract assert auto boolean bool break byte case catch char class const constexpr continue default delete do double else enum extends extern false final finally float for if implements import include inline int interface long namespace new null nullptr override package private protected public return short signed sizeof static struct super switch template this throw throws true try typedef typename union unsigned using var virtual void volatile while",
};
const python: Lang = {
  comment: HASH_COMMENT,
  string: [String.raw`"""[\s\S]*?(?:"""|$)`, String.raw`'''[\s\S]*?(?:'''|$)`, DOUBLE, SINGLE].join("|"),
  keywords:
    "False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return self try while with yield",
};
const shell: Lang = {
  comment: HASH_COMMENT,
  string: `${DOUBLE}|${SINGLE}`,
  keywords: "case do done elif else esac export fi for function if in local return then while",
};
const config: Lang = { comment: HASH_COMMENT, string: `${DOUBLE}|${SINGLE}`, keywords: "true false null yes no" };
const json: Lang = { comment: C_COMMENT, string: DOUBLE, keywords: "true false null" };
const sql: Lang = {
  comment: String.raw`--[^\n]*|\/\*[\s\S]*?(?:\*\/|$)`,
  string: SINGLE,
  keywords: "add alter and as asc begin by check commit constraint create default delete desc drop exists foreign from group if in index insert integer into is join key left limit not null on or order pragma primary references select set table text trigger unique update values where with",
};
const css: Lang = { comment: String.raw`\/\*[\s\S]*?(?:\*\/|$)`, string: `${DOUBLE}|${SINGLE}`, keywords: "" };

const BY_EXT: Record<string, Lang> = {
  ...Object.fromEntries(["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"].map((x) => [x, js])),
  ...Object.fromEntries(["c", "h", "cc", "cpp", "hpp", "java", "kt", "cs", "swift"].map((x) => [x, c])),
  ...Object.fromEntries(["sh", "bash", "zsh"].map((x) => [x, shell])),
  ...Object.fromEntries(["toml", "yaml", "yml", "ini", "conf"].map((x) => [x, config])),
  rs: rust,
  go,
  py: python,
  json,
  sql,
  css,
};

/** Beyond this, colouring costs more than it helps. */
const MAX_CHARS = 200_000;

export function highlight(path: string, text: string): Token[] {
  const lang = BY_EXT[path.slice(path.lastIndexOf(".") + 1).toLowerCase()];
  if (!lang || text.length > MAX_CHARS) return [{ text }];
  const words = new Set(lang.keywords.split(" "));
  const re = new RegExp(`(${lang.comment})|(${lang.string})|(?<![\\w$#.-])(\\d[\\w.]*)|([A-Za-z_$][\\w$]*)`, "g");
  const out: Token[] = [];
  let last = 0;
  for (const m of text.matchAll(re)) {
    const kind = m[1] ? "comment" : m[2] ? "string" : m[3] ? "number" : words.has(lang === sql ? m[0].toLowerCase() : m[0]) ? "keyword" : undefined;
    if (!kind) continue;
    if (m.index > last) out.push({ text: text.slice(last, m.index) });
    out.push({ text: m[0], kind });
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push({ text: text.slice(last) });
  return out;
}

/** Classes of the kinds of tokens (`--syntax-*` in index.css). */
export const TOKEN: Record<NonNullable<Token["kind"]>, string> = {
  comment: "text-[var(--syntax-comment)]",
  string: "text-[var(--syntax-string)]",
  number: "text-[var(--syntax-number)]",
  keyword: "text-[var(--syntax-keyword)]",
};

/** Colour each side of a diff's hunk as one text, so that comments and strings over several lines work. */
export function paint(path: string, rows: DiffRow[]): Token[][] {
  const out: Token[][] = rows.map((r) => [{ text: r.text }]);
  const side = (kinds: string, into: DiffRow["kind"][]) => {
    let at: number[] = [];
    const flush = () => {
      if (at.length) {
        let line = 0;
        const lines: Token[][] = at.map(() => []);
        for (const t of highlight(path, at.map((i) => rows[i].text).join("\n"))) {
          t.text.split("\n").forEach((text, n) => {
            if (n) line++;
            if (text) lines[line].push({ text, kind: t.kind });
          });
        }
        at.forEach((i, n) => {
          if (into.includes(rows[i].kind)) out[i] = lines[n];
        });
      }
      at = [];
    };
    rows.forEach((r, i) => {
      if (r.kind === "hunk") flush();
      else if (kinds.includes(r.kind)) at.push(i);
    });
    flush();
  };
  side("ctx del", ["del"]);
  side("ctx add", ["ctx", "add"]);
  return out;
}
