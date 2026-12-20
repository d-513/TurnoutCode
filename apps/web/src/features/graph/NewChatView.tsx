// New chat page (`#/projects/:id/new`): just the message bar. Everything about the chat
// (branch, mode, agent, access, node) is chosen inside it.
import { useEffect } from "react";
import { replaceRoute } from "../../lib/router";
import { attach as attachTo, chooseStep } from "../blocks/drafts";
import type { UserStep } from "../../lib/steps";
import { loadGraph, loadNodes, loadProjects, useApp } from "../../store/app";
import { PageHeader } from "../../components/Layout";
import { Skeleton } from "../../components/ui";
import { ChatComposer } from "./ChatComposer";

export function NewChatView({ projectId, branch, attach, step }: { projectId: string; branch?: string; attach?: string[]; step?: UserStep }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const projectsLoaded = useApp((s) => s.projects !== null);
  const graph = useApp((s) => s.graphs[projectId]);
  const nodes = useApp((s) => s.nodes);

  // `?attach=&step=` ("Build this" on the Artifacts page): into the message, out of the address.
  const attaching = attach?.join("\n");
  useEffect(() => {
    if (!attach?.length && !step) return;
    // Build this: the plan is what the step works from, the Hub sends it along.
    const plan = step === "build" || step === "review" ? attach?.find((p) => p.startsWith("plans/")) : undefined;
    if (step) chooseStep(`new:${projectId}`, { kind: step, ...(plan ? { plan } : {}) });
    const rest = attach?.filter((p) => p !== plan) ?? [];
    if (rest.length) attachTo(`new:${projectId}`, rest);
    replaceRoute({ name: "new-chat", projectId, ...(branch ? { branch } : {}) });
  }, [attaching, step]);

  useEffect(() => {
    if (!projectsLoaded) loadProjects().catch(() => {});
    loadGraph(projectId).catch(() => {});
    loadNodes().catch(() => {});
  }, [projectId]);

  const ready = nodes?.some((n) => n.status === "online" && n.capabilities.runner);

  return (
    <div className="flex min-h-full flex-col items-center px-4 pt-6 pb-10 md:pt-[12vh]">
      <PageHeader title="New chat" />
      <div className="w-full max-w-2xl">
        {projectsLoaded && !project ? (
          <p className="text-center text-sm text-muted">
            This project no longer exists.{" "}
            <a href="#/projects" className="text-fg underline underline-offset-2">
              All projects
            </a>
          </p>
        ) : !project ? (
          <Skeleton className="h-32 rounded-xl" />
        ) : (
          <>
            <ChatComposer
              project={project}
              branch={branch ?? project.default_branch}
              branches={graph ? branchNames(graph) : branch ? [branch] : []}
              nodes={nodes ?? []}
              variant="page"
            />
            {nodes && !ready ? (
              <p className="mt-3 px-1 text-xs leading-relaxed text-warn">
                No node that can run agents is online, so the chat will wait.{" "}
                <a href="#/nodes" className="underline underline-offset-2">
                  Check your nodes
                </a>
              </p>
            ) : (
              <p className="mt-3 px-1 text-xs leading-relaxed text-faint">
                Pick a branch in the bar to continue its work, or type a new name there to keep this change separate until you merge it.
              </p>
            )}
          </>
        )}
      </div>
    </div>
  );
}

/** Every branch of the project: in the repository, or only known from a chat so far. */
export function branchNames(graph: { lanes: { branch: string }[]; branches?: string[] }): string[] {
  return [...new Set([...(graph.branches ?? []), ...graph.lanes.map((l) => l.branch)])];
}
