// "Tell chats" in the bar: whether it is on, and a panel with the switch, the line each chat gets, and which chats.
import { useRef, useState, type RefObject } from "react";
import type { Dashboard } from "../../bindings";
import { errorMessage } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { Popover } from "../../components/Popover";
import { cx } from "../../components/ui";
import { SwitchRow } from "../../components/form";
import { IconChevronDown } from "../../components/icons";
import { href } from "../../lib/router";
import { notify } from "../../store/app";
import { JustChanged, updateDashboard } from "./data";
import { folderOf } from "./words";

export function TellChats({ dashboard: d, anchor, open, onOpen }: { dashboard: Dashboard; anchor: RefObject<HTMLButtonElement | null>; open: boolean; onOpen: (open: boolean) => void }) {
  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-label={`Tell chats: ${d.tell ? "on" : "off"}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => onOpen(!open)}
        className={cx("inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2 text-xs text-muted hover:bg-fg/[0.06] hover:text-fg pointer-coarse:h-11", open && "bg-fg/[0.06] text-fg")}
      >
        <span>
          Tell<span className="max-sm:hidden"> chats</span>: <span className={d.tell ? "font-medium text-fg" : undefined}>{d.tell ? "on" : "off"}</span>
        </span>
        <IconChevronDown size={12} className="shrink-0 text-faint" />
      </button>
      {open ? (
        <Popover anchor={anchor} align="end" onClose={() => onOpen(false)} className="w-[22rem]">
          <Panel dashboard={d} onStale={() => onOpen(false)} />
        </Popover>
      ) : null}
    </>
  );
}

function Panel({ dashboard: d, onStale }: { dashboard: Dashboard; onStale: () => void }) {
  const offline = useHubLink().state === "offline";
  const [busy, setBusy] = useState(false);
  // What it said when it opened: words that change under the user's hand are not what they allow.
  const seen = useRef(d.tell_seen);
  const tell = async (on: boolean) => {
    setBusy(true);
    try {
      await updateDashboard(d, on ? { tell: on, tell_seen: seen.current } : { tell: on });
    } catch (e) {
      notify("error", errorMessage(e));
      if (e instanceof JustChanged) onStale();
    } finally {
      setBusy(false);
    }
  };
  return (
    <div role="dialog" aria-label="Tell chats" className="flex flex-col gap-3 p-2 text-xs text-muted">
      <div title={offline ? NEEDS_HUB : undefined}>
        <SwitchRow title="Tell chats" description="Every chat it covers gets the line below with your message, so it can post here." checked={d.tell} onChange={(on) => void tell(on)} busy={busy} disabled={offline} />
      </div>
      <blockquote className="rounded-xl bg-surface px-3 py-2 text-sm text-pretty break-words text-fg">
        <span className="font-mono text-xs">{d.name}</span>
        {d.description ? `: ${d.description}` : <span className="text-muted"> (it has no description, so chats won't know what to post)</span>}
      </blockquote>
      <div>
        {d.branches.length ? (
          <>
            <p>Covers chats on these branches, and the chats they start:</p>
            <ul className="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 font-mono text-fg">
              {d.branches.map((g) => (
                <li key={g} className="min-w-0 break-all">
                  {g}
                </li>
              ))}
            </ul>
          </>
        ) : (
          <p>Covers chats on every branch.</p>
        )}
      </div>
      <p>
        Chats can ask for its longer instructions, if it has any. They are in{" "}
        <a href={href({ name: "artifacts", projectId: d.project_id, path: folderOf(d.name, "dashboard.toml") })} className="text-fg underline underline-offset-2">
          dashboard.toml
        </a>
        . If these words or branches change, this turns itself off.
      </p>
    </div>
  );
}
