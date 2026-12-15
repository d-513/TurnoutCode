// What the Git host of a project calls a pull request. GitLab says "merge request" and `!12`.
import type { ForgeKind, PullRequest } from "../bindings";

export const FORGE_NAME: Record<ForgeKind, string> = { github: "GitHub", gitlab: "GitLab", gitea: "Gitea / Forgejo" };

export interface PrWords {
  /** "pull request" / "merge request" */
  long: string;
  /** "PR" / "MR" */
  short: string;
}

export function prWords(forge: ForgeKind | null | undefined): PrWords {
  return forge === "gitlab" ? { long: "merge request", short: "MR" } : { long: "pull request", short: "PR" };
}

/** `PR #12`, `MR !12` */
export function prName(pr: Pick<PullRequest, "forge" | "number">): string {
  return pr.forge === "gitlab" ? `MR !${pr.number}` : `PR #${pr.number}`;
}

/** `#12`, `!12` */
export function prNumber(pr: Pick<PullRequest, "forge" | "number">): string {
  return `${pr.forge === "gitlab" ? "!" : "#"}${pr.number}`;
}
