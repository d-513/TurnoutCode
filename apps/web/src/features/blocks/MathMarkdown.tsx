// Markdown with formulas, typeset by KaTeX. Loaded by `Markdown.tsx` when a message has one (`lib/math.ts`).
import { isValidElement, useMemo, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import katex from "katex";
import "katex/dist/katex.min.css";
// Copied formulas are their source.
import "katex/contrib/copy-tex";
import { COMPONENTS, type MarkdownExtras } from "./Markdown";

function Formula({ tex, display }: { tex: string; display: boolean }) {
  const html = useMemo(
    // An unknown command shows the source. `trust` off: no links, no images.
    () => katex.renderToString(tex, { displayMode: display, throwOnError: false, errorColor: "inherit", strict: "ignore", trust: false, maxSize: 40 }),
    [tex, display],
  );
  const Box = display ? "div" : "span";
  return <Box dangerouslySetInnerHTML={{ __html: html }} />;
}

type Code = { children?: ReactNode; className?: string };
const WITH_MATH: Components = {
  ...COMPONENTS,
  code: ({ className, children }) =>
    className?.includes("math-inline") ? <Formula tex={String(children)} display={false} /> : <code className={className}>{children}</code>,
  pre: (props) => {
    const code = isValidElement<Code>(props.children) ? props.children.props : null;
    if (code?.className?.includes("math-display")) return <Formula tex={String(code.children ?? "").trim()} display />;
    const Pre = COMPONENTS.pre as (p: typeof props) => ReactNode;
    return <Pre {...props} />;
  },
};
const PLUGINS = [remarkGfm, remarkMath];

export function MathMarkdown({ text, components, rehypePlugins }: { text: string } & MarkdownExtras) {
  const all = useMemo(() => (components ? { ...WITH_MATH, ...components } : WITH_MATH), [components]);
  return (
    <ReactMarkdown remarkPlugins={PLUGINS} rehypePlugins={rehypePlugins} components={all}>
      {text}
    </ReactMarkdown>
  );
}
