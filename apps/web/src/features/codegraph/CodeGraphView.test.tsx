import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeGraphQueryResponse, CodeGraphStatus } from "../../bindings";
import { api } from "../../api/client";
import { appStore } from "../../store/app";
import { initialState } from "../../store/reducer";
import { CodeGraphView } from "./CodeGraphView";

const PROJECT_ID = "01900000-0000-7000-8000-000000000001";

const disabledStatus: CodeGraphStatus = {
  project_id: PROJECT_ID,
  config: {
    enabled: false,
    scip_enabled: false,
    max_file_bytes: 1_048_576,
    exclude_globs: [],
  },
  state: "disabled",
  phase: null,
  files_done: 0,
  files_total: 0,
  file_count: 0,
  symbol_count: 0,
  edge_count: 0,
  languages: {},
  branches: [],
  scip: null,
  disk_bytes: 0,
  last_indexed_at: null,
  last_duration_ms: null,
  last_error: null,
  warnings: [],
};

const indexedStatus: CodeGraphStatus = {
  ...disabledStatus,
  config: { ...disabledStatus.config, enabled: true, scip_enabled: true },
  state: "idle",
  file_count: 4,
  symbol_count: 18,
  edge_count: 27,
  languages: { rust: 3, typescript: 1 },
  branches: [
    {
      branch: "main",
      commit_sha: "abcdef1234567890",
      indexed_at: Date.now() - 5000,
      file_count: 4,
      symbol_count: 18,
      edge_count: 27,
      dirty_count: 1,
      is_base: true,
    },
    {
      branch: "feat/auth",
      commit_sha: "1234567890abcdef",
      indexed_at: Date.now() - 3000,
      file_count: 2,
      symbol_count: 0,
      edge_count: 0,
      dirty_count: 0,
      is_base: false,
    },
  ],
  scip: {
    tool_name: "rust-analyzer",
    tool_version: "0.3",
    imported_at: Date.now() - 2000,
    covered_files: 3,
    scip_edges: 12,
  },
  disk_bytes: 16_384,
  last_indexed_at: Date.now() - 5000,
  last_duration_ms: 140,
};

describe("CodeGraphView", () => {
  beforeEach(() => {
    appStore.set(() => ({
      ...initialState("tok"),
      projects: [
        {
          id: PROJECT_ID,
          name: "demo",
          bare_repo_path: "/tmp/demo.git",
          origin_url: null,
          forge: null,
          repo: null,
          default_branch: "main",
          created_at: 1,
        },
      ],
    }));
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("shows opt-in empty state when disabled and toggles enabled + SCIP", async () => {
    vi.spyOn(api, "getCodegraph").mockResolvedValue(disabledStatus);
    vi.spyOn(api, "getGraph").mockResolvedValue({ project_id: PROJECT_ID, lanes: [], dependencies: [] });
    const updateSpy = vi.spyOn(api, "updateCodegraph").mockResolvedValue(indexedStatus);

    render(<CodeGraphView projectId={PROJECT_ID} />);
    await screen.findByText("Code Graph is off");

    fireEvent.click(screen.getByRole("button", { name: "Enable" }));
    await waitFor(() => expect(updateSpy).toHaveBeenCalledWith(PROJECT_ID, { enabled: true }));
    await screen.findByText(/SCIP · rust-analyzer/i);
    expect(screen.getByText("+2 changed")).toBeTruthy();

    fireEvent.click(screen.getByRole("switch", { name: /SCIP indexing/i }));
    await waitFor(() => expect(updateSpy).toHaveBeenCalledWith(PROJECT_ID, { scip_enabled: false }));
  });

  it("runs interactive explorer queries and displays symbols, callers, tests, and snippets", async () => {
    vi.spyOn(api, "getCodegraph").mockResolvedValue(indexedStatus);
    vi.spyOn(api, "getGraph").mockResolvedValue({ project_id: PROJECT_ID, lanes: [], dependencies: [] });
    const queryResp: CodeGraphQueryResponse = {
      kind: "explore",
      branch: "main",
      commit_sha: "abcdef1234567890",
      dirty_files_overlaid: 1,
      symbols: [
        {
          id: "function:1",
          file_path: "src/auth.rs",
          language: "rust",
          kind: "function",
          name: "verify_token",
          qualified_name: "verify_token",
          start_line: 1,
          end_line: 3,
          visibility: "pub",
          is_exported: true,
          is_async: false,
          is_test: false,
          signature: "pub fn verify_token(tok: &str) -> bool",
          docstring: null,
          dirty: true,
        },
      ],
      callers: [
        {
          symbol: {
            id: "function:2",
            file_path: "src/api.rs",
            language: "rust",
            kind: "function",
            name: "handle_login",
            qualified_name: "handle_login",
            start_line: 2,
            end_line: 4,
            visibility: "pub",
            is_exported: true,
            is_async: false,
            is_test: false,
            signature: null,
            docstring: null,
            dirty: false,
          },
          depth: 1,
          edge_kind: "calls",
          provenance: "scip",
          via: "verify_token",
        },
      ],
      callees: [],
      paths: [],
      tests: [
        {
          id: "function:3",
          file_path: "tests/auth_test.rs",
          language: "rust",
          kind: "function",
          name: "test_login_flow",
          qualified_name: "test_login_flow",
          start_line: 3,
          end_line: 6,
          visibility: null,
          is_exported: false,
          is_async: false,
          is_test: true,
          signature: null,
          docstring: null,
          dirty: false,
        },
      ],
      snippets: [
        {
          file_path: "src/auth.rs",
          start_line: 1,
          end_line: 3,
          dirty: true,
          content: "1\tpub fn verify_token(tok: &str) -> bool { !tok.is_empty() }\n",
        },
      ],
      notes: [],
      rendered: "",
    };
    const querySpy = vi.spyOn(api, "queryCodegraph").mockResolvedValue(queryResp);

    render(<CodeGraphView projectId={PROJECT_ID} />);
    const input = await screen.findByLabelText("Code Graph query");
    fireEvent.change(input, { target: { value: "verify_token" } });
    fireEvent.click(screen.getByRole("button", { name: "Run" }));

    await waitFor(() => expect(querySpy).toHaveBeenCalled());
    await screen.findByText("handle_login");
    expect(screen.getByText("test_login_flow")).toBeTruthy();
    expect(screen.getByText("SCIP")).toBeTruthy();
    expect(screen.getAllByText(/1 uncommitted/i).length).toBeGreaterThanOrEqual(1);
  });
});
