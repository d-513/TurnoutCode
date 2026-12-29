import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UsageResponse } from "../../bindings";
import { api } from "../../api/client";
import { markOffline, markOnline } from "../../api/hub";
import { href, parseRoute } from "../../lib/router";
import { Layout } from "../../components/Layout";
import { appStore } from "../../store/app";
import { initialState } from "../../store/reducer";
import {
  barTone,
  formatCredits,
  formatReset,
  formatWindowCounts,
  groupWindows,
  partitionUsage,
  remainingPercent,
} from "./format";
import { UsageView } from "./UsageView";

const NOW = 1_780_000_000_000;

const sampleUsage: UsageResponse = {
  online_nodes: 2,
  fetched_at: NOW - 15_000,
  cached: false,
  harnesses: [
    {
      harness: "claude_code",
      status: "ok",
      installed: true,
      node_id: "01900000-0000-7000-8000-000000000010",
      node_name: "workstation",
      plan: "Claude Max (5x)",
      account: null,
      windows: [
        {
          label: "5-hour session",
          group: null,
          used_percent: 35,
          used: null,
          limit: null,
          unit: null,
          unlimited: false,
          resets_at: NOW + 90 * 60 * 1000,
          detail: null,
        },
        {
          label: "Weekly (all models)",
          group: null,
          used_percent: 84.5,
          used: null,
          limit: null,
          unit: null,
          unlimited: false,
          resets_at: NOW + 4 * 24 * 3600 * 1000,
          detail: null,
        },
      ],
      credits: {
        enabled: true,
        unlimited: false,
        used: 12.5,
        limit: 50,
        balance: null,
        currency: "USD",
        note: null,
      },
      local_stats: null,
      extra: [],
      error: null,
      fetched_at: NOW - 15_000,
    },
    {
      harness: "antigravity",
      status: "ok",
      installed: true,
      node_id: "01900000-0000-7000-8000-000000000011",
      node_name: "laptop",
      plan: null,
      account: null,
      windows: [
        {
          label: "Weekly",
          group: "Gemini Models",
          used_percent: 28,
          used: null,
          limit: null,
          unit: null,
          unlimited: false,
          resets_at: NOW + 5 * 24 * 3600 * 1000,
          detail: "Gemini Neon, Gemini Carbon",
        },
      ],
      credits: null,
      local_stats: null,
      extra: [],
      error: null,
      fetched_at: NOW - 15_000,
    },
    {
      harness: "opencode",
      status: "ok",
      installed: true,
      node_id: "01900000-0000-7000-8000-000000000010",
      node_name: "workstation",
      plan: "Local stats (7 days)",
      account: null,
      windows: [],
      credits: null,
      local_stats: {
        period: "Last 7 days",
        sessions: 9,
        prompts: 34,
        input_tokens: 145_000,
        output_tokens: 42_000,
        cache_read_tokens: 80_000,
        cost_usd: 1.85,
      },
      extra: [{ label: "Connected providers", value: "anthropic, openai" }],
      error: null,
      fetched_at: NOW - 15_000,
    },
    {
      harness: "codex",
      status: "not_signed_in",
      installed: true,
      node_id: "01900000-0000-7000-8000-000000000010",
      node_name: "workstation",
      plan: null,
      account: null,
      windows: [],
      credits: null,
      local_stats: null,
      extra: [],
      error: "Codex is installed but not signed in on this node.",
      fetched_at: NOW - 15_000,
    },
    {
      harness: "grok",
      status: "unsupported",
      installed: true,
      node_id: "01900000-0000-7000-8000-000000000010",
      node_name: "workstation",
      plan: "xAI API",
      account: null,
      windows: [],
      credits: null,
      local_stats: null,
      extra: [],
      error: "Grok Build does not expose a client-side quota endpoint.",
      fetched_at: NOW - 15_000,
    },
    {
      harness: "kimi",
      status: "not_installed",
      installed: false,
      node_id: null,
      node_name: null,
      plan: null,
      account: null,
      windows: [],
      credits: null,
      local_stats: null,
      extra: [],
      error: null,
      fetched_at: NOW - 15_000,
    },
  ],
};

describe("usage formatting helpers", () => {
  it("formats reset countdowns and tones cleanly", () => {
    expect(formatReset(NOW + 30_000, NOW)).toBe("resets soon");
    expect(formatReset(NOW + 12 * 60_000, NOW)).toBe("resets in 12m");
    expect(formatReset(NOW + 90 * 60_000, NOW)).toBe("resets in 1h 30m");
    expect(formatReset(NOW + (2 * 24 + 5) * 3600_000, NOW)).toBe("resets in 2d 5h");
    expect(formatReset(null, NOW)).toBeNull();

    expect(remainingPercent(0)).toBe(100);
    expect(remainingPercent(35)).toBe(65);
    expect(remainingPercent(84.5)).toBe(15.5);
    expect(remainingPercent(100)).toBe(0);
    expect(remainingPercent(null)).toBeNull();

    expect(barTone(80)).toBe("ink");
    expect(barTone(20)).toBe("warn");
    expect(barTone(5)).toBe("err");
    expect(barTone(0)).toBe("err");

    expect(
      formatWindowCounts({
        label: "Premium requests",
        group: null,
        used_percent: 5.3,
        used: 80,
        limit: 1500,
        unit: "requests",
        unlimited: false,
        resets_at: null,
        detail: null,
      }),
    ).toBe("1,420 / 1,500 requests");
  });

  it("formats credits, groups windows, and partitions statuses", () => {
    expect(
      formatCredits({
        enabled: true,
        unlimited: false,
        used: 12.5,
        limit: 50,
        balance: null,
        currency: "USD",
        note: null,
      }),
    ).toBe("$12.50 of $50.00");

    const grouped = groupWindows(sampleUsage.harnesses[1].windows);
    expect(grouped).toHaveLength(1);
    expect(grouped[0].group).toBe("Gemini Models");
    expect(grouped[0].detail).toBe("Gemini Neon, Gemini Carbon");

    const parts = partitionUsage(sampleUsage.harnesses);
    expect(parts.active.map((h) => h.harness)).toEqual(["claude_code", "antigravity", "opencode"]);
    expect(parts.otherInstalled.map((h) => h.harness)).toEqual(["codex", "grok"]);
    expect(parts.notInstalled.map((h) => h.harness)).toEqual(["kimi"]);
  });
});

describe("UsageView", () => {
  beforeEach(() => {
    markOnline();
    appStore.set(() => ({
      ...initialState(),
      projects: [],
      nodes: [],
      currentUser: {
        id: "01900000-0000-7000-8000-000000000099",
        username: "szsob",
        display_name: "Szabolcs",
        email: null,
        role: "admin",
        disabled: false,
        has_password: true,
        oidc_providers: [],
        created_at: 1,
        updated_at: 1,
      },
    }));
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    markOnline();
  });

  it("renders active windows, grouped quotas, local stats, other installed harnesses, and refreshes", async () => {
    const spy = vi.spyOn(api, "getUsage").mockResolvedValue(sampleUsage);

    render(<UsageView />);

    await waitFor(() => expect(screen.getByText("Claude Code")).toBeTruthy());
    expect(screen.getByText("Claude Max (5x)")).toBeTruthy();
    expect(screen.getByText("5-hour session")).toBeTruthy();
    expect(screen.getByText("65% remaining")).toBeTruthy();
    expect(screen.getByText("15.5% remaining")).toBeTruthy();
    const sessionBar = screen.getByRole("progressbar", { name: "5-hour session" });
    expect(sessionBar.getAttribute("aria-valuenow")).toBe("65");
    expect((sessionBar.firstElementChild as HTMLElement).style.width).toBe("65%");
    const weeklyBar = screen.getByRole("progressbar", { name: "Weekly (all models)" });
    expect(weeklyBar.getAttribute("aria-valuenow")).toBe("16");
    expect((weeklyBar.firstElementChild as HTMLElement).style.width).toBe("15.5%");
    expect(screen.getByText("$12.50 of $50.00")).toBeTruthy();

    expect(screen.getByText("Antigravity")).toBeTruthy();
    expect(screen.getByText("Gemini Models")).toBeTruthy();
    expect(screen.getByText("laptop")).toBeTruthy();

    expect(screen.getByText("OpenCode")).toBeTruthy();
    expect(screen.getByText("$1.85")).toBeTruthy();
    expect(screen.getByText("145.0k / 42.0k")).toBeTruthy();

    expect(screen.getByText("Codex")).toBeTruthy();
    expect(screen.getByText("Not signed in")).toBeTruthy();
    expect(screen.getByText("No quota API")).toBeTruthy();
    expect(screen.getByText(/Not installed on any online node:.*Kimi Code/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith(true));
  });

  it("shows empty state when no nodes are online", async () => {
    vi.spyOn(api, "getUsage").mockResolvedValue({
      online_nodes: 0,
      fetched_at: NOW,
      cached: false,
      harnesses: [
        {
          harness: "claude_code",
          status: "not_installed",
          installed: false,
          node_id: null,
          node_name: null,
          plan: null,
          account: null,
          windows: [],
          credits: null,
          local_stats: null,
          extra: [],
          error: null,
          fetched_at: NOW,
        },
      ],
    });

    render(<UsageView />);
    await waitFor(() => expect(screen.getByText("No online nodes")).toBeTruthy());
  });

  it("disables Refresh when offline while showing cached snapshot and reloads when Hub returns", async () => {
    markOffline();
    const spy = vi
      .spyOn(api, "getUsage")
      .mockResolvedValueOnce({ ...sampleUsage, cached: true })
      .mockResolvedValueOnce({ ...sampleUsage, cached: false });

    render(<UsageView />);
    await waitFor(() => expect(screen.getByText("Claude Code")).toBeTruthy());
    const btn = screen.getByRole("button", { name: "Refresh" }) as HTMLButtonElement;
    expect(btn.disabled).toBe(true);

    markOnline();
    await waitFor(() => expect(spy).toHaveBeenCalledTimes(2));
    expect(btn.disabled).toBe(false);
  });

  it("places the Usage navigation entry next to the user in Layout and routes #/usage", () => {
    expect(parseRoute("#/usage")).toEqual({ name: "usage" });
    expect(href({ name: "usage" })).toBe("#/usage");

    render(
      <Layout route={{ name: "usage" }}>
        <div>body</div>
      </Layout>,
    );
    const userLink = screen.getByRole("link", { name: "Szabolcs" });
    const usageLink = screen.getByRole("link", { name: "Usage" });
    expect(usageLink.getAttribute("href")).toBe("#/usage");
    expect(usageLink.getAttribute("aria-current")).toBe("page");
    // Both share the same bottom footer row next to the user.
    expect(userLink.parentElement).toBe(usageLink.parentElement);
  });
});
