// "Which branch is this page about": ONE place and ONE control on every page of a project that has one.
//
// `Layout` owns two slots and `PageBranch` fills whichever is showing: in the top bar, right after the
// project ("api › feat/login › Code"), and where the phone shell's bar has no room, a row of its own
// under it. A page that works on a single branch renders `<PageBranch>` next to its `PageHeader`:
//  * `options` + `onChange`: a switcher (Code, a chat, the new-chat page);
//  * without them: the name as plain text, for a branch the page cannot change (`why` says why).
// Pages that show no single branch (the timeline, Artifacts) render nothing, and the slot stays empty.
import { createContext, useContext, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { IconChevron } from "./icons";
import { BranchName, branchGlyph } from "./BranchName";
import { Picker, type PickerOption } from "./Popover";

/** Where `PageBranch` goes (set by `Layout`): the element, and whether it is the row of the phone shell. */
export const BranchSlot = createContext<{ el: HTMLElement | null; phone: boolean }>({ el: null, phone: false });

export type PageBranchProps = {
  /** The branch the page is about. */
  branch: string;
  /** Every branch it can be switched to; with `onChange` the name is a switcher. */
  options?: PickerOption<string>[];
  onChange?: (branch: string) => void;
  /** Lets the user name a branch that doesn't exist yet. */
  create?: { label: (name: string) => ReactNode; normalize: (raw: string) => string; onCreate: (name: string) => void };
  placeholder?: string;
  /** A switch is under way. */
  busy?: boolean;
  /** Temporarily not to be touched (something else is changing). */
  disabled?: boolean;
  /** Shown instead of a switcher, and the reason, for a page whose branch cannot change right now. */
  why?: string;
};

/** The control itself, without a place: the same in the bar, on the phone row and in the fallback. */
function Control({ branch, options, onChange, create, placeholder, busy, disabled, why }: PageBranchProps) {
  if (options && onChange && !why) {
    return (
      <Picker
        label="Branch"
        mono
        searchable={options.length > 8}
        icon={branchGlyph(13)}
        value={branch}
        options={options.map((o) => (o.icon ? o : { ...o, icon: branchGlyph(13) }))}
        onChange={onChange}
        create={create}
        placeholder={placeholder}
        busy={busy}
        disabled={disabled}
        className="max-w-72 shrink! text-xs!"
      />
    );
  }
  return (
    <span title={why} className="flex h-7 min-w-0 shrink items-center px-2 text-xs text-muted pointer-coarse:h-10">
      <span className="sr-only">Branch: </span>
      <BranchName name={branch} size={13} className="gap-1.5" />
    </span>
  );
}

export function PageBranch(props: PageBranchProps) {
  const { el, phone } = useContext(BranchSlot);
  const control = <Control {...props} />;
  if (!el) return <div className="flex items-center px-3 pt-2">{control}</div>;
  return createPortal(
    <>
      {control}
      {phone ? null : <IconChevron size={13} className="shrink-0 text-ghost" />}
    </>,
    el,
  );
}

/** The two places `Layout` provides: the bar's (after the project crumb) and the phone's row. */
export const barSlotClass = "hidden min-w-0 shrink items-center gap-1 desk:not-empty:flex";
export const rowSlotClass = "flex min-h-9 items-center border-t border-line px-2 py-0.5 empty:hidden desk:hidden";
