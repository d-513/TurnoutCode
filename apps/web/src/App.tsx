// Root: auth gate → realtime stream → routed views. OWNER: W5.
import { useEffect } from "react";
import { startRealtime, useApp } from "./store/app";
import { useRoute } from "./lib/router";
import { Layout } from "./components/Layout";
import { Toasts } from "./components/Toasts";
import { Login } from "./features/auth/Login";
import { ProjectsView } from "./features/projects/ProjectsView";
import { ProjectView } from "./features/graph/ProjectView";
import { BlockView } from "./features/blocks/BlockView";
import { NodesView } from "./features/nodes/NodesView";

export function App() {
  const token = useApp((s) => s.token);
  return (
    <>
      {token ? <Authed /> : <Login />}
      <Toasts />
    </>
  );
}

function Authed() {
  const route = useRoute();
  useEffect(() => startRealtime(), []);
  const projectName = useApp((s) =>
    route.name === "project" ? s.projects?.find((p) => p.id === route.projectId)?.name : undefined,
  );
  const blockTitle = useApp((s) => (route.name === "block" ? s.details[route.blockId]?.block.title : undefined));

  return (
    <Layout route={route} title={projectName ?? blockTitle ?? (route.name === "nodes" ? "Nodes" : undefined)}>
      {route.name === "projects" ? (
        <ProjectsView />
      ) : route.name === "project" ? (
        <ProjectView key={route.projectId} projectId={route.projectId} />
      ) : route.name === "block" ? (
        <BlockView key={route.blockId} blockId={route.blockId} tab={route.tab} />
      ) : (
        <NodesView />
      )}
    </Layout>
  );
}
