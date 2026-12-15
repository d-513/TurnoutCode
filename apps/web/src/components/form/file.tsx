// Drop zone over a native file input: click, keyboard, drag and drop all end in `onFiles`. `useFileDialog` is the
// system's file dialog alone, for a button or menu item of the caller's.
import { useRef, useState, type ReactNode } from "react";
import { cx } from "../../lib/cx";
import { IconArrowUp, IconFile, IconX } from "../icons";
import { IconButton, Spinner } from "../ui";
import { Message, useControl } from "./field";

const size = (n: number) => (n < 1024 ? `${n} B` : n < 1_048_576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1_048_576).toFixed(1)} MB`);

/** Same rules as the native `accept`, which browsers ignore for dropped files. */
function accepts(f: File, accept?: string): boolean {
  if (!accept) return true;
  return accept.split(",").some((raw) => {
    const a = raw.trim().toLowerCase();
    if (a.startsWith(".")) return f.name.toLowerCase().endsWith(a);
    return a.endsWith("/*") ? f.type.startsWith(a.slice(0, -1)) : f.type === a;
  });
}

export function FileInput({
  files = [],
  onFiles,
  label = "Choose a file",
  hint,
  accept,
  multiple,
  maxBytes,
  disabled,
  busy,
  id,
  className,
}: {
  /** Chosen files, listed under the drop zone. Leave out when the caller shows them. */
  files?: File[];
  onFiles: (files: File[]) => void;
  label?: string;
  hint?: ReactNode;
  accept?: string;
  multiple?: boolean;
  maxBytes?: number;
  disabled?: boolean;
  busy?: boolean;
  id?: string;
  className?: string;
}) {
  const [over, setOver] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const control = useControl({ id });
  const off = disabled || busy;
  const take = (list: FileList | null) => {
    if (!list?.length || off) return;
    const got = multiple ? [...list] : [list[0]];
    const wrong = got.find((f) => !accepts(f, accept));
    const big = got.find((f) => maxBytes !== undefined && f.size > maxBytes);
    setError(wrong ? `${wrong.name} is not a ${accept} file` : big ? `${big.name} is over ${size(maxBytes!)}` : null);
    if (!wrong && !big) onFiles(multiple ? [...files, ...got] : got);
  };
  return (
    <div className={className}>
      <div
        className={cx("dropzone", over && "dropzone-over")}
        onDragOver={(e) => {
          e.preventDefault();
          if (!off) setOver(true);
        }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => {
          e.preventDefault();
          setOver(false);
          take(e.dataTransfer.files);
        }}
      >
        <input
          {...control}
          type="file"
          aria-label={control.id ? undefined : label}
          accept={accept}
          multiple={multiple}
          disabled={off}
          onChange={(e) => {
            take(e.target.files);
            // Lets the same file be picked again.
            e.target.value = "";
          }}
        />
        <span className="flex size-8 items-center justify-center rounded-lg bg-fg/[0.04] text-muted outline -outline-offset-1 outline-line">
          {busy ? <Spinner size={13} /> : <IconArrowUp size={14} />}
        </span>
        <span className="text-sm text-fg">
          {label} <span className="text-faint pointer-coarse:hidden">or drop it here</span>
        </span>
        {hint ? <span className="text-2xs text-faint">{hint}</span> : null}
      </div>
      {files.length ? (
        <ul className="mt-2 grid gap-1">
          {files.map((f, i) => (
            <li key={`${f.name}-${i}`} className="flex min-h-9 items-center pointer-coarse:min-h-10 gap-2 rounded-md bg-fg/[0.025] pr-1 pl-2.5 text-xs outline -outline-offset-1 outline-line">
              <IconFile size={13} className="shrink-0 text-faint" />
              <span className="min-w-0 flex-1 truncate font-mono">{f.name}</span>
              <span className="shrink-0 text-2xs text-faint">{size(f.size)}</span>
              <IconButton label={`Remove ${f.name}`} tooltip={false} size="sm" className="pointer-coarse:size-10" disabled={off} onClick={() => onFiles(files.filter((_, j) => j !== i))}>
                <IconX size={12} />
              </IconButton>
            </li>
          ))}
        </ul>
      ) : null}
      <Message error={error} />
    </div>
  );
}

/** `open()` shows the system's file dialog; put `input` anywhere in the tree. */
export function useFileDialog({ onFiles, label, multiple, accept }: { onFiles: (files: File[]) => void; label: string; multiple?: boolean; accept?: string }) {
  const ref = useRef<HTMLInputElement>(null);
  const input = (
    <input
      ref={ref}
      type="file"
      hidden
      aria-label={label}
      accept={accept}
      multiple={multiple}
      onChange={(e) => {
        const files = [...(e.target.files ?? [])];
        // Lets the same file be picked again.
        e.target.value = "";
        if (files.length) onFiles(files);
      }}
    />
  );
  return { open: () => ref.current?.click(), input };
}
