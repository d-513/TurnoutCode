---
name: Turnout Code
description: Ink on paper, and the reverse. Colour is information.
colors:
  bg: "oklch(0.992 0.003 85)"
  bg-dark: "oklch(0.172 0.004 70)"
  pane: "oklch(0.975 0.004 82)"
  pane-dark: "oklch(0.188 0.0045 70)"
  surface: "oklch(0.955 0.005 80)"
  surface-dark: "oklch(0.208 0.005 70)"
  raised: "oklch(0.946 0.006 80)"
  raised-dark: "oklch(0.232 0.006 70)"
  composer: "oklch(1 0 0)"
  composer-dark: "oklch(0.228 0.006 70)"
  overlay: "oklch(0.998 0.002 85)"
  overlay-dark: "oklch(0.258 0.006 70)"
  fg: "oklch(0.215 0.008 70)"
  fg-dark: "oklch(0.935 0.005 80)"
  muted: "oklch(0.43 0.008 75)"
  muted-dark: "oklch(0.755 0.006 75)"
  faint: "oklch(0.53 0.007 75)"
  faint-dark: "oklch(0.64 0.007 75)"
  ghost: "oklch(0.68 0.006 75)"
  ghost-dark: "oklch(0.45 0.007 75)"
  field: "oklch(1 0 0)"
  field-dark: "oklch(0.192 0.005 70)"
  ok: "oklch(0.49 0.115 155)"
  ok-dark: "oklch(0.78 0.11 155)"
  warn: "oklch(0.5 0.12 58)"
  warn-dark: "oklch(0.82 0.14 75)"
  err: "oklch(0.53 0.19 26)"
  err-dark: "oklch(0.72 0.16 26)"
  rail-1: "oklch(0.54 0.13 245)"
  rail-1-dark: "oklch(0.76 0.1 245)"
  rail-2: "oklch(0.54 0.15 335)"
  rail-2-dark: "oklch(0.76 0.12 335)"
  rail-3: "oklch(0.54 0.09 195)"
  rail-3-dark: "oklch(0.76 0.08 195)"
  rail-4: "oklch(0.54 0.11 118)"
  rail-4-dark: "oklch(0.76 0.1 118)"
  rail-5: "oklch(0.54 0.16 292)"
  rail-5-dark: "oklch(0.76 0.11 292)"
typography:
  display:
    fontFamily: "Atkinson Hyperlegible Next Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.5rem"
    fontWeight: 600
    lineHeight: "2rem"
    letterSpacing: "-0.02em"
  headline:
    fontFamily: "Atkinson Hyperlegible Next Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.25rem"
    fontWeight: 600
    lineHeight: "1.75rem"
    letterSpacing: "-0.01em"
  title:
    fontFamily: "Atkinson Hyperlegible Next Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1rem"
    fontWeight: 600
    lineHeight: "1.5rem"
    letterSpacing: "-0.01em"
  chat:
    fontFamily: "Atkinson Hyperlegible Next Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.9375rem"
    fontWeight: 400
    lineHeight: "1.5rem"
    letterSpacing: "0em"
  body:
    fontFamily: "Atkinson Hyperlegible Next Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 400
    lineHeight: "1.25rem"
    letterSpacing: "0em"
  label:
    fontFamily: "Atkinson Hyperlegible Next Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.75rem"
    fontWeight: 500
    lineHeight: "1rem"
    letterSpacing: "0em"
  mono:
    fontFamily: "Atkinson Hyperlegible Mono Variable, SF Mono, ui-monospace, monospace"
    fontSize: "0.75rem"
    fontWeight: 400
    lineHeight: "1.125rem"
    letterSpacing: "-0.03em"
rounded:
  sm: "5px"
  md: "8px"
  lg: "10px"
  xl: "14px"
  2xl: "18px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "16px"
  lg: "24px"
  section: "48px"
components:
  button-primary:
    backgroundColor: "{colors.fg}"
    textColor: "{colors.bg}"
    typography: "{typography.body}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "32px"
  button-secondary:
    backgroundColor: "{colors.overlay}"
    textColor: "{colors.fg}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "32px"
  button-quiet:
    textColor: "{colors.muted}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "32px"
  field:
    backgroundColor: "{colors.field}"
    textColor: "{colors.fg}"
    rounded: "{rounded.md}"
    padding: "0 10px"
    height: "32px"
  prompt:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.fg}"
    typography: "{typography.chat}"
    rounded: "{rounded.lg}"
    padding: "10px 14px"
---

# Design System: Turnout Code

## Overview

**Creative North Star: "The Signal Diagram"**

Turnout looks like a signalling diagram printed in ink: lines that mean something, words next to them, and almost nothing else. The interface itself has no colour. Buttons, selection, focus and checked controls are ink on paper in light mode and paper on ink in dark mode.

Because the interface is quiet, the few things that do have a colour are seen at once: amber waits for you, red failed, and each branch on the timeline has a line of its own.

It is used all day next to an editor and, for a minute at a time, on a phone. So it is dense, it reads left to right, and the state of a thing comes before its details.

**Key Characteristics:**
- Light and dark follow the system; neither is the afterthought
- Colour is information, never decoration
- A state is a word or a shape, never a coloured dot
- Lists divided by lines instead of boxes
- Nothing spins, glows or blurs; what runs now has a band of ink passing along its words

## Colors

Warm near-neutral stone and charcoal greys (hue 70–85), and colour only where it says something. Names ending in `-dark` are the same token in dark mode; in code there is one name (`--color-bg`) and a media query.

### Primary
- **Ink** (`fg`): text, main buttons, selection, focus, checked controls.

### Neutral
- **Canvas** (`bg`): the inset workspace canvas on desktop (warm ivory paper in light mode, deep velvet charcoal in dark mode) and the page on phones.
- **Pane** (`pane`): gentle tonal step inside the inset canvas for Explorer, Branches panel, tab bars, status bars and diff headers.
- **Shell / Surface** (`surface`): the outer frame (sidebar, top bar), phone navigation, code blocks and tool output.
- **Raised** (`raised`): what the user wrote in a chat.
- **Composer** (`composer`): the elevated message bar card.
- **Overlay** (`overlay`): menus, dialogs, chats on the timeline, the lifted active segment in switches.
- **Muted, Faint** (`muted`, `faint`): secondary and tertiary text; both readable on every surface.
- **Ghost** (`ghost`): lines and glyphs, never text.

### Signals
- **Amber** (`warn`): needs you, or not committed, or not synced to the Hub when that needs the user (manual sync, a node that is offline). A waiting row gets a 10% tint.
- **Red** (`err`): failed, deleted lines.
- **Green** (`ok`): passed checks and added lines, nothing else.

### Branches
- **Rails** (`rail-1` to `rail-5`): blue, plum, teal, olive, violet, all equally light. The default branch is ink. Only lines and marks on the timeline use them, and project logos.

**The Ink Rule.** The interface is ink. If a button, link, tab or focus ring has a hue, it is wrong.

**The Two Alarms Rule.** Amber means "needs you" or "not committed". Red means "failed" or "removed". They are never used for anything else, and never as a branch colour.

**The Sync Rule.** Synced is plain text, no decoration ("Synced 12s ago"). What the Hub does not have yet is words ("3 files not synced yet"), amber only when the user has to act: manual sync mode, an offline node, a failed sync (red, with the reason). An automatic sync that is about to happen is quiet text, so nothing flashes amber for two seconds after every keystroke. A running sync says its phase and, while sending, "2 of 5 (1.1 MB of 3.8 MB)", with the shunting bar.

**The Word or Shape Rule.** Every state can be read without colour. Only what deserves a look has a mark: moving bar = working, amber filled square = needs you, red cross = failed. Answered, stopped, queued and not started have only the quiet grey dot; stopped, queued and not started say which they are in words where there is room. Answered never has a word: it is what most chats are, so the word told nobody anything (the user's call, 2026-12-20). Never a check (it says passed, which answered is not; the check belongs to CI), a dash (a minus or a button) or an open square (a checkbox).

## Typography

**Body Font:** Atkinson Hyperlegible Next. **Mono Font:** Atkinson Hyperlegible Mono. Both are bundled. It was drawn to keep similar letters apart, which is what branch names, hashes and commands need.

### Hierarchy
- **Display** (600, 24px/32px): the sign-in page.
- **Headline** (600, 20px/28px): rare, one per page.
- **Title** (600, 16px/24px): sections, such as a project or "Runners".
- **Chat** (400, 15px/24px): the conversation; prose at most 70ch, the column up to 72rem (The Chat Column Rule).
- **Body** (400, 13px/20px): everything else. Names in a list are weight 500.
- **Label** (500, 12px/16px): secondary lines and times.
- **Mono** (400, 12 to 13px): branches, paths, commands, hashes. Never product or agent names. A branch name always has the branch glyph before it (`BranchName`).

**The Twelve Pixel Rule.** No text is smaller than 12px.

## Layout

A 248px sidebar (56px collapsed) and a 46px top bar share the quiet outer shell (`surface`), cradling the rounded (`16px`) inset workspace canvas (`bg`) on desktop so tonal separation replaces hard intersecting hairlines; on phones the canvas runs edge to edge. The timeline, code and terminal fill the canvas (the terminal is the one place that does not use Atkinson: JetBrains Mono plus a symbols font, a native terminal's look, `lib/terminal.ts`); lists and settings are columns of 56 to 72rem. Rows are 40px, sections are 48px apart, and text aligns to the same left edge as the heading above it.

Below 768px, and on a phone on its side, the sidebar becomes a drawer and a bottom bar takes over; it shows how many chats need you. A row that does not fit drops its actions to a second line before it shortens the name. The branch a page is about is always in the same place: in the top bar right after the project ("api › feat/x › Code"), in the phone shell in a row under the bar. It is a switcher where the page can change it (Code, Terminal, a chat, a new chat) and plain text where it can't; pages that show no single branch (Timeline, Artifacts) leave the place empty. A chat's facts (status, ports, uncommitted work, Commit, pull request, "6 files +411 −0") sit in the top bar before Settle and ⋯, and on a phone in the row under it after the branch, status first, because the rest scrolls. Where the chat runs, its node, is in the message bar, beside how the agent works.

**The Place Rule.** The hierarchy is project › branch › place, and each level has one navigator, so no two lists compete for the same destinations (the user's call, 2026-12-20, after a tab strip that duplicated the sidebar: four navigators were three too many). The **sidebar is the tree**: the project's switcher, its places (Timeline, Artifacts, Dashboards), New chat, then its branches, the newest work first, each folding open to its chats, subagents under the chat that started them and "N settled" at the end, archived branches in a fold of their own. The **breadcrumb only says where you are** (project › branch ▾ › place › chat; a subagent names its parent first); its branch switches branch and keeps the place. A branch has **four fixed places, Chat · Code · Terminal · App**, and a project three, Timeline · Artifacts · Dashboards (a dashboard's own controls stand in that row too; it has no bar of its own): one switch in a row under the top bar that is always there and never changes shape, so nothing jumps (The Place Switch); Cmd/Ctrl+1…4 picks one. Nothing is opened or closed: each branch remembers its last place, chat and Code file, so going to a branch returns you where you were. "Needs you" is a count in the top bar ("■ 2", a list across every project, `N` for the next) and rolls up from a chat to its folded branch and to the project switcher. Ctrl/Cmd+K finds anything, recent first. Settings and Nodes say where back goes ("← webshop › feat/x › Code"). Back and forward are the first two buttons of the bar (Alt+←/→, the mouse's own buttons). On a phone: the top bar is Back, the branch (its switcher) and the count; a row under it holds the chat's title and facts; the bottom bar is Tree (the sidebar as a sheet) · Chat · Code · Terminal · App.

**The Whole Picture Rule.** The agent's screen and browser are always seen whole: fitted to the room they have, in proportion, never stretched (the browser is never drawn larger than it is), the zoom in words ("Fit, 64%"); "Actual size" shows them at their own size with scrolling, a choice kept per kind. They stand beside the conversation, one pane at a time (or a file the chat opened), toggled by a compact segmented group at the end of the place row (no prose prefix), whose left edge is a handle (drag, arrows, double click for half); the pane's bar takes it to full size or closes it, and a full screen or browser goes back beside the chat. The branch's Terminal and App are places only, never beside a chat (the user's call, 2026-12-20). Toggling a pane never adds a step to Back. On a phone the pane covers the screen. Taking over draws a 2px ink line round the picture.

**The Phone Rule.** On a phone it is an app, not a web page. The page never scrolls, zooms or bounces: the shell fills what the phone shows (`inset-view`, `lib/viewport.ts`), inside the safe areas, and only the view's own list or text scrolls, without pulling the page along. Nothing is wider than the screen; a row of tabs that doesn't fit scrolls sideways on its own. While the keyboard is up the tab bar goes under it; on a phone on its side the top bars go too. Menus and pickers come up from the bottom edge as sheets, dialogs too; only the slash menu stays over the message bar. Return makes a new line, Send sends. A long press does what a right click does. Bars, tabs and buttons can't be selected or called out; what agents and people wrote can.

## Elevation & Depth

Calm and layered. Depth comes from warm neutral tonal steps, the inset canvas frame, and gentle ambient shadows on elevated controls.

**Shadow Vocabulary**
- **Canvas** (`--shadow-canvas`): subtle rim and lift around the inset workspace canvas on desktop.
- **Sheet** (`--shadow-sheet`): gentle lift on timeline chat sheets, branch tips and active Code tabs.
- **Composer** (`--shadow-composer`, `--shadow-composer-focus`): the elevated floating message bar.
- **Pop** (`--shadow-pop`): menus, tooltips, toasts, the message bar on the timeline.
- **Modal** (`--shadow-modal`): dialogs.

## Shapes

Edges are soft and cushioned without becoming pill-heavy: 8px on standard controls and inputs, 10px on sidebar rows, segments and cards, 14px on code blocks, popovers and panels, 16px on the inset desktop canvas, 18px on user messages and dialogs, and 20px on the floating message bar (with a pill send button). Marks remain crisp; lines are subtle 1px hairlines, rails 2px.

**The Pixel Rule.** A line covers whole screen pixels, at every scale (1, 1.25, 1.5, 2, and the desktop app's zoom). A CSS pixel is often 1.25 or 1.5 screen pixels; a line that falls between them turns into a grey smear two pixels wide.
- Hairlines are a `border`, or an `outline` when they must not take room (inset: `outline -outline-offset-1`). Never `ring-*`, an inset `box-shadow` or a box 1px high: browsers snap borders and outlines to screen pixels, nothing else. Box shadows are for shadows and the focus ring.
- Things are placed by layout (`left`/`top`, flex, grid, margins), never by `transform`, which puts edges and text between pixels. To centre on a point, use a box of no width (`flex w-0 justify-center`). Transforms are for motion.
- Lines in SVG go through `lib/pixels.ts` (`lineAt`, `strokeWidth`, `snap`, with `usePixelRatio()`); curves end where the straight lines are. Widths round down to whole screen pixels, at least one, as browsers do with borders: at 1.25 a rail is 2 screen pixels, at 1.5 it is 3.
- Monospaced text is a whole pixel per character (`index.css`), so a 1x screen spaces it evenly.
- macOS smoothing thickens dark text on 1x screens; it is turned off only on fine screens and in dark mode.

## Components

### Buttons
Text, and an icon before the word where it helps an action be found at a glance (see Icons). Primary is ink, secondary has a 1px line, quiet has neither until hovered. One primary per view. 32px high, 28px in bars, 44px to hit on touch (40px to see in bars). Focus is a 2px ink ring with a 2px gap; disabled is grey text on a grey fill. Stopping something is a secondary button; red is for deleting.

### Lists
The default container. A line above, between and below; hover tints the row with 4% ink. Identity on the left, facts in the middle, state and actions on the right.

### Icons
Stroke icons from `components/icons.tsx` (24px grid, 1.6 stroke, `currentColor`, 14px beside a word, 15px alone in a bar), never in a tile and never in colour except a state's own (red cross, green check). Most of the interface is words; icons sit in icon-only controls, menus, the sidebar and the phone navigation, and before the word of the actions people look for in a bar (the user's call, 2026-12-20): Commit (the commit mark), Merge (the merge mark; on a phone the mark alone), Stop (a square), Push and Bring in on the timeline (an arrow up, down). Judge each: an icon goes on an action that is looked for, not on every button, and never on tabs; the places are not tabs (The Place Switch).

**The Place Switch.** The places of a branch (Chat, Code, Terminal, App) and of a project (Timeline, Artifacts, Dashboards) are one switch between views, not tabs, so each carries its own icon (the user's call, 2026-12-20: the tab row with its underline looked like browser tabs): a speech bubble, code brackets, a terminal prompt, a window with a play mark; the timeline's branching line, and a pile of sheets (`components/PlaceIcon.tsx`, the one source). On a desk they are segments on a faint grey track (`rounded-lg`, 5% ink); the current one is lifted onto the overlay colour with a hairline outline and a small shadow, its icon ink, the others grey words with fainter icons. Where the row is narrow only the icons stay (the words go to screen readers), and the shortcut is in the tooltip. The same icons are the phone's bottom bar, where the current one sits on a 9% ink segment, and the palette's places. What can stand beside a chat (the agent's screen or browser, while it has them) stays at the row's far end as a compact segmented toggle group matching the Place Switch (`rounded-xl`, lifted active segment, concise labels at wide widths, no prose prefix); with neither, the end of the row is empty.

**The Settle Mark.** Settling is one mark everywhere, a check in a circle (`IconSettle`, "done with it"), never a word on a button and never the eye: the chat's top bar, a sidebar row and a timeline sheet on hover, the timeline's chat menu and the chat's ⋯ menu (with their words), and before "Settled (N)" in the sidebar. It is a toggle: grey to settle, held down (ink on a 9% fill, `components/Settle.tsx::settleTone`) where a chat is settled, and pressing it again brings the chat back. The timeline's "hide settled chats" is the same mark, held down while they are hidden. It is an action, not a state: a chat's status never shows a check.

**Ports in the top bar** are a plug and how many listen (the plug, then "2"), just the plug while nothing does; the plug opens the panel with each port (a globe for a page, a plug for anything else, as on the Application page), the block and its variables.

**The Run Panel Exception.** The Application page is a run panel like a dev tool's (VS Code's Run and Debug, Docker Desktop), used by glancing down a list of commands, so there icons carry meaning words would only slow down: Start, Stop and Run again are buttons with an icon and a word (play, stop square), Restart and Remove are icon-only, each command shows its kind (service: a window with a pulse; task: an arrow to a stop), ports show a globe (a page) or a plug (anything else), the node picker a server, the output pane a terminal. It is the user's call (2026-12-19). The Nodes page follows it for the kind of each row, since it lists mixed things: a computer (a monitor), a sandbox (a closed box), a built-in type (a chip for Firecracker microVMs, a ribbed container for containers), a connected server (a server), a route (two ends through a box); grey line icons from `components/icons.tsx`, never filled, tinted or boxed. 

**The Code Page Exception.** The Code page is a lighter VS Code, and people find files and names in it by their editor cues (the user's call, 2026-12-19). So there, and only there with the artifact lists that share its file tree: every file carries its soft stroke file-type icon (Catppuccin Icons Latte/Mocha, MIT, bundled, `features/code/FileIcon.tsx`) paired with quiet monochrome folder outlines; completions carry VS Code's codicons for what they are (method, field, class, struct, keyword, …), purple for functions, blue for values, orange for types (`--symbol-*` tokens), the rest grey; problems are wavy lines under the code, red for errors and amber for warnings, and the status bar counts them in words ("2 errors, 1 warning"). These colours are the code's, like syntax colours: they never mean "needs you".

### Code
A calmer, Turnout-native code workspace that keeps the familiar VS Code cues people read at a glance (file icons, codicons, wavy diagnostics) inside Turnout's warm tokens, fonts and cushioned geometry. Explorer, tab strip, status bar and diff headers sit on the quiet `pane` tone divided by soft hairlines (`line-soft`); Explorer rows are inset with `8px` corners and hover/selected fills; open tabs are soft `10px` segments with the active file lifted onto `bg` with `--shadow-sheet` rather than boxed grid hairlines; Find floats as a `14px` overlay card inset from the top-right. While a language server answers, the editor completes as you type (Ctrl+Space asks, Tab or Enter takes, Esc closes): one row per name with its kind icon, the matched part in bold, what it is on the right in grey; the chosen one's signature and documentation stand in a pane beside the list. Hover cards and signature help are overlay panels with 14px corners: the signature in the code font, a soft 1px line, then the documentation; the parameter being written is bold and underlined. F12 or Ctrl-click goes to a definition, F8 to the next problem, Ctrl+Shift+M lists them under the editor. The status bar says in words what serves the file ("rust-analyzer", "No language server", "Language server unavailable"), never a dot.

### Run panel (Application)
One section per branch: branch icon and name, "default", what runs in words ("2 running, 1 failed", only the failed part red), and on the right "Runs on" with the node picker. Then one line per command: chevron, kind icon, name in mono with its description, the state in a column of its own, actions on the right. The state reads like a chat's: the moving bar and "Running for 1h 2m" (counts up), "Starting for 4s", the red cross and "Failed, exit 1 5m ago", the green check and "Done" for a task that passed (the only check, as for CI), the grey dot and "Stopped", "Ended" or "Not running". Under the name, the page it serves as "Open :20010" with its title, other ports by number and process. A line opens into a pane that reads like a terminal: margin ground, 8px corners, the command line on top with a copy button, JetBrains Mono, lines that report a failure in red, following the end with a "Latest" button when scrolled up. A branch without commands teaches: what a service and a task are, the `.turnout.toml` snippet with a Copy button, and "Ask an agent to add them". On a phone the state goes under the name and the actions stay beside it.

### Inputs
White (light) or near-black (dark) field with a 1px line that turns to ink on focus; an error shows a red line and a sentence. All of them come from `components/form`.

### Navigation
**The Standing Rule.** The navigation has the same frame on every page: the Turnout mark on top, Nodes and Settings at the bottom, and one project in between under its switcher (whose menu ends with All projects). Leaving a project does not take it away. Other projects are not listed; the switcher carries the amber mark when a chat there needs you, and the top bar counts them all. The phone keeps its bottom bar the same way: Tree, then the branch's four places.

**Project logo.** A project shows its name's first letter on a tint of a colour the name picks (`ProjectLogo`), wherever the project is named: sidebar, its menu, the breadcrumb, the Projects page. It is how you tell projects apart at a glance, so it stays.

An icon and a word per page in the sidebar; the current page has a grey fill and its icon turns from grey to ink. A branch is a row with its glyph and mono name and a fold; its chats hang under it with their status marks. The place row is The Place Switch (see Icons); tabs inside a page are words with a 2px ink line below the current one. Settings keeps its tabs and a search field in a strip that stays under the top bar while the page scrolls (on a phone the search sits under the tabs); results are a list of settings under their section's name, and the one jumped to is tinted until the next jump.

### Message bar
The same in a new chat (`ChatComposer`) and in an open one (`Composer`): the text, then one row. Attach, Step, and Capabilities (`CapabilitiesButton`, opening a dedicated popover for headless browser, virtual screen, and future CUA permissions with per-node availability notes) on the left; on the right one quiet button that names the agent and only what differs from the usual ("Claude Code, Sonnet 4.6, Full access"), then the mic and Send. The agent button opens one panel (`RunSettings`) with agent, model (reported by the agent or custom), access, and, for a new chat, node. Choices apply at once and the panel stays open. Effort always lives directly beside that button ("High ⌄", "Default ⌄"), at every width and on phones, and is never duplicated inside the panel or repeated on the agent button. An agent without effort steps has no such picker. Choices there are a grey track with the chosen one lifted onto an overlay segment with a soft ink outline: ink, not colour. A new chat has its own branch field, first in its row (an existing branch, or a new name with "from main" beside it); the breadcrumb only says where you are and is never a form field. A chosen step is a line above the text too, in words with pickers for what it works from ("Build login 3/7 done", "Review against login since main"), never a form and never text pasted into the box: what the user types stays their own. With an empty bar the same place may offer the last step's next move as one quiet button. Rarely used settings are never "More options": they have a place that is always there. The text area grows to a maximum and only then scrolls; a scrollbar on text that fits is a bug. On a phone the row has no room for both the agent's name and its facts, so the name gives way to the logo.

### Status mark
A 12px slot before every chat's title, in `components/status.tsx`: the busy mark (a small bar shunting back and forth), the amber square or the red cross (`EndMark`, whole screen pixels), and for every other state a small grey dot (6px, `faint`, round: the one round mark, so it is never the needs-you square even without colour). Most chats are answered and wait quietly for the user; the dot is the calmest thing on screen, and in a list of fifteen the ones that need you are found at once. An empty slot was tried and felt like something missing. Where there is room a word says which quiet state it is: "Stopped" in the chat header, the family list and on timeline sheets; an answered chat says nothing (in lists its time is on hover). A settled chat is the same mark, a step lighter. Settling is the Settle Mark (see Icons).

**Chats are told apart by ink and by agent, not by decoration.** In the sidebar and on the timeline a chat that goes on or wants something (working, queued, needs you, failed) has its title in ink; one that is answered, stopped or has not begun has it in grey, so the eye lands on the live ones. The agent is a quiet logo in ink on timeline sheets from 260px wide; the sidebar gives a chat's title the room (up to two lines, nothing else on the row; its state and age on hover), never in brand colours. Step, effort and node stay out of lists; they are in the chat. A chat's title is renamed in a small dialog (one field, Enter saves, Escape cancels, empty refused), opened from the chat's menu, a double click on its title in the top bar or the timeline's chat menu; there is no inline editing in the bar.

### Timeline
Branches are lines through time that leave their parent and come back on a merge; chats are small sheets on the line, as long as they took: mark, title, facts in one line as far as there is room. Chats at the same time run side by side like a passing loop and join again. Far out the sheets become marks and the names stand at the ends of the lines. Everything that goes on ends at Now; behind it, in a column of its own, is the "+" that goes on with the branch.

**The Fan-out Rule.** Lines are drawn like a transit map. A branch leaves its parent exactly at the commit it was made from, out of that commit's place on its mark (the middle of a mark of its own; where that commit is not on the timeline, where the branch began). Every line turns with one radius: a quarter circle off the line, a straight drop, a quarter circle into its row. Branches made from one commit leave that point together as a bundle of parallel tracks, evenly apart, turning round the corner like tracks round one bend (the outer ones on wider circles), and peel off one by one into their rows, the nearest row first, so none crosses another. Rows follow the tree: each branch sits right below the one it left, the newest nearest, and its own branches below it, so a fork only drops past rows that begin later and never crosses a line. Rows stay where they are while that crosses nothing; a new branch that belongs nearer its parent moves the rows below it down (news), rather than drop across them. Merges go back with the same two bends. A branch leaves like a next chat: after the parent's finished sheets have the room they would keep before one, so a sheet before it keeps its title and the point it leaves from stays free; a sheet after it on the parent starts once the whole bundle has turned away. Only a chat still going on when a branch leaves is drawn over that point, as long as it took. Diagonals were left out on purpose: the timeline is time, and a 45° run would move a branch's start later the further down its row is.

**The Still Rule.** Nothing on the timeline moves or grows because the pointer is over it. Hovering only adds ink, fills places that were kept free, and says more in the bar below. Things move when you scroll, zoom or click, or when there is news.

### Nodes
Two lists: **Computers** (every computer running turnoutd, once, whatever it does) and **Connected** (Incus and Docker/Podman servers the Hub drives through their APIs). Sandboxes stand under where they come from: **built-in** ones (Firecracker microVMs, containers: what Turnout runs itself on a computer) under that computer and its type, connected ones under their server. A row is an icon for its kind, the name, then its state as a word on the right ("Online", "Offline for 3 h", "Starting" with the shunting bar; amber only for draining, another build or a sandbox that never connected) and a ⋯ menu; under it one quiet line of facts (OS, screen, "Direct, 2 ms", build), the agents as ink logos, and the chats working there. Drain, remove and destroy are in the menu and say what they will do before they do it. Adding is a button at each list's head; an empty list says what it is for and offers the same. The UI says "built-in" and "connected", never "executor" or "backend".

### Chat
One vertical track: minimal stroke glyphs for what you wrote (`IconUser` / `TurnoutMark` / `IconClock` when queued), the agent's logo for its answer, ticks for tool calls, and `IconAttention` / `IconCheckCircle` / `IconXCircle` / `IconMilestone` for gates, verdicts, and step results.

A tool call is one quiet line, closed until pressed, also while it runs or is being written: a verb in the past and what it was done to ("Read src/a.rs lines 1–40", "Ran `cargo test` exit 1", "Edited a.ts +12 −3"). A run of finished calls folds into one line ("Read 5 files, ran 2 commands"); file changes, failures and Turnout's own notes keep lines of their own, and a failure that ended the turn is open; while the agent works a failure is a closed red line with its exit code like the rest. The call that runs now has the busy mark on the track and ink passing along its words (`.shimmer`, still for reduced motion); what it prints so far is a press away. Nothing opens by itself while the agent works: the check after a turn and what the agent thinks ("Thinking" at the end of the track) are closed lines too. Opened, a change is a real diff (numbered, coloured as code, removed above added, long unchanged stretches folded), a new file is its numbered lines without a green page, a read is the file with its line numbers, a command's output keeps its red, green, yellow and bold; anything long is cut short with a way to see all. A question from the agent stops the track with an amber square, shows the command in full and offers the agent's own answers once, the least far-reaching first.

**The Chat Column Rule.** The track, the message bar, the subagents line, the task list and the pinned line share one column (`.chat-col`, `--chat-w` in index.css), so their edges line up. It grows with the window and stops at 72rem: up to 44rem it fills the width less 1rem (phone) or 1.5rem a side; wider, it leaves 9rem a side for a message's actions; past 90rem only the margins grow. Prose (paragraphs, lists, headings, quotes, what you wrote) keeps a reading measure of 70ch, about 95 of Atkinson's narrow letters at 15px; code, tables, diffs, tool output and the message bar use the whole column. So a wide window gives the wide things room instead of margins, and lines of text never get long (the user's call, 2026-12-20: "the margins are kinda wide, esp if you make the window wider it's all condensed").

**The conversation follows its end, and lets go at once.** At the end it follows new output in the same frame, without a jump or a smooth slide. Any move up, even one notch of a wheel, a touchpad's first pixels, a finger, a key or the scrollbar held, stops following, and what you read stays put while text grows below and while things above change size (Turnout keeps its own anchor: WebKit has none). "Jump to latest" appears while you are away and something new came in, or the end is more than a screen away; back at the end, by the button or by scrolling, it follows again (`lib/follow.ts`).

What the agent says on its way (text that more tool calls follow in the same turn) is set in `muted`; the last text of a turn, the answer, is ink. Pointing at a tool line gives it a 4.5% ink ground a little wider than the text. While a call runs at the end of the chat it carries the open end of the track and how long the turn has taken, so there is no second "Working" line under it. A chat without messages says so in the middle of the page.

**Subagents stay out of the way.** What a chat's agent does with other chats reads like its tool calls: "Wrote to …" and "… reported back" are quiet closed lines with the other chat's agent logo in ink, never brand colours and never the raised box of what you wrote. A message another chat wrote to this one is shown, quietly, because the agent reads it like yours. The subagents themselves are one closed line above the message bar, in the composer's width, on the page's own ground with no band, border or header rule ("▪ Subagents 1 needs you · 1 running · 2 finished", only the first part amber), which opens into rows aligned under the mark: needs you first, then what works, then chats that stay, then the finished one-shots, muted, in the same list (no second chevron). Each row is mark, title, its branch right after the title (only when it differs), the state word at the far edge. A one-shot subagent that has finished is gone from the sidebar and the timeline; its report in the parent's chat is also where it is opened from. Tables in a reply keep their columns readable and scroll sideways; where they are cut is a line, with how many columns are out of sight below.

What you write while the agent works stands below the open end of the track, with an open square and one quiet line that says when it is sent and to whom. The answer goes on growing above it.

## Do's and Don'ts

### Do:
- **Do** use the tokens in `apps/web/src/index.css`, and check every new screen in light and dark.
- **Do** put "Needs you" first, in those words, wherever a chat waits.
- **Do** divide lists with 1px lines (`line`) and group with space.
- **Do** keep tabs text only (the places are a switch with icons, not tabs), and give a button an icon only where it is an action people look for (Icons); icons are for icon-only controls, menus, the sidebar and the phone navigation, the actions named in Icons, the Settle Mark, the Application page (The Run Panel Exception), the Code page (The Code Page Exception), and before the names of things (below).
- **Do** put the branch glyph before every branch name that names a branch as a thing: timeline labels and read-outs, the sidebar, pickers and their options, the page's branch, rows in dialogs, names in a dialog's sentences (`components/BranchName.tsx`, the one way). It is grey; on the timeline it takes the lane's colour. The glyph never shrinks, the name truncates. Pages that name other things (commands, nodes, ports on the Application page) do the same with their own glyph.
- **Do** give touch screens 44px targets (`pointer-coarse`), and every hover-only thing a way by tap or long press.
- **Do** show an action where it applies, and the rest in its menu.
- **Do** answer hover and focus at once, as a native app does: colour, fill, outline and buttons shown on hover change in the same frame, never fade in (`--default-transition-duration: 0s`, so `transition-*` without a duration is instant). Only motion takes time: a chevron turning, a switch's knob, a sheet or menu coming in.

### Don't:
- **Don't** use coloured or pulsing dots, pills, chips, or icons in tinted tiles. The one tile with a letter is a project's logo.
- **Don't** put a coloured stripe along one side of a box, or a box inside a box.
- **Don't** use gradients, glass, glow or blur as decoration.
- **Don't** use Tailwind's own palette or a hex value in a component.
- **Don't** write counts and labels that repeat what the list already shows.
- **Don't** join facts with middle dots or dashes; use a comma or leave one out.
