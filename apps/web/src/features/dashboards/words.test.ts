import { describe, expect, it } from "vitest";
import { dashboard } from "../../test/fixtures";
import { asksFirst, runsWords, shownDashboard, titleOf } from "./words";

describe("dashboards in words", () => {
  it("asks first only when it may then start chats or more", () => {
    expect(asksFirst("own_data", "read_project")).toBe(false);
    expect(asksFirst("read_project", "start_chats")).toBe(true);
    expect(asksFirst("start_chats", "everything")).toBe(true);
    expect(asksFirst("everything", "start_chats")).toBe(false);
    expect(asksFirst("everything", "own_data")).toBe(false);
  });

  it("shows the one asked for, else the last one, else the newest", () => {
    const all = [dashboard({ name: "a", updated_at: 1 }), dashboard({ name: "b", updated_at: 3 }), dashboard({ name: "c", updated_at: 2 })];
    expect(shownDashboard(all, "a", "c")?.name).toBe("a");
    expect(shownDashboard(all, "gone", "c")).toBeNull();
    expect(shownDashboard(all, undefined, "c")?.name).toBe("c");
    expect(shownDashboard(all, undefined, "gone")?.name).toBe("b");
    expect(shownDashboard([], undefined, "c")).toBeNull();
  });

  it("says when the backend runs", () => {
    expect(runsWords(dashboard())).toBe("Runs when the page or a chat calls it.");
    expect(runsWords(dashboard({ timers: { refresh: "5m", tidy: "1d" }, events: ["chat_finished", "branch_merged"] }))).toBe(
      "Runs when the page or a chat calls it, every 5m, every 1d and when a chat finishes or a branch is merged.",
    );
  });

  it("has a name even when its file has none", () => expect(titleOf({ name: "fan-out", title: " " })).toBe("fan-out"));
});
