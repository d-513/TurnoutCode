import { describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ACCESS, RunSettings, runSummary } from "./RunSettings";

const ACCESS_NEW = [{ value: "", label: "Default", hint: "Decided by the Hub." }, ...ACCESS];

describe("runSummary", () => {
  it("names the agent, then only what differs from the usual", () => {
    expect(runSummary({ harness: "claude_code", accessOptions: ACCESS_NEW, access: "" })).toEqual({ agent: "Claude Code", facts: "" });
    expect(runSummary({ harness: "codex", model: "GPT-5.4", effort: "xhigh", access: "bypass", accessOptions: ACCESS_NEW, node: "box" })).toEqual({
      agent: "Codex",
      facts: "GPT-5.4, Extra high, Full access, box",
    });
    expect(runSummary({ harness: "codex", access: "auto", usualAccess: "auto", accessOptions: ACCESS })).toEqual({ agent: "Codex", facts: "" });
  });
});

function setup(patch: Partial<Parameters<typeof RunSettings>[0]> = {}) {
  const on = { onHarness: vi.fn(), onModel: vi.fn(), onEffort: vi.fn(), onAccess: vi.fn(), onNode: vi.fn() };
  render(
    <RunSettings
      harness="claude_code"
      onHarness={on.onHarness}
      model={null}
      onModel={on.onModel}
      models={[
        { id: "claude-sonnet-4-6", name: "Sonnet 4.6", description: "Balanced" },
        { id: "claude-opus-4-6", name: "Opus 4.6", description: "Most capable" },
      ]}
      effort="high"
      onEffort={on.onEffort}
      access=""
      accessOptions={ACCESS_NEW}
      onAccess={on.onAccess}
      node={{ value: "a", options: [{ value: "a", label: "alpha" }, { value: "b", label: "beta" }], onChange: on.onNode }}
      {...patch}
    />,
  );
  return on;
}

describe("RunSettings", () => {
  it("keeps effort directly in the bar beside the agent, never offers Default effort, and never duplicates it inside the panel", async () => {
    const on = setup({ effort: "high" });
    expect(screen.getByRole("button", { name: "Effort: High" }).parentElement!.className).not.toContain("hidden");
    await userEvent.click(screen.getByRole("button", { name: "Effort: High" }));
    expect(screen.queryByRole("option", { name: /default/i })).toBeNull();
    await userEvent.click(screen.getByRole("option", { name: "Max" }));
    expect(on.onEffort).toHaveBeenCalledWith("max");
    // The agent's button doesn't say the effort again.
    const agent = screen.getByRole("button", { name: /^Agent and how it works/ });
    expect(agent.textContent).not.toContain("High");
    // And Effort is not duplicated inside the panel.
    await userEvent.click(agent);
    const panel = screen.getByRole("dialog", { name: "Agent and how it works" });
    expect(within(panel).queryByRole("radiogroup", { name: "Effort" })).toBeNull();
  });

  it("has no effort picker for an agent without effort steps", () => {
    setup({ harness: "qwen" });
    expect(screen.queryByRole("button", { name: /^Effort:/ })).toBeNull();
  });

  it("switches agent, model and access while keeping the panel open, and never offers a Default model", async () => {
    const on = setup({
      models: [
        { id: "default", name: "Default (Opus)", description: "Synthetic default" },
        { id: "claude-sonnet-4-6", name: "Sonnet 4.6", description: "Balanced" },
        { id: "claude-opus-4-6", name: "Opus 4.6", description: "Most capable" },
      ],
    });
    await userEvent.click(screen.getByRole("button", { name: "Agent and how it works: Claude Code" }));
    // Opening the panel with no concrete model yet auto-selects the first real model.
    expect(on.onModel).toHaveBeenCalledWith("claude-sonnet-4-6");
    const panel = screen.getByRole("dialog", { name: "Agent and how it works" });
    await userEvent.click(within(panel).getByRole("button", { name: /^Model:/ }));
    expect(screen.queryByRole("option", { name: /^Default/i })).toBeNull();
    await userEvent.click(screen.getByRole("option", { name: /Opus 4\.6/ }));
    expect(on.onModel).toHaveBeenCalledWith("claude-opus-4-6");
    await userEvent.click(within(within(panel).getByRole("radiogroup", { name: "Access" })).getByRole("radio", { name: "Ask first" }));
    expect(on.onAccess).toHaveBeenCalledWith("ask");
    await userEvent.click(within(within(panel).getByRole("radiogroup", { name: "Agent" })).getByRole("radio", { name: "Codex" }));
    expect(on.onHarness).toHaveBeenCalledWith("codex");
    expect(screen.getByRole("dialog", { name: "Agent and how it works" })).toBeTruthy();
  });

  it("auto-selects the first concrete model eagerly when creating a chat", () => {
    const on = setup({
      autoSelectModel: true,
      models: [
        { id: "default", name: "Default", description: null },
        { id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", description: null },
      ],
    });
    expect(on.onModel).toHaveBeenCalledWith("gemini-2.5-pro");
  });

  it("prompts explicit selection and lets the user type a custom model id when not listed (rejecting default)", async () => {
    const on = setup({ models: [] });
    await userEvent.click(screen.getByRole("button", { name: /^Agent and how it works/ }));
    const modelBtn = screen.getByRole("button", { name: "Model: not set" });
    expect(modelBtn.textContent).toContain("Select a model");
    await userEvent.click(modelBtn);
    expect(screen.getByText("Type a model name")).toBeTruthy();
    expect(screen.queryByText(/create a branch/i)).toBeNull();
    expect(screen.queryByRole("option", { name: /^Default/i })).toBeNull();
    await userEvent.keyboard("default");
    expect(screen.queryByRole("option", { name: /Use default/i })).toBeNull();
    await userEvent.clear(screen.getByRole("combobox"));
    await userEvent.keyboard("gpt-5.4");
    await userEvent.click(screen.getByRole("option", { name: /Use gpt-5\.4/ }));
    expect(on.onModel).toHaveBeenCalledWith("gpt-5.4");
  });

  it("a list opened from the panel is part of it: choosing there does not close it, Escape closes the list first", async () => {
    const on = setup();
    await userEvent.click(screen.getByRole("button", { name: /^Agent and how it works/ }));
    await userEvent.click(screen.getByRole("button", { name: "Node: alpha" }));
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("listbox", { name: "Node" })).toBeNull();
    expect(screen.getByRole("dialog", { name: "Agent and how it works" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Node: alpha" }));
    await userEvent.click(screen.getByRole("option", { name: "beta" }));
    expect(on.onNode).toHaveBeenCalledWith("b");
    expect(screen.getByRole("dialog", { name: "Agent and how it works" })).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("explains an agent that cannot be used and shows the access in words", async () => {
    setup({ agentNote: (h) => (h === "claude_code" ? "Not installed on any online node." : undefined), access: "bypass" });
    await userEvent.click(screen.getByRole("button", { name: /^Agent and how it works/ }));
    expect(screen.getByText("Not installed on any online node.")).toBeTruthy();
    expect(screen.getByText("Never asks.")).toBeTruthy();
  });

  it("has no node section where the chat already runs", async () => {
    setup({ node: undefined });
    await userEvent.click(screen.getByRole("button", { name: /^Agent and how it works/ }));
    expect(screen.queryByRole("button", { name: /^Node: / })).toBeNull();
  });
});
