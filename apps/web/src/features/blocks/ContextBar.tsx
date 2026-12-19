// The chat's context bar, right of the Chat / Terminal tabs. Three groups, told apart by space, not by separators:
//   state    what the chat is, only when it is not at rest (an answered chat says nothing: the message bar is ready);
//   runs on  the node picker, then the chat's ports (a plug, then what listens) and its browser (a globe), icon-only;
//   changes  what the chat changed (+411 −12), what is not committed (amber), Commit.
// Details live in the hints and in the panels these open. On a phone the changes come before where it runs.
import type { Block, BlockDetail, BranchLane, Node, Project } from "../../bindings";
import { NEEDS_HUB } from "../../api/hub";
import { href } from "../../lib/router";
import { cx, IconButton } from "../../components/ui";
import { PrBadge, StatusDot, Uncommitted } from "../../components/status";
import { SyncNote } from "../../components/SyncNote";
import { IconGlobe } from "../../components/icons";
import { CommitButton } from "../commit/Commit";
import { Rounds } from "../tasks/Rounds";
import { taskState } from "../../lib/tasks";
import { MoveControls } from "./MoveControls";
import { ChatPorts } from "./ChatPorts";
import { browserLine } from "./browserView";

/** Text controls in the bar: 44px to hit on touch, like the icon buttons beside them. */
export const barItem = "inline-flex shrink-0 items-center pointer-coarse:min-h-11";
const quietLink = cx(barItem, "underline-offset-2 transition-colors hover:text-fg hover:underline");

export function ContextBar({
  detail,
  project,
  lane,
  node,
  browserOpen,
  onBrowser,
  hubOffline,
}: {
  detail: BlockDetail;
  project: Project | undefined;
  lane: BranchLane | undefined;
  node: Node | undefined;
  browserOpen: boolean;
  onBrowser: () => void;
  hubOffline: boolean;
}) {
  const b = detail.block;
  const atRest = b.status === "completed" && !b.task && !b.reviewer;
  const browser = detail.browser;
  return (
    <div
      data-testid="context-bar"
      className="scrollbar-none flex min-h-10 min-w-0 flex-1 items-center gap-x-6 overflow-x-auto overscroll-x-contain px-2 text-xs text-muted desk:flex-none desk:ml-auto"
    >
      {atRest ? null : (
        <div className="flex shrink-0 items-center gap-x-3" data-group="state">
          {b.status === "completed" ? null : <StatusDot status={b.status} showLabel />}
          {b.task ? (
            <span className="inline-flex shrink-0 items-center gap-2 text-fg">
              <Rounds task={b.task} />
              {b.task.state !== "needs_you" ? taskState(b.task) : null}
            </span>
          ) : null}
          {b.reviewer ? <span className="shrink-0">Turnout's reviewer</span> : null}
        </div>
      )}

      <div className="order-2 flex shrink-0 items-center gap-x-1" data-group="runs-on">
        <MoveControls block={b} node={node} />
        <ChatPorts block={b} ports={detail.ports} project={project} node={detail.lease?.holder_node_id ?? detail.workspace?.node_id ?? b.target_node_id} />
        {browser ? (
          <IconButton
            label={`Browser: ${browserLine(browser)}${hubOffline ? `. ${NEEDS_HUB}` : ""}`}
            disabled={hubOffline}
            aria-expanded={browserOpen}
            onClick={onBrowser}
            className={cx("text-faint", browserOpen && "bg-fg/[0.06] text-fg")}
          >
            <IconGlobe size={14} />
          </IconButton>
        ) : null}
      </div>

      <div className="order-1 flex shrink-0 items-center gap-x-4 desk:order-3" data-group="changes">
        {detail.pr ? <PrBadge pr={detail.pr} /> : null}
        <DiffStat block={b} />
        {/* The amber count and Commit read as one: "◌ 1 Commit". */}
        <span className="inline-flex shrink-0 items-center gap-x-2">
          <Uncommitted dirty={lane?.dirty} projectId={b.project_id} branch={b.branch} size="count" className={cx(barItem, "text-xs font-normal")} />
          <SyncNote projectId={b.project_id} branch={b.branch} size="short" className="shrink-0 text-xs" />
          <CommitButton project={project} lane={lane} className={barItem} />
        </span>
      </div>
    </div>
  );
}

/** What the chat changed, as numbers only ("+411 −12"); the file count is in the hint. Without changes: the way to the code. */
export function DiffStat({ block: b }: { block: Pick<Block, "project_id" | "branch" | "files_changed" | "lines_added" | "lines_deleted"> }) {
  if (b.files_changed <= 0) {
    return (
      <a href={href({ name: "code", projectId: b.project_id, branch: b.branch })} className={quietLink} title={`Browse the code on ${b.branch}`}>
        Code
      </a>
    );
  }
  const files = `${b.files_changed} file${b.files_changed === 1 ? "" : "s"}`;
  const words = `${files} changed, ${b.lines_added} line${b.lines_added === 1 ? "" : "s"} added, ${b.lines_deleted} removed`;
  const lines = b.lines_added > 0 || b.lines_deleted > 0;
  return (
    <a
      href={href({ name: "code", projectId: b.project_id, branch: b.branch, view: "changes" })}
      aria-label={`${words}. See the changes on ${b.branch}`}
      title={words}
      className={cx(quietLink, "gap-1.5 tabular-nums")}
    >
      {lines ? null : files}
      {b.lines_added > 0 ? <span className="text-ok">+{b.lines_added}</span> : null}
      {b.lines_deleted > 0 ? <span className="text-err">−{b.lines_deleted}</span> : null}
    </a>
  );
}
