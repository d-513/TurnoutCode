import { describe, expect, it } from "vitest";
import type { CodeGraphStatus } from "../../bindings";
import { formatBytes, formatDuration, formatExcludes, parseExcludes, sortedLanguages, stateLabel, stateTone } from "./format";

const baseStatus = (over: Partial<CodeGraphStatus> = {}): CodeGraphStatus => ({
  project_id: "p1",
  config: {
    enabled: true,
    cross_project: true,
    index_all_branches: false,
    max_file_bytes: 1_048_576,
    exclude_globs: [],
  },
  state: "idle",
  phase: null,
  files_done: 0,
  files_total: 0,
  file_count: 10,
  symbol_count: 42,
  edge_count: 88,
  languages: { rust: 6, typescript: 4 },
  branches: [],
  scip: null,
  disk_bytes: 2048,
  last_indexed_at: 1_700_000_000_000,
  last_duration_ms: 420,
  last_error: null,
  warnings: [],
  ...over,
});

describe("codegraph format helpers", () => {
  it("formats disk sizes and durations cleanly", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(3_145_728)).toBe("3.0 MB");

    expect(formatDuration(240)).toBe("240 ms");
    expect(formatDuration(2400)).toBe("2.4 s");
    expect(formatDuration(65_000)).toBe("1m 5s");
  });

  it("describes Code Graph state and indexing progress in plain words", () => {
    expect(stateLabel(baseStatus({ state: "disabled" }))).toBe("Disabled");
    expect(stateLabel(baseStatus({ state: "idle", last_indexed_at: null }))).toBe("Ready");
    expect(stateLabel(baseStatus({ state: "idle" }))).toBe("Indexed");
    expect(
      stateLabel(baseStatus({ state: "indexing", phase: "extracting (main)", files_done: 12, files_total: 40 })),
    ).toBe("Indexing (extracting (main), 12 of 40 files)");
    expect(stateLabel(baseStatus({ state: "error" }))).toBe("Indexing failed");
    expect(stateTone("error")).toBe("text-err");
    expect(stateTone("disabled")).toBe("text-muted");
  });

  it("parses and formats exclude globs and sorts languages by count", () => {
    expect(parseExcludes("generated/, fixtures/**\n  vendor/ ")).toEqual(["generated/", "fixtures/**", "vendor/"]);
    expect(formatExcludes(["generated/", "fixtures/**"])).toBe("generated/, fixtures/**");
    expect(sortedLanguages({ typescript: 4, rust: 12, go: 4 })).toEqual([
      ["rust", 12],
      ["go", 4],
      ["typescript", 4],
    ]);
  });
});
