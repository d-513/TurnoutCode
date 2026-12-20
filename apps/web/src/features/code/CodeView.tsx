// The Code page (`#/projects/:id/code`): finds the project and the branch; `Workbench` is the page.
import { useEffect } from "react";
import { errorMessage } from "../../api/client";
import type { CodeLocation } from "../../lib/router";
import { loadGraph, loadProjects, notify, useApp } from "../../store/app";
import { ButtonLink, EmptyState } from "../../components/ui";
import { pickable } from "../../lib/graph";
import { branchNames } from "../graph/NewChatView";
import { Workbench } from "./Workbench";

export function CodeView({ projectId, loc }: { projectId: string; loc: CodeLocation }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const projectsLoaded = useApp((s) => s.projects !== null);
  const graph = useApp((s) => s.graphs[projectId]);
  const branch = loc.branch ?? project?.default_branch;

  useEffect(() => {
    if (!projectsLoaded) loadProjects().catch((e) => notify("error", `Projects: ${errorMessage(e)}`));
    if (!graph) loadGraph(projectId).catch(() => {});
  }, [projectId]);

  if (projectsLoaded && !project) {
    return (
      <EmptyState
        className="p-6 md:p-8"
        title="Project not found"
        description="It may have been deleted, or the link is out of date."
        action={
          <ButtonLink href="#/projects" size="sm">
            Back to projects
          </ButtonLink>
        }
      />
    );
  }
  if (!project || !branch) return null;
  // Archived branches are not offered, but the one the page is on stays (a link may point at it).
  const names = graph ? pickable(branchNames(graph), graph.lanes, [branch]) : [];
  return <Workbench key={branch} project={project} branch={branch} branches={names.includes(branch) ? names : [branch, ...names]} loc={loc} />;
}
