// Editor for environment-like pairs. Rows are plain data; pasting a `.env` fills several at once.
import { useRef, type ClipboardEvent, type KeyboardEvent } from "react";
import { cx } from "../../lib/cx";
import { IconPlus, IconTrash } from "../icons";
import { Button, IconButton } from "../ui";
import { FieldBoundary, Message } from "./field";
import { SecretInput, TextField } from "./text";

export type KeyValue = { key: string; value: string };

const ENV_KEY = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** `KEY=value` lines → pairs. Understands `export`, comments and quotes; null if nothing matches. */
export function parseEnv(text: string): KeyValue[] | null {
  const out: KeyValue[] = [];
  for (const line of text.split(/\r?\n/)) {
    const m = line.match(/^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$/);
    if (!m) continue;
    const raw = m[2].trim();
    const quoted = raw.match(/^(["'])(.*)\1(?:\s+#.*)?$/);
    out.push({ key: m[1], value: quoted ? quoted[2] : raw.replace(/\s+#.*$/, "") });
  }
  return out.length ? out : null;
}

/** Problem per row (null = fine). Empty rows are fine; drop them when saving. */
export function keyValueErrors(rows: KeyValue[], validateKey?: (key: string) => string | null): (string | null)[] {
  const check = validateKey ?? ((k: string) => (ENV_KEY.test(k) ? null : "Letters, digits and _ only, not starting with a digit"));
  return rows.map(({ key, value }, i) => {
    const k = key.trim();
    if (!k) return value ? "Name missing" : null;
    if (rows.findIndex((r) => r.key.trim() === k) !== i) return `${k} is already in the list`;
    return check(k);
  });
}

export function KeyValueList({
  rows,
  onChange,
  keyLabel = "Name",
  valueLabel = "Value",
  keyPlaceholder = "MY_TOKEN",
  valuePlaceholder = "value",
  addLabel = "Add variable",
  secret,
  validateKey,
  disabled,
  className,
}: {
  rows: KeyValue[];
  onChange: (rows: KeyValue[]) => void;
  keyLabel?: string;
  valueLabel?: string;
  keyPlaceholder?: string;
  valuePlaceholder?: string;
  addLabel?: string;
  /** Hide values behind show/hide. */
  secret?: boolean;
  /** Replaces the environment-variable check (pass `() => null` for free-form names). */
  validateKey?: (key: string) => string | null;
  disabled?: boolean;
  className?: string;
}) {
  const root = useRef<HTMLDivElement>(null);
  const errors = keyValueErrors(rows, validateKey);
  const set = (i: number, patch: Partial<KeyValue>) => onChange(rows.map((r, j) => (j === i ? { ...r, ...patch } : r)));
  const focusKey = (i: number) =>
    requestAnimationFrame(() => root.current?.querySelector<HTMLElement>(`[data-row="${i}"] input`)?.focus());
  const add = () => {
    onChange([...rows, { key: "", value: "" }]);
    focusKey(rows.length);
  };
  const paste = (i: number) => (e: ClipboardEvent<HTMLInputElement>) => {
    const pairs = parseEnv(e.clipboardData.getData("text"));
    if (!pairs) return;
    e.preventDefault();
    // A pasted name that is already listed updates that row.
    const next = rows.filter((r, j) => j !== i || r.key || r.value);
    for (const p of pairs) {
      const at = next.findIndex((r) => r.key === p.key);
      if (at < 0) next.push(p);
      else next[at] = p;
    }
    onChange(next);
  };
  const enter = (i: number) => (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key !== "Enter" || e.metaKey || e.ctrlKey || i !== rows.length - 1 || !rows[i].key) return;
    e.preventDefault();
    add();
  };
  const Value = secret ? SecretInput : TextField;
  return (
    <FieldBoundary>
      <div ref={root} className={cx("grid gap-4 sm:gap-2", className)}>
        {rows.map((r, i) => (
          <div key={i} data-row={i}>
            <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-1.5 sm:grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto]">
              <TextField
                mono
                aria-label={`${keyLabel} ${i + 1}`}
                placeholder={keyPlaceholder}
                value={r.key}
                disabled={disabled}
                invalid={!!errors[i]}
                onValue={(key) => set(i, { key })}
                onPaste={paste(i)}
              />
              <Value
                className="font-mono text-xs max-sm:order-last max-sm:col-span-2"
                aria-label={`${valueLabel} ${i + 1}`}
                placeholder={valuePlaceholder}
                value={r.value}
                disabled={disabled}
                spellCheck={false}
                onValue={(value) => set(i, { value })}
                onKeyDown={enter(i)}
              />
              <IconButton
                label={r.key ? `Remove ${r.key}` : `Remove row ${i + 1}`}
                tooltip={false}
                size="md"
                className="pointer-coarse:size-10"
                disabled={disabled}
                onClick={() => onChange(rows.filter((_, j) => j !== i))}
              >
                <IconTrash size={13} />
              </IconButton>
            </div>
            <Message error={errors[i]} />
          </div>
        ))}
        <div className="flex items-center gap-3">
          <Button size="sm" variant="ghost" className="-ml-1.5 pointer-coarse:h-10" icon={<IconPlus size={13} />} disabled={disabled} onClick={add}>
            {addLabel}
          </Button>
          {rows.length < 2 ? <span className="text-2xs text-faint">Pasting a .env into a name adds every line</span> : null}
        </div>
      </div>
    </FieldBoundary>
  );
}
