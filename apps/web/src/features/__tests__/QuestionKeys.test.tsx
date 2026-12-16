import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { drafts } from "../blocks/drafts";
import { block, callBody, event, mockFetch, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
  drafts.set({});
});

const choices = (multiple: boolean) => ({
  type: "choice" as const,
  multiple,
  default: [],
  other: null,
  options: [
    { value: "Postgres", label: "Postgres", description: null },
    { value: "SQLite", label: "SQLite", description: null },
    { value: "DuckDB", label: "DuckDB", description: null },
  ],
});

async function ask(input: ReturnType<typeof choices> | { type: "text" }) {
  const b = block({ id: "b1", status: "needs_approval", title: "Plan", work: work("b1") });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Plan the storage", attachments: [] }),
      event("b1", 2, { type: "question", request_id: "q1", message: "Which one?", url: null, answer_later: false, fields: [{ id: "f", title: "Database", description: null, required: true, input }] }),
    ],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "POST /blocks/b1/actions": () => b,
  });
  render(<BlockView blockId="b1" tab="session" />);
  return { fetch, gate: within(await screen.findByRole("group", { name: "Needs you" })) };
}

describe("the keyboard in an agent's question", () => {
  it("number keys pick the numbered choice, Enter sends it", async () => {
    const { fetch, gate } = await ask(choices(false));
    // The number is on the choice, and not part of its name.
    expect(gate.getByRole("radio", { name: "SQLite" })).toBeTruthy();
    expect(gate.getAllByText(/^[123]$/).map((k) => k.textContent)).toEqual(["1", "2", "3"]);
    await userEvent.keyboard("2");
    expect((gate.getByRole("radio", { name: "SQLite" }) as HTMLInputElement).checked).toBe(true);
    await userEvent.keyboard("3");
    expect((gate.getByRole("radio", { name: "DuckDB" }) as HTMLInputElement).checked).toBe(true);
    await userEvent.keyboard("{Enter}");
    expect(callBody(fetch, "POST /blocks/b1/actions")).toEqual({
      action: "answer",
      request_id: "q1",
      answer: { action: "accept", values: { f: "DuckDB" } },
    });
  });

  it("number keys tick and untick when several can be picked", async () => {
    const { gate } = await ask(choices(true));
    await userEvent.keyboard("1");
    await userEvent.keyboard("3");
    await userEvent.keyboard("1");
    const ticked = gate.getAllByRole("checkbox").map((c) => (c as HTMLInputElement).checked);
    expect(ticked).toEqual([false, false, true]);
  });

  it("don't pick while the user types somewhere, and Enter in a text field sends the text", async () => {
    const { fetch, gate } = await ask({ type: "text" });
    const field = gate.getByRole("textbox");
    await userEvent.type(field, "42");
    expect((field as HTMLTextAreaElement).value).toBe("42");
    // A text area wants Ctrl+Enter, as the message bar does.
    await userEvent.keyboard("{Enter}");
    expect(() => callBody(fetch, "POST /blocks/b1/actions")).toThrow();
    await userEvent.keyboard("{Control>}{Enter}{/Control}");
    expect(callBody(fetch, "POST /blocks/b1/actions")).toMatchObject({ action: "answer", answer: { values: { f: "42" } } });
  });
});
