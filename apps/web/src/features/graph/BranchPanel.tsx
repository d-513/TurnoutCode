// Every branch of the project, in one searchable list: the ones on the timeline, and the many that are
// only a mark there.
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { BranchGraph, BranchLane, Project } from "../../bindings";
import { isArchived, isDeleted, isMerged, lastActivity, reconciling } from "../../lib/graph";
import { relativeTime } from "../../lib/format";
import { Button, cx, IconButton, Menu, Segmented } from "../../components/ui";
import { SearchInput } from "../../components/form";
import { AheadBehind } from "../../components/status";
import { CommitWidget } from "../commit/Commit";
import { SyncNote } from "../../components/SyncNote";
import { IconX } from "../../components/icons";
import { VirtualRows } from "../code/parts";
import { onlyOnOrigin, type BranchActions } from "./branchActions";
import { BranchName } from "../../components/BranchName";

const ROW = 58;
type Filter = "all" | "here" | "origin" | "dirty" | "archived";

/** What the panel is limited to when opened from a mark: those branches, and when they were last touched. */
export interface PanelScope {
  branches: string[];
  label: string;
}

export function filterBranches(lanes: BranchLane[], o: { query: string; filter: Filter; scope?: PanelScope | null; defaultBranch: string }): BranchLane[] {
  const words = o.query.toLowerCase().split(/\s+/).filter(Boolean);
  const scope = o.scope ? new Set(o.scope.branches) : null;
  return lanes
    .filter((l) => {
      if (scope && !scope.has(l.branch)) return false;
      // Archived branches have a list of their own.
      if (!scope && (o.filter === "archived") !== isArchived(l)) return false;
      if (o.filter === "here" && onlyOnOrigin(l)) return false;
      if (o.filter === "origin" && !onlyOnOrigin(l)) return false;
      if (o.filter === "dirty" && !l.dirty?.files) return false;
      const text = `${l.branch} ${l.tip?.subject ?? ""} ${l.tip?.author ?? ""}`.toLowerCase();
      return words.every((w) => text.includes(w));
    })
    .map((l) => ({ l, t: lastActivity(l) }))
    .sort((a, b) => Number(b.l.branch === o.defaultBranch) - Number(a.l.branch === o.defaultBranch) || b.t - a.t || a.l.branch.localeCompare(b.l.branch))
    .map((x) => x.l);
}

export function BranchPanel({
  project,
  graph,
  actions,
  scope,
  selected,
  onScope,
  onShow,
  onClose,
}: {
  project: Project;
  graph: BranchGraph;
  actions: BranchActions;
  scope: PanelScope | null;
  selected: string | null;
  onScope: (s: PanelScope | null) => void;
  onShow: (branch: string) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [cursor, setCursor] = useState(-1);
  const list = useRef<HTMLDivElement>(null);
  const lanes = useMemo(() => filterBranches(graph.lanes, { query, filter, scope, defaultBranch: project.default_branch }), [graph.lanes, query, filter, scope, project.default_branch]);
  const dirty = graph.lanes.filter((l) => l.dirty?.files).length;
  const archived = graph.lanes.filter(isArchived).length;
  const remote = graph.lanes.filter(onlyOnOrigin).length;

  useEffect(() => setCursor(-1), [query, filter, scope]);
  // The row may not be in the DOM until the list has scrolled to it.
  useEffect(() => {
    if (cursor < 0) return;
    const f = requestAnimationFrame(() => list.current?.querySelector<HTMLElement>(`[data-row="${cursor}"]`)?.focus());
    return () => cancelAnimationFrame(f);
  }, [cursor]);

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented) {
      e.stopPropagation();
      onClose();
      return;
    }
    if ((e.key !== "ArrowDown" && e.key !== "ArrowUp") || !lanes.length) return;
    if ((e.target as Element).closest("[role=tablist]")) return;
    e.preventDefault();
    setCursor((c) => Math.max(0, Math.min(lanes.length - 1, c + (e.key === "ArrowDown" ? 1 : -1))));
  };

  return (
    <section aria-label="All branches" onKeyDown={onKey} className="flex h-full min-h-0 flex-col bg-pane">
      <header className="flex shrink-0 items-center gap-2 px-3.5 pt-3 pb-2">
        <h2 className="min-w-0 flex-1 truncate pl-1 text-sm font-medium text-fg">
          Branches <span className="ml-1 font-normal text-faint tabular-nums">{graph.lanes.length - archived}</span>
        </h2>
        <Button size="sm" variant="ghost" title="Delete branches, or only their folders to free disk space" onClick={() => actions.cleanUp("folders")}>
          Clean up
        </Button>
        <Button size="sm" onClick={() => actions.create()}>
          New branch
        </Button>
        <IconButton label="Close branches" tooltip={false} onClick={onClose}>
          <IconX size={14} />
        </IconButton>
      </header>
      <div className="flex shrink-0 flex-col gap-2 border-b border-line-soft px-3.5 pb-3">
        <SearchInput aria-label="Search branches" placeholder="Name, commit or author" value={query} onValue={setQuery} />
        {scope ? (
          <div className="flex items-center gap-2 pl-1 text-xs text-muted">
            <span className="min-w-0 flex-1 truncate">{scope.label}</span>
            <button type="button" onClick={() => onScope(null)} className="rounded text-fg underline underline-offset-2">
              Show all
            </button>
          </div>
        ) : remote || dirty || archived ? (
          <Segmented<Filter>
            label="Which branches"
            value={filter}
            onChange={setFilter}
            className="self-start"
            options={[
              { value: "all", label: "All" },
              ...(remote ? [{ value: "here" as const, label: "Here" }, { value: "origin" as const, label: "Only on origin" }] : []),
              ...(dirty ? [{ value: "dirty" as const, label: `Uncommitted ${dirty}` }] : []),
              ...(archived ? [{ value: "archived" as const, label: `Archived ${archived}` }] : []),
            ]}
          />
        ) : null}
      </div>
      {lanes.length ? (
        <div ref={list} className="min-h-0 flex-1">
          <VirtualRows
            count={lanes.length}
            rowHeight={ROW}
            reveal={cursor}
            className="h-full"
            role="list"
            aria-label="Branches"
            render={(i, style) => (
              <Row
                key={lanes[i].branch}
                index={i}
                total={lanes.length}
                style={style}
                project={project}
                lane={lanes[i]}
                actions={actions}
                selected={lanes[i].branch === selected}
                onShow={() => onShow(lanes[i].branch)}
              />
            )}
          />
        </div>
      ) : (
        <p className="px-4 py-6 text-sm text-muted">
          {query ? `No branch matches “${query}”.` : filter === "archived" ? "Nothing is archived." : "No branches here."}{" "}
          {query || filter !== "all" ? (
            <button
              type="button"
              className="rounded text-fg underline underline-offset-2"
              onClick={() => {
                setQuery("");
                setFilter("all");
              }}
            >
              Show all
            </button>
          ) : null}
        </p>
      )}
    </section>
  );
}

function Row({
  index,
  total,
  style,
  project,
  lane: l,
  actions,
  selected,
  onShow,
}: {
  index: number;
  total: number;
  style: React.CSSProperties;
  project: Project;
  lane: BranchLane;
  actions: BranchActions;
  selected: boolean;
  onShow: () => void;
}) {
  const deleted = isDeleted(l);
  const gone = deleted || onlyOnOrigin(l);
  const where = deleted ? "Deleted" : !project.origin_url ? null : onlyOnOrigin(l) ? "Only on origin" : l.on_origin === false ? "Not on origin" : null;
  const merging = reconciling(l);
  return (
    <div
      role="listitem"
      aria-posinset={index + 1}
      aria-setsize={total}
      style={{ ...style, left: 6, right: 6, top: Number(style.top) + 2, height: ROW - 4 }}
      className={cx("group flex items-center gap-1 rounded-lg pr-2 pl-2.5", selected ? "bg-fg/[0.08]" : "hover:bg-fg/[0.045]")}
    >
      <div className="relative min-w-0 flex-1">
        <button type="button" data-row={index} onClick={onShow} aria-label={`Show ${l.branch} on the timeline`} className="absolute inset-0 rounded-lg" />
        <div className="pointer-events-none relative px-1 py-1.5">
          <div className="flex min-w-0 items-center gap-2">
            <BranchName name={l.branch} size={13} iconClassName={gone ? "text-ghost" : "text-faint"} className={cx("gap-2 text-xs", gone ? "text-muted" : "text-fg")} />
            <CommitWidget project={project} lane={l} dirty={l.dirty} projectId={project.id} branch={l.branch} size="count" className="pointer-events-auto" />
            <SyncNote projectId={project.id} branch={l.branch} size="short" className="shrink-0 text-2xs" />
            <AheadBehind ahead={l.ahead_origin} behind={l.behind_origin} className="shrink-0" />
            <span className="ml-auto shrink-0 text-2xs text-faint tabular-nums">{relativeTime(lastActivity(l))}</span>
          </div>
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5 pl-5 text-2xs text-faint">
            {merging ? <span className={cx("shrink-0", merging.needsYou ? "text-warn" : "text-muted")}>{merging.needsYou ? "Merge needs you" : "Reconciling"}</span> : isArchived(l) ? <span className="shrink-0 text-muted">Archived</span> : isMerged(l) ? <span className="shrink-0 text-muted">Merged{l.merged_into ? ` into ${l.merged_into.base}` : ""}</span> : where ? <span className="shrink-0 text-muted">{where}</span> : null}
            <span className="min-w-0 truncate">{l.tip?.subject || (l.blocks.length ? `${l.blocks.length} chat${l.blocks.length === 1 ? "" : "s"}` : "No commits yet")}</span>
          </div>
        </div>
      </div>
      <Menu label={`Actions for ${l.branch}`} size="sm" items={actions.items(l, { onShow })} />
    </div>
  );
}
