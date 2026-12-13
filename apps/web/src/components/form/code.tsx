// Monospace editor for small config files: line numbers, indentation, inline parse problems.
import { useId, useRef, type KeyboardEvent, type Ref } from "react";
import { cx } from "../../lib/cx";
import { Message, useControl } from "./field";
import { useAutoGrow } from "./text";

export type CodeLanguage = "json" | "toml" | "text";
export type CodeProblem = { message: string; line: number | null };

/** What is wrong with `text`, or null. Empty text is fine. TOML gets a structural check only. */
export function parseProblem(text: string, language: CodeLanguage): CodeProblem | null {
  if (!text.trim() || language === "text") return null;
  return language === "json" ? jsonProblem(text) : tomlProblem(text);
}

function jsonProblem(text: string): CodeProblem | null {
  try {
    JSON.parse(text);
    return null;
  } catch (e) {
    const raw = e instanceof Error ? e.message : String(e);
    // V8: "… at position 12 (line 2 column 3)". JavaScriptCore gives no position.
    const line = raw.match(/line (\d+)/)?.[1];
    const pos = raw.match(/position (\d+)/)?.[1];
    const atEnd = /end of JSON|EOF/i.test(raw);
    const n = line ? Number(line) : pos ? text.slice(0, Number(pos)).split("\n").length : atEnd ? text.trimEnd().split("\n").length : null;
    const what = raw
      .replace(/^JSON(?:\.parse: | Parse error: )/i, "")
      .replace(/,? ?(?:\.\.\.)?"[^]*" is not valid JSON$/, "")
      .replace(/ in JSON at position.*$| at position.*$| \(line .*$/, "")
      .trim();
    return { message: atEnd ? "The JSON ends too early" : what || "Not valid JSON", line: n };
  }
}

function tomlProblem(text: string): CodeProblem | null {
  const lines = text.split("\n");
  let depth = 0;
  let quote: string | null = null;
  let opened = 0;
  for (let n = 0; n < lines.length; n++) {
    const line = lines[n];
    if (!quote && depth === 0) {
      const t = line.trim();
      if (!t || t.startsWith("#")) continue;
      if (t.startsWith("[")) {
        if (!/^(\[[^[\]]+\]|\[\[[^[\]]+\]\])\s*(#.*)?$/.test(t)) return { message: "Table header is not closed", line: n + 1 };
        continue;
      }
      if (!/^(?:[\w-]+|"[^"]*"|'[^']*')(?:\s*\.\s*(?:[\w-]+|"[^"]*"|'[^']*'))*\s*=\s*[^\s#]/.test(t))
        return { message: t.includes("=") ? "Expected name = value" : "Expected name = value or a [table]", line: n + 1 };
      opened = n + 1;
    }
    for (let i = 0; i < line.length; i++) {
      const three = line.slice(i, i + 3);
      if (quote) {
        if (line[i] === "\\" && quote[0] === '"') i++;
        else if (line.startsWith(quote, i)) {
          i += quote.length - 1;
          quote = null;
        }
      } else if (three === '"""' || three === "'''") {
        quote = three;
        i += 2;
      } else if (line[i] === '"' || line[i] === "'") quote = line[i];
      else if (line[i] === "#") break;
      else if (line[i] === "[" || line[i] === "{") depth++;
      else if ((line[i] === "]" || line[i] === "}") && --depth < 0) return { message: `Unexpected ${line[i]}`, line: n + 1 };
    }
    if (quote?.length === 1) return { message: "Text is missing its closing quote", line: n + 1 };
  }
  if (quote) return { message: "Text is missing its closing quotes", line: opened };
  return depth > 0 ? { message: "A bracket is never closed", line: opened } : null;
}

export function CodeInput({
  value,
  onChange,
  language = "text",
  validate,
  rows = 8,
  maxHeight = 420,
  placeholder,
  disabled,
  readOnly,
  autoFocus,
  id,
  invalid,
  className,
  ref,
  ...rest
}: {
  value: string;
  onChange: (value: string) => void;
  language?: CodeLanguage;
  /** Extra check once the text parses (a required key, a known shape). */
  validate?: (value: string) => string | null;
  /** Height when empty; grows with the text up to `maxHeight` pixels. */
  rows?: number;
  maxHeight?: number;
  placeholder?: string;
  disabled?: boolean;
  readOnly?: boolean;
  autoFocus?: boolean;
  id?: string;
  invalid?: boolean;
  className?: string;
  ref?: Ref<HTMLTextAreaElement>;
  "aria-label"?: string;
}) {
  const messageId = useId();
  const el = useRef<HTMLTextAreaElement>(null);
  const gutter = useRef<HTMLDivElement>(null);
  const problem = parseProblem(value, language);
  const error = problem
    ? `${problem.line ? `Line ${problem.line}: ` : ""}${problem.message}`
    : value.trim() && validate
      ? validate(value)
      : null;
  const control = useControl({ id, invalid: error ? true : invalid, "aria-describedby": error ? messageId : undefined });
  useAutoGrow(el, value, maxHeight);

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const t = e.currentTarget;
    if (e.key !== "Enter" || e.shiftKey || e.metaKey || e.ctrlKey || e.altKey || e.nativeEvent.isComposing) return;
    // Carry the indentation over to the new line, one level deeper after an opening bracket.
    const before = t.value.slice(0, t.selectionStart);
    const line = before.slice(before.lastIndexOf("\n") + 1);
    const indent = (line.match(/^\s*/)?.[0] ?? "") + (/[{[]\s*$/.test(line) ? "  " : "");
    if (!indent) return;
    e.preventDefault();
    const at = t.selectionStart + 1 + indent.length;
    onChange(`${before}\n${indent}${t.value.slice(t.selectionEnd)}`);
    requestAnimationFrame(() => t.setSelectionRange(at, at));
  };

  const count = Math.max(value.split("\n").length, 1);
  return (
    <div className={className}>
      <div className="field-box items-stretch overflow-hidden font-mono text-xs leading-5">
        <div aria-hidden className="w-9 shrink-0 overflow-hidden border-r border-line bg-white/[0.02] py-2 pr-2 text-right text-ghost select-none">
          <div ref={gutter}>
            {Array.from({ length: count }, (_, i) => (
              <div key={i} className={cx("field-line", problem?.line === i + 1 && "text-err")}>
                {i + 1}
              </div>
            ))}
          </div>
        </div>
        <textarea
          {...control}
          aria-label={rest["aria-label"]}
          ref={(n) => {
            el.current = n;
            if (typeof ref === "function") ref(n);
            else if (ref) ref.current = n;
          }}
          value={value}
          rows={rows}
          wrap="off"
          placeholder={placeholder}
          disabled={disabled}
          readOnly={readOnly}
          autoFocus={autoFocus}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          autoComplete="off"
          onChange={(e) => onChange(e.target.value)}
          onKeyDown={onKeyDown}
          onScroll={(e) => {
            if (gutter.current) gutter.current.style.transform = `translateY(${-e.currentTarget.scrollTop}px)`;
          }}
          className="field-input field-code"
        />
      </div>
      <Message id={messageId} error={error} />
    </div>
  );
}
