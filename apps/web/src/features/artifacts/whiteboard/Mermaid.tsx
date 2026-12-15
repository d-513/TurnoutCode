// A Mermaid diagram as SVG in Turnout's look, light or dark like the page. Loaded by `Markdown.tsx` for ```mermaid
// fences. Code that doesn't parse (also while an agent is still writing it) shows as code, with the reason.
import { useEffect, useId, useState, useSyncExternalStore } from "react";
import mermaid from "mermaid";
import { Button, CopyButton } from "../../../components/ui";
import { CodeBlock } from "../../blocks/Markdown";
import { mermaidConfig } from "./theme";

export interface MermaidProps {
  code: string;
  /** Offered as "Open as whiteboard" when given. */
  onOpenWhiteboard?(code: string): void;
}

const DARK = "(prefers-color-scheme: dark)";
const subscribe = (on: () => void) => {
  const mq = window.matchMedia(DARK);
  mq.addEventListener("change", on);
  return () => mq.removeEventListener("change", on);
};

let renders = 0;
/** Mermaid has one global configuration; set it for every render, since the whiteboard's converter changes it too. */
async function render(code: string, dark: boolean, id: string): Promise<string> {
  mermaid.initialize(mermaidConfig(dark));
  const name = `mermaid-${id}-${renders++}`;
  try {
    await mermaid.parse(code);
    const { svg } = await mermaid.render(name, code);
    // Mermaid shrinks a diagram to any width. Down to 60% it fits the column; narrower than that it scrolls, readable.
    return svg.replace(/^(<svg[^>]*?)style="max-width: ([\d.]+)px;?"/, (_, head: string, w: string) => `${head}style="width: max(100%, ${Math.round(Number(w) * 0.6)}px); max-width: ${w}px; height: auto"`);
  } finally {
    // What Mermaid leaves behind when it fails.
    document.getElementById(`d${name}`)?.remove();
  }
}

export function Mermaid({ code, onOpenWhiteboard }: MermaidProps) {
  const dark = useSyncExternalStore(subscribe, () => window.matchMedia(DARK).matches);
  const id = useId().replace(/[^a-zA-Z0-9]/g, "");
  const [result, setResult] = useState<{ code: string; svg: string } | { code: string; error: string } | null>(null);
  const [source, setSource] = useState(false);

  useEffect(() => {
    let live = true;
    // Streaming text changes many times a second; draw once it rests.
    const t = setTimeout(() => {
      render(code, dark, id).then(
        (svg) => live && setResult({ code, svg }),
        (e: unknown) => live && setResult({ code, error: (e instanceof Error ? e.message : String(e)).split("\n").slice(0, 4).join("\n") }),
      );
    }, 150);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [code, dark, id]);

  if (!result || "error" in result)
    return (
      <div className="flex min-w-0 flex-col gap-1">
        <CodeBlock code={code} lang="mermaid" />
        {result && result.code === code ? <p className="text-xs text-faint">
            This diagram doesn't parse:
            <span className="block font-mono whitespace-pre-wrap">{result.error}</span>
          </p> : null}
      </div>
    );

  return (
    <figure className="flex min-w-0 flex-col rounded-md border border-line">
      <div className="flex shrink-0 items-center justify-between border-b border-line-soft py-0.5 pr-1 pl-3.5 text-xs text-faint select-none">
        <span>Diagram</span>
        <span className="flex items-center">
          {onOpenWhiteboard ? (
            <Button size="sm" variant="ghost" onClick={() => onOpenWhiteboard(code)}>
              Open as whiteboard
            </Button>
          ) : null}
          <Button size="sm" variant="ghost" aria-pressed={source} onClick={() => setSource(!source)}>
            {source ? "Diagram" : "Source"}
          </Button>
          <CopyButton text={code} label="Copy source">
            Copy
          </CopyButton>
        </span>
      </div>
      {source ? (
        <pre className="overflow-x-auto overscroll-x-contain px-3.5 py-3 font-mono text-[13px] leading-[1.55]">{code}</pre>
      ) : (
        <div
          role="img"
          aria-label="Diagram"
          className="mermaid-svg overflow-x-auto overscroll-x-contain p-4"
          // Mermaid's own output with `securityLevel: "strict"`: sanitised, no scripts, no links that run anything.
          dangerouslySetInnerHTML={{ __html: result.svg }}
        />
      )}
    </figure>
  );
}

export default Mermaid;
