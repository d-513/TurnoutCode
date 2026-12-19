import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { RenameHost, requestRename, titleProblem } from "../blocks/RenameChat";
import { markOffline, resetHubLink } from "../../api/hub";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { block, callBody, mockFetch, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  resetHubLink("online");
});
afterEach(() => {
  act(() => requestRename(null));
  cleanup();
});

function setup() {
  const b = block({ id: "b1", status: "running", title: "the login page keeps redirecting me to it…", work: work("b1") });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "PATCH /blocks/b1": (p) => ({ ...b, ...(p as object) }),
  });
  render(
    <>
      <RenameHost />
      <BlockView blockId="b1" tab="session" />
    </>,
  );
  return { fetch };
}

const openDialog = async () => {
  await userEvent.click(await screen.findByRole("button", { name: "Session actions" }));
  await userEvent.click(await screen.findByRole("menuitem", { name: /Rename chat/ }));
  return (await screen.findByRole("textbox", { name: "Chat name" })) as HTMLInputElement;
};

describe("renaming a chat", () => {
  it("judges a name", () => {
    expect(titleProblem("  ", "x")).toMatch(/needs a name/);
    expect(titleProblem("x", "x")).toMatch(/already/);
    expect(titleProblem("y".repeat(201), "x")).toMatch(/At most/);
    expect(titleProblem(" Fix login ", "x")).toBeNull();
  });

  it("Enter saves the trimmed name as the user's own", async () => {
    const { fetch } = setup();
    const input = await openDialog();
    expect(input.value).toBe("the login page keeps redirecting me to it…");
    await userEvent.clear(input);
    await userEvent.type(input, "  Fix login loop  {Enter}");
    await waitFor(() => expect(callBody(fetch, "PATCH /blocks/b1")).toEqual({ title: "Fix login loop" }));
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Chat name" })).toBeNull());
  });

  it("refuses an empty name, and Escape cancels without saving", async () => {
    const { fetch } = setup();
    const input = await openDialog();
    await userEvent.clear(input);
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
    await userEvent.type(input, "{Enter}");
    expect(fetch.mock.calls.some((c) => String(c[1]?.method) === "PATCH")).toBe(false);
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Chat name" })).toBeNull());
    expect(fetch.mock.calls.some((c) => String(c[1]?.method) === "PATCH")).toBe(false);
  });

  it("needs the Hub", async () => {
    setup();
    await userEvent.click(await screen.findByRole("button", { name: "Session actions" }));
    act(() => markOffline());
    const item = (await screen.findByRole("menuitem", { name: /Rename chat/ })) as HTMLButtonElement;
    expect(item.disabled).toBe(true);
  });
});
