// Agent replies are Markdown (GFM: lists, task lists, tables, fenced code) with formulas and Mermaid diagrams. Raw HTML is not
// rendered, and nothing is loaded from the network: images of the project's artifacts are shown, others become links.
import { createContext, isValidElement, lazy, memo, Suspense, useContext, useDeferredValue, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import ReactMarkdown, { type Components, type Options } from "react-markdown";
import remarkGfm from "remark-gfm";
import { mathMarkdown } from "../../lib/math";
import { CopyButton, cx } from "../../components/ui";
import { ChatImage } from "./Media";
import { highlight, TOKEN } from "../code/highlight";

// KaTeX, its styles and fonts: only for chats with a formula in them.
const MathMarkdown = lazy(() => import("./MathMarkdown").then((m) => ({ default: m.MathMarkdown })));
// Mermaid: only for messages with a diagram in them.
const Mermaid = lazy(() => import("../artifacts/whiteboard/Mermaid"));
/** What "Open as whiteboard" on a diagram does; it is only offered when given. */
const OpenWhiteboard = createContext<((code: string) => void) | undefined>(undefined);

function Diagram({ code }: { code: string }) {
  const open = useContext(OpenWhiteboard);
  return (
    <Suspense fallback={<CodeBlock code={code} lang="mermaid" />}>
      <Mermaid code={code} onOpenWhiteboard={open} />
    </Suspense>
  );
}

/**
 * A table scrolls sideways when it is wider than the reply. Then the edge where it is cut is a line, and a quiet line
 * below says how many columns are out of sight and takes you to them.
 */
function WideTable({ children }: { children?: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const [cut, setCut] = useState<{ left: boolean; right: number } | null>(null);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const measure = () => {
      if (el.scrollWidth <= el.clientWidth + 1) return setCut(null);
      const edge = el.getBoundingClientRect().right;
      const hidden = [...(el.querySelector("tr")?.children ?? [])].filter((c) => (c.querySelector(".md-cell") ?? c).getBoundingClientRect().right > edge + 1).length;
      setCut((o) => (o && o.left === el.scrollLeft > 1 && o.right === hidden ? o : { left: el.scrollLeft > 1, right: hidden }));
    };
    measure();
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    ro?.observe(el);
    el.addEventListener("scroll", measure, { passive: true });
    return () => {
      ro?.disconnect();
      el.removeEventListener("scroll", measure);
    };
  }, []);
  const go = () => {
    const el = box.current;
    if (!el) return;
    el.scrollTo({ left: cut?.right ? el.scrollWidth : 0, behavior: "smooth" });
  };
  return (
    <div className="min-w-0">
      <div ref={box} className={cx("overflow-x-auto overscroll-x-contain", !!cut?.right && "border-r border-line-strong", cut?.left && "border-l border-line-strong")}>
        <table>{children}</table>
      </div>
      {cut ? (
        <button type="button" onClick={go} className="mt-1 text-xs text-faint transition-colors hover:text-fg pointer-coarse:min-h-10">
          {cut.right ? `${cut.right} more column${cut.right === 1 ? "" : "s"} to the right` : "Back to the first column"}
        </button>
      ) : null}
    </div>
  );
}

function Link({ href, children }: { href?: string; children?: ReactNode }) {
  // Agents also link to files (`src/a.ts:12`); those lead nowhere in this app.
  if (!href || !/^(https?:|mailto:)/i.test(href)) return <span title={href}>{children}</span>;
  return (
    <a href={href} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}

/** Names agents put after a fence, as the file extensions `highlight` knows. */
const LANGS: Record<string, string> = {
  typescript: "ts",
  javascript: "js",
  rust: "rs",
  python: "py",
  golang: "go",
  bash: "sh",
  shell: "sh",
  zsh: "sh",
  console: "sh",
  shellscript: "sh",
  yml: "yaml",
  "c++": "cpp",
  csharp: "cs",
  kotlin: "kt",
  jsonc: "json",
  docker: "dockerfile",
};

/** The code scrolls sideways under its own bar, so the button never covers any of it. One line needs no bar. */
export const CodeBlock = memo(function CodeBlock({ code, lang }: { code: string; lang?: string }) {
  const short = !code.includes("\n");
  const tokens = useMemo(() => {
    const l = (lang ?? "").toLowerCase();
    return l ? highlight(`code.${LANGS[l] ?? l}`, code) : [{ text: code }];
  }, [code, lang]);
  return (
    <div className={cx("flex min-w-0 rounded-xl border border-line bg-surface", !short && "flex-col")}>
      <div
        className={cx(
          "flex shrink-0 items-center text-xs text-faint select-none",
          short ? "order-last gap-1 self-start py-1 pr-1 pl-2" : "justify-between border-b border-line-soft py-0.5 pr-1 pl-3.5",
        )}
      >
        <span className="max-w-32 truncate">{lang}</span>
        <CopyButton text={code} label="Copy code">
          Copy
        </CopyButton>
      </div>
      <pre className={cx("min-w-0 flex-1 overflow-x-auto overscroll-x-contain px-3.5 font-mono text-[13px] leading-[1.55]", short ? "py-2 pointer-coarse:py-3.5" : "py-3")}>
        {tokens.map((t, i) => (t.kind ? <span key={i} className={TOKEN[t.kind]}>{t.text}</span> : t.text))}
      </pre>
    </div>
  );
});

export const COMPONENTS: Components = {
  a: ({ href, children }) => <Link href={href}>{children}</Link>,
  img: ({ src, alt }) => <ChatImage src={typeof src === "string" ? src : undefined} alt={alt} />,
  pre: ({ children }) => {
    const { children: code, className } = isValidElement<{ children?: ReactNode; className?: string }>(children) ? children.props : {};
    const text = String(code ?? "").replace(/\n$/, "");
    const lang = /language-(\S+)/.exec(className ?? "")?.[1];
    return lang === "mermaid" ? <Diagram code={text} /> : <CodeBlock code={text} lang={lang} />;
  },
  table: ({ children }) => <WideTable>{children}</WideTable>,
  // A cell is as wide as its text up to a measure, then wraps; the table grows past the reply and scrolls instead of
  // squeezing every column down to one word per line.
  th: ({ children, style }) => (
    <th style={style}>
      <div className="md-cell">{children}</div>
    </th>
  ),
  td: ({ children, style }) => (
    <td style={style}>
      <div className="md-cell">{children}</div>
    </td>
  ),
};
const PLUGINS = [remarkGfm];

/** What a viewer adds: its own links and images (artifacts), its own plugins. Keep both stable. */
export type MarkdownExtras = {
  components?: Components;
  rehypePlugins?: Options["rehypePlugins"];
  /** Offered on Mermaid diagrams: "Open as whiteboard". */
  onOpenWhiteboard?(code: string): void;
};

export const Markdown = memo(function Markdown({ text, components, rehypePlugins, onOpenWhiteboard, className }: { text: string; className?: string } & MarkdownExtras) {
  // Text that streams in is parsed again with every piece; scrolling and typing go first.
  const shown = useDeferredValue(text);
  const math = useMemo(() => mathMarkdown(shown), [shown]);
  const all = useMemo(() => (components ? { ...COMPONENTS, ...components } : COMPONENTS), [components]);
  const plain = (
    <ReactMarkdown remarkPlugins={PLUGINS} rehypePlugins={rehypePlugins} components={all}>
      {shown}
    </ReactMarkdown>
  );
  return (
    <OpenWhiteboard.Provider value={onOpenWhiteboard}>
      <div className={cx("prose-chat", className)}>
        {math === null ? (
          plain
        ) : (
          <Suspense fallback={plain}>
            <MathMarkdown text={math} components={components} rehypePlugins={rehypePlugins} />
          </Suspense>
        )}
      </div>
    </OpenWhiteboard.Provider>
  );
});
