// What an agent is asked when git was left in the middle of something.
import type { CreateBlockRequest, HarnessKind, UnfinishedKind, UnfinishedOp } from "../../bindings";
import { chatRequest } from "./ChatComposer";

const WORD: Record<UnfinishedKind, string> = { merge: "Merge", rebase: "Rebase", cherry_pick: "Cherry-pick", revert: "Revert" };
const FINISH: Record<UnfinishedKind, string> = {
  merge: "Stage the files and finish with `git commit --no-edit`.",
  rebase: "Stage the files and run `git rebase --continue`. Do the same for every further commit that conflicts, until the rebase is done.",
  cherry_pick: "Stage the files and finish with `git cherry-pick --continue --no-edit`.",
  revert: "Stage the files and finish with `git revert --continue --no-edit`.",
};
const MAX_FILES = 40;

/** `Merge of main unfinished, 3 conflicts` */
export function unfinishedText(u: UnfinishedOp): string {
  const what = u.kind === "rebase" ? (u.theirs ? `Rebase onto ${u.theirs}` : "Rebase") : `${WORD[u.kind]}${u.theirs ? ` of ${u.theirs}` : ""}`;
  const n = u.conflicts.length;
  return `${what} unfinished${n ? `, ${n} conflict${n === 1 ? "" : "s"}` : ""}`;
}

export function finishPrompt(u: UnfinishedOp, branch: string): string {
  const what =
    u.kind === "merge"
      ? `A merge${u.theirs ? ` of \`${u.theirs}\`` : ""} into \`${branch}\``
      : u.kind === "rebase"
        ? `A rebase of \`${branch}\`${u.theirs ? ` onto \`${u.theirs}\`` : ""}`
        : `A ${WORD[u.kind].toLowerCase()}${u.theirs ? ` of \`${u.theirs}\`` : ""} on \`${branch}\``;
  const files = u.conflicts.slice(0, MAX_FILES).map((f) => `- ${f}`);
  if (u.conflicts.length > MAX_FILES) files.push(`- and ${u.conflicts.length - MAX_FILES} more, see \`git diff --name-only --diff-filter=U\``);
  const steps = [
    "Look at `git status` and at what each side wanted to change.",
    files.length
      ? `Resolve the conflicts in these files so that both sides still do what they were meant to do. Don't just take one side:\n${files.join("\n")}`
      : "No file has conflicts left, but check that earlier resolutions make sense.",
    "Make sure no conflict markers are left, then run the project's build and tests and fix what the combination broke.",
    FINISH[u.kind],
  ];
  return `${what} was started in this folder and never finished. Please finish it.\n\n${steps.map((s, i) => `${i + 1}. ${s}`).join("\n")}\n\nDon't abort it or start over: work in this folder may exist nowhere else. If it isn't clear what should win somewhere, ask me.`;
}

export function finishRequest(u: UnfinishedOp, branch: string, o: { harness: HarnessKind; node?: string | null }): CreateBlockRequest {
  return {
    ...chatRequest({ prompt: finishPrompt(u, branch), branch, harness: o.harness, machine: o.node }),
    title: u.kind === "rebase" ? `Finish the rebase${u.theirs ? ` onto ${u.theirs}` : ""}` : `Finish the ${WORD[u.kind].toLowerCase()}${u.theirs ? ` of ${u.theirs}` : ""}`,
  };
}
