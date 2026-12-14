// Agent replies are Markdown (GFM: lists, task lists, tables, fenced code). Raw HTML is not rendered,
// and nothing is loaded from the network: images become links.
import { isValidElement, memo, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { CopyButton } from "../../components/ui";

function Link({ href, children }: { href?: string; children?: ReactNode }) {
  // Agents also link to files (`src/a.ts:12`); those lead nowhere in this app.
  if (!href || !/^(https?:|mailto:)/i.test(href)) return <span title={href}>{children}</span>;
  return (
    <a href={href} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}

export function CodeBlock({ code, lang }: { code: string; lang: string }) {
  return (
    <div className="group/code relative">
      <pre className="overflow-x-auto rounded-md border border-line bg-surface px-3.5 py-3 font-mono text-[13px] leading-[1.55]">{code}</pre>
      <span className="absolute top-1.5 right-1.5 flex items-center gap-2 rounded-md bg-surface pl-2 text-2xs text-faint">
        {lang ? <span className="pr-1.5 group-focus-within/code:hidden group-hover/code:hidden">{lang}</span> : null}
        <span className="not-group-focus-within/code:not-group-hover/code:not-pointer-coarse:sr-only">
          <CopyButton text={code} label="Copy code" />
        </span>
      </span>
    </div>
  );
}

const COMPONENTS: Components = {
  a: ({ href, children }) => <Link href={href}>{children}</Link>,
  img: ({ src, alt }) => <Link href={typeof src === "string" ? src : undefined}>{alt || "Image"}</Link>,
  pre: ({ children }) => {
    const p = isValidElement<{ className?: string; children?: ReactNode }>(children) ? children.props : {};
    return <CodeBlock code={String(p.children ?? "").replace(/\n$/, "")} lang={/language-(\S+)/.exec(p.className ?? "")?.[1] ?? ""} />;
  },
  table: ({ children }) => (
    <div className="overflow-x-auto">
      <table>{children}</table>
    </div>
  ),
};
const PLUGINS = [remarkGfm];

export const Markdown = memo(function Markdown({ text }: { text: string }) {
  return (
    <div className="prose-chat">
      <ReactMarkdown remarkPlugins={PLUGINS} components={COMPONENTS}>
        {text}
      </ReactMarkdown>
    </div>
  );
});
