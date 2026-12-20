// Settling a chat is one mark everywhere (`IconSettle`): grey to settle; held down (ink on a fill) where the chat is
// settled, and pressing it again brings the chat back. The toolbar's "hide settled chats" is the same mark, held down
// while they are hidden. Words only in menus, hints and accessible names.
export const SETTLE = "Settle chat";
export const UNSETTLE = "Bring back";

/**
 * Ink and fill of a settle control: `on` = settled (or, in the toolbar, settled chats hidden). Important, so it wins
 * over a button variant's own colours.
 */
export const settleTone = (on: boolean) =>
  on ? "text-fg! bg-fg/[0.09]! hover:bg-fg/[0.13]!" : "text-faint! hover:text-fg! hover:bg-fg/[0.06]!";
