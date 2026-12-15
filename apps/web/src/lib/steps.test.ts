import { describe, expect, it } from "vitest";
import { event } from "../test/fixtures";
import { latestPlan, STEPS, switchStep, typedStep } from "./steps";

const plan = STEPS.find((s) => s.kind === "plan")!.instruction;
const build = STEPS.find((s) => s.kind === "build")!.instruction;

describe("steps", () => {
  it("put their instruction first, and take it away again only as it was", () => {
    expect(switchStep("", null, "plan")).toBe(`${plan}\n\n`);
    expect(switchStep("auth", null, "plan")).toBe(`${plan}\n\nauth`);
    expect(switchStep(`${plan}\n\nauth`, "plan", "build")).toBe(`${build}\n\nauth`);
    expect(switchStep(`${plan}\n\nauth`, "plan", null)).toBe("auth");
    // Changed by the user: stays.
    expect(switchStep(`Plan it my way\n\nauth`, "plan", null)).toBe("Plan it my way\n\nauth");
  });

  it("are chosen by typing their name", () => {
    expect(typedStep("/plan the login")).toEqual({ step: "plan", rest: "the login" });
    expect(typedStep("/review ")).toEqual({ step: "review", rest: "" });
    expect(typedStep("/build")).toBeNull();
    expect(typedStep("/builder x")).toBeNull();
    expect(typedStep("a /plan x")).toBeNull();
  });

  it("build on the newest plan the chat wrote", () => {
    const art = (seq: number, path: string, deleted = false) => event("b1", seq, { type: "artifact", path, deleted });
    expect(latestPlan([art(1, "plans/a.md"), art(2, "notes.md"), art(3, "plans/b.md")])).toBe("plans/b.md");
    expect(latestPlan([art(1, "plans/a.md"), art(2, "plans/b.md"), art(3, "plans/b.md", true)])).toBe("plans/a.md");
    expect(latestPlan([art(1, "notes.md")])).toBeNull();
  });
});
