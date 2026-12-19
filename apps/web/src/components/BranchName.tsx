// A branch named as a thing: the branch glyph, then the name in mono. The one way to show a branch's name:
// timeline labels and read-outs, the sidebar, pickers and their options, `PageBranch`, dialogs.
//  * In a row (the default) it is a flex item: the glyph never shrinks, the name truncates; its baseline is the name's.
//  * `inline` is for a name inside a sentence: glyph and name stay together, and never truncate.
// The glyph is grey; on the timeline it takes the lane's colour (`color`), since colour says which branch.
import type { ReactNode } from "react";
import { IconBranch } from "./icons";
import { cx } from "../lib/cx";

export type BranchNameProps = {
  name: string;
  /** Glyph size in px: 12 next to `text-2xs`, 13 next to `text-xs`, 14 next to `text-sm`. */
  size?: number;
  /** The glyph's colour (a CSS colour); otherwise `iconClassName`, else grey. */
  color?: string;
  iconClassName?: string;
  className?: string;
  /** Flows inside a sentence instead of truncating in a row. */
  inline?: boolean;
  /** Shown instead of the name (a shortened one); the name stays the accessible text through `title`. */
  children?: ReactNode;
};

export function BranchName({ name, size = 12, color, iconClassName, className, inline, children }: BranchNameProps) {
  const icon = (
    <IconBranch
      size={size}
      style={color ? { color } : undefined}
      className={cx("shrink-0", inline ? "mr-[0.3em] inline-block align-[-0.125em]" : "self-center", color ? null : (iconClassName ?? "text-faint"))}
    />
  );
  if (inline)
    return (
      <span className={cx("font-mono whitespace-nowrap", className)}>
        {icon}
        {children ?? name}
      </span>
    );
  return (
    <span className={cx("inline-flex max-w-full min-w-0 items-baseline gap-1 font-mono", className)}>
      {icon}
      <span className="min-w-0 truncate">{children ?? name}</span>
    </span>
  );
}

/** The glyph alone, for a `Picker`'s `icon` and its options (they place the icon themselves). */
export const branchGlyph = (size = 13, className?: string) => <IconBranch size={size} className={className} />;
