# Turnout logo

A railway switch: one track, and the one that leaves it.

| File | What it is |
|---|---|
| `mark.svg` | **The source.** The mark alone, in `currentColor`, on a 24-unit grid |
| `icon.svg` | App icon: the mark on a light tile with rounded corners, transparent around it |
| `icon-full.svg` | The same without rounding, for places that cut their own shape (Android, iOS) |
| `icon-1024.png` | `icon.svg` for stores, READMEs and slides |

To change the logo edit `mark.svg` (or the colours and sizes in `build.mjs`) and run `make icons`. That rewrites the files above and
every copy the apps use: `crates/desktop/icons/` (Dock, window, menu bar) and `apps/web/public/` (favicon, PWA, iOS). Commit them.
The UI draws the mark itself (`components/icons.tsx::TurnoutMark`); a test checks that it is the same.

Colours: ink `#09090b` on paper `#fafafa`, or the reverse. No gradients, no other colours.
