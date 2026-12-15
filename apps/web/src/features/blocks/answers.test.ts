import { describe, expect, it } from "vitest";
import type { QuestionField } from "../../bindings";
import { initialDraft, missing, summary, toAnswer } from "./answers";

const fields: QuestionField[] = [
  {
    id: "db",
    title: "Database",
    required: true,
    input: { type: "choice", options: [{ value: "pg", label: "Postgres" }, { value: "lite", label: "SQLite" }], multiple: false, default: [], other: "db_custom" },
  },
  { id: "extras", required: false, input: { type: "choice", options: [{ value: "auth", label: "Auth" }], multiple: true, default: ["auth"], other: null } },
  { id: "port", required: true, input: { type: "number", integer: true, default: 8080 } },
  { id: "note", required: false, input: { type: "text" } },
  { id: "ok", required: true, input: { type: "boolean", default: null } },
];

describe("answers", () => {
  it("starts from the agent's defaults and asks for what is required", () => {
    const d = initialDraft(fields);
    expect(d).toEqual({ db: null, db_custom: "", extras: ["auth"], port: 8080, note: "", ok: null });
    expect(missing(fields, d)).toEqual(["db"]);
    // The user's own words answer a choice too.
    expect(missing(fields, { ...d, db_custom: "MySQL" })).toEqual([]);
  });

  it("sends only what is filled in and reads it back in words", () => {
    const a = toAnswer({ db: "lite", db_custom: "  in WAL mode ", extras: [], port: 3000, note: " ", ok: true });
    expect(a).toEqual({ action: "accept", values: { db: "lite", db_custom: "in WAL mode", port: 3000, ok: true } });
    expect(summary(fields, a)).toBe("SQLite, in WAL mode; 3000; yes");
  });
});
