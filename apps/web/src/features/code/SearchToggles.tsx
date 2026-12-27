// What counts as a match, as three small switches inside a search box.
import { cx } from "../../components/ui";

export type MatchOptions = { caseSensitive: boolean; wholeWord: boolean; regexp: boolean };

function Toggle({ on, label, children, onClick }: { on: boolean; label: string; children: string; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-pressed={on}
      aria-label={label}
      title={label}
      onMouseDown={(e) => e.preventDefault()}
      onClick={onClick}
      className={cx("flex h-5 min-w-5 shrink-0 items-center justify-center rounded-md px-0.5 text-2xs tracking-normal pointer-coarse:h-8 pointer-coarse:min-w-8", on ? "bg-fg text-bg" : "text-muted hover:bg-fg/[0.08] hover:text-fg")}
    >
      {children}
    </button>
  );
}

export function SearchToggles({ value, onChange }: { value: MatchOptions; onChange: (o: MatchOptions) => void }) {
  return (
    <span className="flex shrink-0 items-center gap-0.5 pr-1">
      <Toggle on={value.caseSensitive} label="Match case" onClick={() => onChange({ ...value, caseSensitive: !value.caseSensitive })}>
        Aa
      </Toggle>
      <Toggle on={value.wholeWord} label="Whole words" onClick={() => onChange({ ...value, wholeWord: !value.wholeWord })}>
        ab
      </Toggle>
      <Toggle on={value.regexp} label="Regular expression" onClick={() => onChange({ ...value, regexp: !value.regexp })}>
        .*
      </Toggle>
    </span>
  );
}
