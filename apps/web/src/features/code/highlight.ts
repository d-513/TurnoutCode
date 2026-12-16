// Small, deliberately modest syntax colouring: comments, strings, numbers and keywords only.
// Output is plain text spans, and anything it doesn't recognise stays uncoloured.
import type { DiffRow } from "./parsePatch";

export type Token = { text: string; kind?: "comment" | "string" | "number" | "keyword" };

/** `extra`: more things to colour, matched before words and numbers (a tag, a key, a directive). `numbers: false`: prose has digits. */
type Lang = { comment: string; string: string; keywords: string; extra?: [NonNullable<Token["kind"]>, string][]; numbers?: boolean };

/** At the start of a line, indentation allowed. */
const LINE = String.raw`(?<![^
])`;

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
/** C and C++: preprocessor lines and the words C++ adds. */
const cpp: Lang = {
  ...c,
  keywords: `${c.keywords} alignas and decltype dynamic_cast explicit friend mutable noexcept not operator or reinterpret_cast static_assert static_cast thread_local const_cast co_await co_return co_yield concept requires`,
  extra: [["keyword", String.raw`${LINE}[ \t]*#[ \t]*[a-z]+`]],
};
const java: Lang = {
  ...c,
  keywords:
    "abstract assert boolean break byte case catch char class const continue default do double else enum extends false final finally float for if implements import instanceof int interface long native new non-sealed null package permits private protected public record return sealed short static strictfp super switch synchronized this throw throws transient true try var void volatile while yield",
  extra: [["keyword", String.raw`@[A-Za-z_]\w*`]],
};
const kotlin: Lang = {
  comment: C_COMMENT,
  string: [String.raw`"""[\s\S]*?(?:"""|$)`, DOUBLE, CHAR].join("|"),
  keywords:
    "abstract annotation as break by catch class companion const constructor continue crossinline data do else enum external false final finally for fun get if import in infix init inline inner interface internal is lateinit noinline null object open operator out override package private protected public reified return sealed set super suspend this throw true try typealias val value var vararg when where while",
  extra: [["keyword", String.raw`@[A-Za-z_]\w*`]],
};
const python: Lang = {
  comment: HASH_COMMENT,
  string: [String.raw`"""[\s\S]*?(?:"""|$)`, String.raw`'''[\s\S]*?(?:'''|$)`, DOUBLE, SINGLE].join("|"),
  keywords:
    "False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return self try while with yield",
  extra: [["keyword", String.raw`${LINE}[ \t]*@[A-Za-z_][\w.]*`]],
};
const shell: Lang = {
  comment: HASH_COMMENT,
  string: `${DOUBLE}|${SINGLE}`,
  keywords: "alias case cd do done echo elif else esac exit export fi for function if in local return set source then unset until while",
};
const dockerfile: Lang = {
  ...shell,
  keywords: "ADD ARG CMD COPY ENTRYPOINT ENV EXPOSE FROM HEALTHCHECK LABEL ONBUILD RUN SHELL STOPSIGNAL USER VOLUME WORKDIR AS",
};
const CONFIG_WORDS = "true false null yes no";
const yaml: Lang = {
  comment: HASH_COMMENT,
  string: `${DOUBLE}|${SINGLE}`,
  keywords: CONFIG_WORDS,
  // Keys: the word before a colon at the start of a line or a list item.
  extra: [["keyword", String.raw`(?<=(?:^|\n)[ \t-]*)[A-Za-z_][\w.-]*(?=[ \t]*:(?:\s|$))`]],
};
/** TOML and INI: `[table]` lines and the key before an equals sign. */
const toml: Lang = {
  comment: String.raw`(?<![^\s;])[#;][^\n]*`,
  string: `${DOUBLE}|${SINGLE}`,
  keywords: CONFIG_WORDS,
  extra: [
    ["keyword", String.raw`${LINE}[ \t]*\[\[?[^\]\n]+\]\]?`],
    ["keyword", String.raw`${LINE}[ \t]*[A-Za-z_][\w.-]*(?=[ \t]*=)`],
  ],
};
const html: Lang = {
  comment: String.raw`<!--[\s\S]*?(?:-->|$)`,
  string: `${DOUBLE}|${SINGLE}`,
  keywords: "",
  numbers: false,
  // Tags with their angle bracket, the closing bracket, doctype.
  extra: [["keyword", String.raw`<[!?\/]?[A-Za-z][\w:.-]*|\/?>`]],
};
const markdown: Lang = {
  comment: String.raw`<!--[\s\S]*?(?:-->|$)`,
  // Fenced code first (to its end), then code in a line.
  string: String.raw`${LINE}[ \t]*(?:\`\`\`|~~~)[\s\S]*?(?:\n[ \t]*(?:\`\`\`|~~~)|$)|\`[^\`\n]+\``,
  keywords: "",
  numbers: false,
  // Headings, list markers, quotes.
  extra: [
    ["keyword", String.raw`${LINE}#{1,6}[ \t][^\n]*`],
    ["keyword", String.raw`${LINE}[ \t]*(?:[-*+]|\d+\.|>)(?=[ \t])`],
  ],
};
const json: Lang = { comment: C_COMMENT, string: DOUBLE, keywords: "true false null" };
const sql: Lang = {
  comment: String.raw`--[^\n]*|\/\*[\s\S]*?(?:\*\/|$)`,
  string: SINGLE,
  keywords:
    "add all alter and as asc begin between by cascade case check commit constraint create cross default delete desc distinct do drop else end exists foreign from full group having if in index inner insert integer into is join key left like limit not nothing null offset on or order outer pragma primary references replace returning right rollback select set table text then transaction trigger union unique update values view when where with",
};
const CSS_EXTRA: Lang["extra"] = [
  ["keyword", String.raw`@[A-Za-z-]+|!important`],
  // A property: the word before a colon that isn't a pseudo-class (`a:hover`, `::before`).
  ["keyword", String.raw`--?[A-Za-z][\w-]*(?=\s*:(?![\w:]))|[a-z][a-z-]*(?=\s*:(?![\w:]))`],
  ["number", String.raw`#[0-9a-fA-F]{3,8}\b`],
];
const css: Lang = { comment: String.raw`\/\*[\s\S]*?(?:\*\/|$)`, string: `${DOUBLE}|${SINGLE}`, keywords: "", extra: CSS_EXTRA };
const scss: Lang = { ...css, comment: C_COMMENT };

const BY_EXT: Record<string, Lang> = {
  ...Object.fromEntries(["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"].map((x) => [x, js])),
  ...Object.fromEntries(["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx"].map((x) => [x, cpp])),
  ...Object.fromEntries(["cs", "swift"].map((x) => [x, c])),
  ...Object.fromEntries(["kt", "kts"].map((x) => [x, kotlin])),
  ...Object.fromEntries(["sh", "bash", "zsh", "env"].map((x) => [x, shell])),
  ...Object.fromEntries(["yaml", "yml"].map((x) => [x, yaml])),
  ...Object.fromEntries(["toml", "ini", "conf", "cfg"].map((x) => [x, toml])),
  ...Object.fromEntries(["html", "htm", "xml", "svg", "vue", "xhtml", "xsd", "plist"].map((x) => [x, html])),
  ...Object.fromEntries(["md", "markdown", "mdx"].map((x) => [x, markdown])),
  ...Object.fromEntries(["json", "jsonc", "json5"].map((x) => [x, json])),
  ...Object.fromEntries(["scss", "less"].map((x) => [x, scss])),
  java,
  dockerfile,
  rs: rust,
  go,
  py: python,
  sql,
  css,
};

/** Beyond this, colouring costs more than it helps. */
const MAX_CHARS = 200_000;

export function highlight(path: string, text: string): Token[] {
  const lang = BY_EXT[path.slice(path.lastIndexOf(".") + 1).toLowerCase()];
  if (!lang || text.length > MAX_CHARS) return [{ text }];
  const words = new Set(lang.keywords.split(" "));
  const extra = lang.extra ?? [];
  const parts = [lang.comment, lang.string, ...extra.map(([, re]) => re), lang.numbers === false ? "(?!)" : String.raw`(?<![\w$#.-])\d[\w.]*`, String.raw`[A-Za-z_$][\w$]*`];
  const kinds: (Token["kind"] | "word")[] = ["comment", "string", ...extra.map(([k]) => k), "number", "word"];
  const re = new RegExp(parts.map((p) => `(${p})`).join("|"), "g");
  const out: Token[] = [];
  let last = 0;
  for (const m of text.matchAll(re)) {
    const found = kinds[m.slice(1).findIndex((g) => g !== undefined)];
    const kind = found === "word" ? (words.has(lang === sql ? m[0].toLowerCase() : m[0]) ? "keyword" : undefined) : found;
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
