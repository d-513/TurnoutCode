import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { BranchUsage, DeleteBranchesRequest } from "../../bindings";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { graph, lane, mockFetch, project } from "../../test/fixtures";
import { CleanUpDialog } from "../graph/CleanUpDialog";
import { formatBytes, losses, offered, sizeText, suggested } from "../graph/cleanup";

const DAY = 86_400_000;
const folder = (bytes: number | null, o = {}) => ({ node_id: "n1", node_name: "pc", node_online: true, path: "/code/x", bytes, stashes: [] as string[], ...o });
const usage = (branch: string, o: Partial<BranchUsage> = {}): BranchUsage => ({
  branch,
  folders: [folder(2e9)],
  own_commits: 0,
  uncommitted_files: 0,
  chats: 1,
  merged_into: null,
  on_origin: false,
  last_activity_at: Date.now() - DAY,
  blocked: null,
  ...o,
});

const all = [
  usage("main", { folders: [folder(5e9)], blocked: "it is the default branch" }),
  usage("feat/merged", { merged_into: "main", folders: [folder(3e9)] }),
  usage("feat/own", { own_commits: 2, uncommitted_files: 1, last_activity_at: Date.now() - 30 * DAY, on_origin: true }),
  usage("feat/busy", { blocked: "\"Fix it\" is working on it", folders: [folder(9e9)] }),
  usage("origin/only", { folders: [], on_origin: true }),
];
const here = new Set(["main", "feat/merged", "feat/own", "feat/busy"]);
const lanes = all.map((u) => lane({ branch: u.branch, on_hub: here.has(u.branch), on_origin: u.on_origin }));

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

describe("what can go", () => {
  it("offers the largest first, what is in use last, and only what Turnout has", () => {
    expect(offered(all, { what: "folders", defaultBranch: "main", here }).map((u) => [u.branch, !!u.blocked])).toEqual([
      ["main", false], // it stays, its folders needn't
      ["feat/merged", false],
      ["feat/own", false],
      ["feat/busy", true],
    ]);
    expect(offered(all, { what: "branch", defaultBranch: "main", here }).map((u) => u.branch)).toEqual(["feat/merged", "feat/own", "feat/busy"]);
  });

  it("knows what would be lost and what is safe to suggest", () => {
    const own = all[2];
    expect(losses(own, { what: "folders", origin: false })).toEqual([]);
    expect(losses(own, { what: "branch", origin: false })).toEqual(["2 commits that no other branch has", "1 uncommitted file"]);
    expect(losses(own, { what: "branch", origin: true })).toHaveLength(3);
    const now = Date.now();
    expect(all.filter((u) => suggested(u, "branch", now)).map((u) => u.branch)).toEqual(["feat/merged"]);
    expect(all.filter((u) => suggested(u, "folders", now)).map((u) => u.branch)).toEqual(["feat/merged", "feat/own"]);
  });

  it("writes sizes, also when not everything is known", () => {
    expect([999, 1500, 12_345_678, 3.21e9, 4.5e11].map(formatBytes)).toEqual(["999 B", "2 kB", "12.3 MB", "3.2 GB", "450 GB"]);
    expect(sizeText([usage("a", { folders: [folder(1e9), folder(null, { node_online: false })] })])).toBe("at least 1.0 GB");
    expect(sizeText([usage("a", { folders: [folder(null)] })])).toBe("size unknown");
  });
});

function open(o: { branch?: string; what: "folders" | "branch"; refuse?: (r: DeleteBranchesRequest) => { branch: string; reason: string; can_force: boolean }[] }) {
  const asked: DeleteBranchesRequest[] = [];
  const onClose = vi.fn();
  const list = { current: all };
  mockFetch({
    "GET /projects/p1/branches/usage": () => list.current,
    "GET /projects/p1/graph": () => graph([lane()]),
    "POST /projects/p1/branches/delete": (b) => {
      const req = b as DeleteBranchesRequest;
      asked.push(req);
      const refused = o.refuse?.(req) ?? [];
      return { deleted: req.branches.filter((x) => !refused.some((r) => r.branch === x)).map((branch) => ({ branch, freed_bytes: 1e9, note: null })), refused };
    },
  });
  render(<CleanUpDialog project={project()} lanes={lanes} branch={o.branch} what={o.what} onClose={onClose} />);
  return { asked, onClose, list };
}

describe("CleanUpDialog", () => {
  it("frees the folders of what is suggested, without touching a branch", async () => {
    const { asked } = open({ what: "folders" });
    await userEvent.click(await screen.findByRole("button", { name: "Select merged and quiet ones, 5.0 GB" }));
    expect(screen.getByText("2 branches, 5.0 GB")).toBeTruthy();
    expect((screen.getByRole("checkbox", { name: "feat/busy" }) as HTMLInputElement).disabled).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Free 5.0 GB" }));
    expect(await screen.findByText("2.0 GB freed")).toBeTruthy();
    expect(asked).toEqual([{ branches: ["feat/merged", "feat/own"], what: "folders", origin: false, chats: false, force: false }]);
  });

  it("deletes many: shows what would be lost, needs a yes for it, and forces only that", async () => {
    const { asked } = open({ what: "folders" });
    await userEvent.click(await screen.findByRole("button", { name: /^Select merged/ }));
    await userEvent.click(screen.getByRole("tab", { name: "Delete branches" }));
    // What was picked because its folder can go isn't picked to be deleted.
    expect(screen.getByText("Nothing selected")).toBeTruthy();
    await userEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
    await userEvent.click(screen.getByRole("button", { name: "Check what would be lost" }));
    expect(asked).toEqual([]);
    expect(screen.getByText("2 commits that no other branch has, 1 uncommitted file")).toBeTruthy();
    const go = screen.getByRole("button", { name: "Delete 2 branches" }) as HTMLButtonElement;
    expect(go.disabled).toBe(true);
    await userEvent.click(screen.getByRole("checkbox", { name: /although this work is lost/ }));
    await userEvent.click(go);
    expect(await screen.findByText("2 branches deleted")).toBeTruthy();
    expect(asked.map((r) => [r.branches, r.force])).toEqual([
      [["feat/merged"], false],
      [["feat/own"], true],
    ]);
  });

  it("deletes one, also on origin and with its chats", async () => {
    const { asked } = open({ what: "branch", branch: "feat/own" });
    const alert = await screen.findByRole("alert");
    expect(within(alert).getAllByRole("listitem")).toHaveLength(2);
    await userEvent.click(screen.getByRole("checkbox", { name: /Also on origin/ }));
    expect(within(screen.getByRole("alert")).getAllByRole("listitem")).toHaveLength(3);
    await userEvent.click(screen.getByRole("checkbox", { name: /Also its chat/ }));
    expect((screen.getByRole("button", { name: "Delete branch" }) as HTMLButtonElement).disabled).toBe(true);
    await userEvent.click(screen.getByRole("checkbox", { name: /Delete it although/ }));
    await userEvent.click(screen.getByRole("button", { name: "Delete branch" }));
    await waitFor(() => expect(asked).toEqual([{ branches: ["feat/own"], what: "branch", origin: true, chats: true, force: true }]));
  });

  it("says why something was kept, and deletes it only after another yes", async () => {
    const { asked } = open({
      what: "folders",
      branch: "feat/merged",
      refuse: (r) => (r.force ? [] : [{ branch: "feat/merged", reason: "the folder on pc has .env.local, which git ignores. It would be lost", can_force: true }]),
    });
    await userEvent.click(await screen.findByRole("button", { name: "Free 3.0 GB" }));
    expect(await screen.findByText(/^the folder on pc has/)).toBeTruthy();
    expect(screen.getByRole("dialog", { name: "Nothing was deleted" })).toBeTruthy();
    const anyway = screen.getByRole("button", { name: "Delete it anyway" }) as HTMLButtonElement;
    expect(anyway.disabled).toBe(true);
    await userEvent.click(screen.getByRole("checkbox"));
    await userEvent.click(anyway);
    expect(await screen.findByText("1.0 GB freed")).toBeTruthy();
    expect(asked.map((r) => r.force)).toEqual([false, true]);
  });

  it("explains what stands in the way", async () => {
    open({ what: "branch", branch: "feat/busy" });
    expect(await screen.findByText('Not now: "Fix it" is working on it')).toBeTruthy();
    expect((screen.getByRole("button", { name: "Delete branch" }) as HTMLButtonElement).disabled).toBe(true);
  });
});
