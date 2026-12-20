// The places of the branch a page is about (`lib/places.ts`): its chats, each chat's screen and browser, and the
// branch's Code, Terminal and Application.
//  * Desk: a strip of tabs right under the top bar (`PlaceStrip`). Words with a 2px ink line under the current one;
//    a chat's screen and browser follow it after a "›", as in the breadcrumb. The chat's facts stay in the top bar.
//  * Phone: the page's title in the top bar opens a sheet of the same places (`PlaceMenu`), grouped the same way.
// Shown only on pages that are about one branch (a chat, Code, Terminal, Application, a new chat on a branch).
import { useMemo, useRef, useState, type ReactNode } from "react";
import { href, parseRoute, type Route } from "../lib/router";
import { branchOfRoute, branchPlaces, currentPlace, tabChats, type Place, type Places } from "../lib/places";
import { useApp } from "../store/app";
import { screenLine } from "../features/blocks/desktopView";
import { browserLine } from "../features/blocks/browserView";
import { useProjectChats } from "../store/chats";
import { useSettled } from "../store/settled";
import { StatusMark } from "./status";
import { cx, Tooltip } from "./ui";
import { Popover } from "./Popover";
import { BranchName } from "./BranchName";
import { IconApp, IconChevron, IconChevronDown, IconCode, IconGlobe, IconMonitor, IconPlus, IconTerminal } from "./icons";

/** The branch the route is about and its places; `null` where the page has no single branch. */
export function usePlaces(route: Route, projectId: string | undefined): { branch: string; places: Places } | null {
  const blockId = route.name === "block" ? route.blockId : undefined;
  const detail = useApp((s) => (blockId ? s.details[blockId] : undefined));
  const defaultBranch = useApp((s) => (projectId ? s.projects?.find((p) => p.id === projectId)?.default_branch : undefined));
  const chats = useProjectChats(projectId);
  const { settled } = useSettled();
  const branch = branchOfRoute(route, { chatBranch: detail?.block.branch, defaultBranch });
  const screen = detail?.desktop ? screenLine(detail.desktop) : undefined;
  const browser = detail?.browser ? browserLine(detail.browser) : undefined;
  // Route objects are made anew on every render: the address is what changes.
  const at = href(route);
  return useMemo(() => {
    const route = parseRoute(at);
    if (!projectId || !branch) return null;
    const own = tabChats(chats, branch, { open: blockId, settled });
    // The open chat may not be in the project's graph yet.
    if (detail && detail.block.branch === branch && !own.some((b) => b.id === detail.block.id)) own.push(detail.block);
    return { branch, places: branchPlaces({ projectId, branch, route, chats: own, screen, browser }) };
  }, [projectId, branch, chats, settled, blockId, detail, screen, browser, at]);
}

function Tab({ place, sub, children }: { place: Place; sub?: boolean; children?: ReactNode }) {
  return (
    <a
      href={place.href}
      aria-current={place.current ? "page" : undefined}
      title={place.hint ?? (place.kind === "chat" ? place.label : undefined)}
      data-place={place.kind}
      className={cx(
        "relative flex h-full shrink-0 items-center gap-2 text-sm whitespace-nowrap transition-colors outline-none focus-visible:bg-fg/[0.05]",
        sub ? "px-2" : "px-2.5",
        place.current
          ? "font-medium text-fg after:absolute after:right-2 after:bottom-0 after:left-2 after:h-0.5 after:bg-fg"
          : "text-muted hover:text-fg",
      )}
    >
      {children}
      <span className={cx(place.kind === "chat" && "max-w-[15rem] truncate")}>{place.label}</span>
    </a>
  );
}

const Divider = () => <span aria-hidden className="mx-1.5 h-4 shrink-0 border-l border-line" />;

/** The strip under the top bar (desk). */
export function PlaceStrip({ places }: { places: Places }) {
  return (
    <div className="hidden h-9 shrink-0 items-stretch border-b border-line bg-bg pr-3 pl-2 desk:flex">
      <nav aria-label="Places on this branch" className="scrollbar-none flex min-w-0 flex-1 items-stretch overflow-x-auto overscroll-x-contain">
        {places.chats.map((group) => (
          <span key={group[0].key} className="flex shrink-0 items-stretch">
            {group.map((p, i) =>
              i === 0 ? (
                <Tab key={p.key} place={p}>
                  {p.block ? <StatusMark status={p.block.status} label={false} className="w-3" /> : null}
                </Tab>
              ) : (
                <span key={p.key} className="flex items-stretch">
                  {i === 1 ? <IconChevron size={12} aria-hidden className="shrink-0 self-center text-ghost" /> : null}
                  <Tab place={p} sub />
                </span>
              ),
            )}
          </span>
        ))}
        {places.draft ? <Tab place={places.draft} /> : null}
        <Tooltip content="New chat on this branch" side="bottom" className="shrink-0 items-center">
          <a
            href={places.newChat}
            aria-label="New chat on this branch"
            className="mx-1 flex size-7 items-center justify-center rounded-md text-faint transition-colors hover:bg-fg/[0.05] hover:text-fg"
          >
            <IconPlus size={14} />
          </a>
        </Tooltip>
        <Divider />
        {places.branch.map((p) => (
          <Tab key={p.key} place={p} />
        ))}
      </nav>
    </div>
  );
}

const ICON: Record<Exclude<Place["kind"], "chat">, ReactNode> = {
  screen: <IconMonitor size={16} />,
  browser: <IconGlobe size={16} />,
  "new-chat": <IconPlus size={16} />,
  code: <IconCode size={16} />,
  terminal: <IconTerminal size={16} />,
  app: <IconApp size={16} />,
};

function SheetRow({ place, sub, onPick }: { place: Place; sub?: boolean; onPick: () => void }) {
  return (
    <a
      href={place.href}
      onClick={onPick}
      aria-current={place.current ? "page" : undefined}
      className={cx(
        "flex h-11 items-center gap-3 rounded-md pr-2 text-sm outline-none focus-visible:bg-fg/[0.06]",
        sub ? "pl-8" : "pl-2",
        place.current ? "bg-fg/[0.07] font-medium text-fg" : "text-fg hover:bg-fg/[0.05]",
      )}
    >
      <span className="flex w-4 shrink-0 justify-center text-muted">
        {place.kind === "chat" && place.block ? <StatusMark status={place.block.status} label={false} /> : ICON[place.kind as Exclude<Place["kind"], "chat">]}
      </span>
      <span className="min-w-0 flex-1 truncate">{place.label}</span>
    </a>
  );
}

/** The page's title as a button that opens the branch's places (phone). */
export function PlaceMenu({ branch, places, children }: { branch: string; places: Places; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const here = currentPlace(places);
  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`${here?.label ?? "Places"}: places on ${branch}`}
        onClick={() => setOpen((o) => !o)}
        className="relative flex min-w-0 items-center gap-1 rounded-md px-1 py-0.5 font-medium text-fg pointer-coarse:after:absolute pointer-coarse:after:-inset-y-[10px] pointer-coarse:after:inset-x-0"
      >
        <span className="truncate">{children}</span>
        <IconChevronDown size={13} className="shrink-0 text-faint" />
      </button>
      {open ? (
        <Popover anchor={anchor} onClose={() => setOpen(false)} className="w-[19rem]">
          <div role="dialog" aria-label={`Places on ${branch}`} className="flex flex-col gap-px">
            <p className="flex h-8 items-center px-2 text-xs text-faint">
              <BranchName name={branch} size={12} className="gap-1.5" />
            </p>
            {places.chats.map((group) => group.map((p, i) => <SheetRow key={p.key} place={p} sub={i > 0} onPick={() => setOpen(false)} />))}
            <SheetRow place={places.draft ?? { kind: "new-chat", key: "new", label: "New chat", href: places.newChat, current: false }} onPick={() => setOpen(false)} />
            <div className="my-1 border-t border-line" />
            {places.branch.map((p) => (
              <SheetRow key={p.key} place={p} onPick={() => setOpen(false)} />
            ))}
          </div>
        </Popover>
      ) : null}
    </>
  );
}
