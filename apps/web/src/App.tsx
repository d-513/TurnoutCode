// Root: auth gate → realtime stream → routed views inside the app shell. OWNER: W5.
import { useEffect } from "react";
import { startRealtime, useApp } from "./store/app";
import { ping, useHubLink } from "./api/hub";
import { onThisComputer } from "./components/Offline";
import { href, useRoute } from "./lib/router";
import { Layout, useActiveProjectId, type Crumb } from "./components/Layout";
import { ProjectLogo } from "./components/ui";
import { Toasts } from "./components/Toasts";
import { BareTitleBar } from "./components/WindowChrome";
import { Login } from "./features/auth/Login";
import { ProjectsView } from "./features/projects/ProjectsView";
import { NewChatView } from "./features/graph/NewChatView";
import { ProjectView } from "./features/graph/ProjectView";
import { BlockView } from "./features/blocks/BlockView";
import { RenameHost, requestRename } from "./features/blocks/RenameChat";
import { CodeView } from "./features/code/CodeView";
import { ArtifactsView } from "./features/artifacts/ArtifactsView";
import { AppsView } from "./features/apps/AppsView";
import { TerminalView } from "./features/terminal/TerminalView";
import { TrialView } from "./features/tasks/TrialView";
import { NodesView } from "./features/nodes/NodesView";
import { SettingsView } from "./features/settings/SettingsView";

export function App() {
  const token = useApp((s) => s.token);
  const hub = useHubLink().state;
  // The desktop app finds out at once whether its Hub answers: without one it still shows
  // what this computer has, signed in or not.
  useEffect(() => {
    if (onThisComputer()) void ping();
  }, []);
  const local = onThisComputer() && hub === "offline";
  return (
    <>
      {token || local ? (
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
  const token = useApp((s) => s.token);
  useEffect(() => (token ? startRealtime() : undefined), [token]);

  const blockId = route.name === "block" ? route.blockId : null;
  const block = useApp((s) => (blockId ? s.details[blockId]?.block : undefined));
  // Project the route is inside (timeline or one of its chats).
  const projectId = useActiveProjectId(route);
  const projectName = useApp((s) => (projectId ? s.projects?.find((p) => p.id === projectId)?.name : undefined));

  const offline = useHubLink().state === "offline";
  const crumbs: Crumb[] = [];
  if (route.name === "nodes") {
    crumbs.push({ label: "Nodes" });
  } else if (route.name === "settings") {
    crumbs.push({ label: "Settings" });
  } else {
    if (projectId) crumbs.push({ label: projectName ?? "Project", href: href({ name: "project", projectId }), icon: projectName ? <ProjectLogo name={projectName} size={18} /> : undefined });
    // Project › branch (`PageBranch`) › chat › its screen or browser.
    const chat = block?.title || "Chat";
    if (route.name === "block" && route.tab !== "session") crumbs.push({ label: chat, href: href({ name: "block", blockId: route.blockId, tab: "session" }) });
    crumbs.push({
      onRename: route.name === "block" && route.tab === "session" && block && !offline ? () => requestRename(block.id) : undefined,
      label:
        route.name === "block"
          ? route.tab === "screen"
            ? "Screen"
            : route.tab === "browser"
              ? "Browser"
              : chat
          : route.name === "new-chat"
            ? "New chat"
            : route.name === "code"
              ? "Code"
              : route.name === "terminal"
                ? "Terminal"
                : route.name === "artifacts"
                  ? "Artifacts"
                  : route.name === "app"
                    ? "Application"
                    : route.name === "trial"
                      ? "Tries"
                      : route.name === "project"
                        ? "Timeline"
                        : "Projects",
    });
  }

  return (
    <Layout route={route} crumbs={crumbs}>
      <RenameHost />
      {route.name === "projects" ? (
        <ProjectsView />
      ) : route.name === "project" ? (
        <ProjectView key={route.projectId} projectId={route.projectId} branch={route.branch} />
      ) : route.name === "new-chat" ? (
        <NewChatView key={route.projectId} projectId={route.projectId} branch={route.branch} attach={route.attach} step={route.step} />
      ) : route.name === "code" ? (
        <CodeView key={route.projectId} projectId={route.projectId} loc={route} />
      ) : route.name === "artifacts" ? (
        <ArtifactsView key={route.projectId} projectId={route.projectId} path={route.path} />
      ) : route.name === "app" ? (
        <AppsView key={route.projectId} projectId={route.projectId} branch={route.branch} />
      ) : route.name === "terminal" ? (
        <TerminalView key={route.projectId} projectId={route.projectId} branch={route.branch} node={route.node} />
      ) : route.name === "trial" ? (
        <TrialView key={route.trialId} projectId={route.projectId} trialId={route.trialId} />
      ) : route.name === "block" ? (
        <BlockView key={route.blockId} blockId={route.blockId} tab={route.tab} side={route.side} artifact={route.artifact} attach={route.attach} />
      ) : route.name === "settings" ? (
        <SettingsView tab={route.tab} />
      ) : (
        <NodesView />
      )}
    </Layout>
  );
}
