// Root: auth gate → realtime stream → routed views inside the app shell. OWNER: W5.
import { useEffect } from "react";
import { loadMe, startRealtime, useApp } from "./store/app";
import { ping, useHubLink } from "./api/hub";
import { onThisComputer } from "./components/Offline";
import { useRoute } from "./lib/router";
import { useDesktopMenu } from "./lib/desktopMenu";
import { Layout } from "./components/Layout";
import { Toasts } from "./components/Toasts";
import { BareTitleBar } from "./components/WindowChrome";
import { Login } from "./features/auth/Login";
import { OAuthAuthorize } from "./features/auth/OAuthAuthorize";
import { ProjectsView } from "./features/projects/ProjectsView";
import { NewChatView } from "./features/graph/NewChatView";
import { ProjectView } from "./features/graph/ProjectView";
import { BlockView } from "./features/blocks/BlockView";
import { RenameHost } from "./features/blocks/RenameChat";
import { CodeView } from "./features/code/CodeView";
import { ArtifactsView } from "./features/artifacts/ArtifactsView";
import { DashboardsView } from "./features/dashboards/DashboardsView";
import { ProjectSettingsView } from "./features/projects/ProjectSettingsView";
import { AppsView } from "./features/apps/AppsView";
import { TerminalView } from "./features/terminal/TerminalView";
import { NodesView } from "./features/nodes/NodesView";
import { SettingsView } from "./features/settings/SettingsView";
import { UsageView } from "./features/usage/UsageView";

export function App() {
  useDesktopMenu();
  const token = useApp((s) => s.token);
  const currentUser = useApp((s) => s.currentUser);
  const hub = useHubLink().state;
  // The desktop app finds out at once whether its Hub answers: without one it still shows
  // what this computer has, signed in or not. Also probe `/auth/me` so cookie-only OIDC sessions
  // and the signed-in user's profile/role are picked up immediately.
  useEffect(() => {
    if (onThisComputer()) void ping();
    void loadMe();
  }, []);
  const local = onThisComputer() && hub === "offline";
  const authed = !!token || !!currentUser;
  return (
    <>
      {authed || local ? (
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
  const authed = useApp((s) => !!s.token || !!s.currentUser);
  useEffect(() => (authed && route.name !== "oauth-authorize" ? startRealtime() : undefined), [authed, route.name]);

  if (route.name === "oauth-authorize") {
    return (
      <>
        <BareTitleBar />
        <OAuthAuthorize params={route.params} />
      </>
    );
  }

  return (
    <Layout route={route}>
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
      ) : route.name === "dashboards" ? (
        <DashboardsView key={route.projectId} projectId={route.projectId} dashboard={route.dashboard} />
      ) : route.name === "project-settings" ? (
        <ProjectSettingsView key={route.projectId} projectId={route.projectId} tab={route.tab} branch={route.branch} />
      ) : route.name === "app" ? (
        <AppsView key={route.projectId} projectId={route.projectId} branch={route.branch} />
      ) : route.name === "terminal" ? (
        <TerminalView key={route.projectId} projectId={route.projectId} branch={route.branch} node={route.node} />
      ) : route.name === "block" ? (
        <BlockView key={route.blockId} blockId={route.blockId} tab={route.tab} side={route.side} artifact={route.artifact} attach={route.attach} />
      ) : route.name === "settings" ? (
        <SettingsView tab={route.tab} at={route.at} />
      ) : route.name === "usage" ? (
        <UsageView />
      ) : (
        <NodesView />
      )}
    </Layout>
  );
}
