// Root: auth gate → realtime stream → routed views inside the app shell. OWNER: W5.
import { useEffect } from "react";
import { startRealtime, useApp } from "./store/app";
import { href, useRoute } from "./lib/router";
import { Layout, useActiveProjectId, type Crumb } from "./components/Layout";
import { Toasts } from "./components/Toasts";
import { Monogram } from "./components/ui";
import { BareTitleBar } from "./components/WindowChrome";
import { Login } from "./features/auth/Login";
import { ProjectsView } from "./features/projects/ProjectsView";
import { NewChatView } from "./features/graph/NewChatView";
import { ProjectView } from "./features/graph/ProjectView";
import { BlockView } from "./features/blocks/BlockView";
import { CodeView } from "./features/code/CodeView";
import { NodesView } from "./features/nodes/NodesView";
import { SettingsView } from "./features/settings/SettingsView";

export function App() {
  const token = useApp((s) => s.token);
  return (
    <>
      {token ? (
        <Authed />
      ) : (
        <>
          <BareTitleBar />
          <Login />
        </>
      )}
      <Toasts />
    </>
  );
}

function Authed() {
  const route = useRoute();
  useEffect(() => startRealtime(), []);

  const blockId = route.name === "block" ? route.blockId : null;
  const block = useApp((s) => (blockId ? s.details[blockId]?.block : undefined));
  // Project the route is inside (timeline or one of its chats) — the sidebar locks into it.
  const projectId = useActiveProjectId(route);
  const projectName = useApp((s) => (projectId ? s.projects?.find((p) => p.id === projectId)?.name : undefined));

  const crumbs: Crumb[] = [];
  if (route.name === "nodes") {
    crumbs.push({ label: "Nodes" });
  } else if (route.name === "settings") {
    crumbs.push({ label: "Settings" });
  } else {
    crumbs.push({ label: "Projects", href: href({ name: "projects" }) });
    if (projectId) {
      crumbs.push({
        label: projectName ?? "Project",
        href: href({ name: "project", projectId }),
        icon: projectName ? <Monogram name={projectName} size={16} /> : undefined,
      });
    }
    if (route.name === "block") {
      crumbs.push({ label: block?.title || "Chat" });
    } else if (route.name === "new-chat") {
      crumbs.push({ label: "New chat" });
    } else if (route.name === "code") {
      crumbs.push({ label: "Code" });
    }
  }

  return (
    <Layout route={route} crumbs={crumbs}>
      {route.name === "projects" ? (
        <ProjectsView />
      ) : route.name === "project" ? (
        <ProjectView key={route.projectId} projectId={route.projectId} branch={route.branch} />
      ) : route.name === "new-chat" ? (
        <NewChatView key={route.projectId} projectId={route.projectId} branch={route.branch} />
      ) : route.name === "code" ? (
        <CodeView key={route.projectId} projectId={route.projectId} loc={route} />
      ) : route.name === "block" ? (
        <BlockView key={route.blockId} blockId={route.blockId} tab={route.tab} />
      ) : route.name === "settings" ? (
        <SettingsView tab={route.tab} />
      ) : (
        <NodesView />
      )}
    </Layout>
  );
}
