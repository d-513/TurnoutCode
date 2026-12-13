// Where a branch's running web app can be reached: `<branch>.<project>.<domain>` on the Hub.
import type { Block, Project } from "../bindings";
import { slug } from "./format";

type Here = Pick<Location, "protocol" | "hostname" | "port">;

/** The Hub is on this computer, where `*.localhost` works without any DNS. */
export const isLocalHub = (here: Pick<Here, "hostname"> = location) => /^(localhost|127(\.\d+){3}|\[::1\]|.+\.localhost)$/.test(here.hostname);

/** `domain` is the Hub's preview domain, only needed when the Hub is elsewhere. */
export function previewUrl(block: Pick<Block, "branch">, project: Pick<Project, "name">, domain: string | null, here: Here = location): string | null {
  const base = isLocalHub(here) ? "localhost" : domain?.replace(/^\.+/, "");
  if (!base) return null;
  const port = __HUB_PORT__ || here.port;
  return `${here.protocol}//${slug(block.branch)}.${slug(project.name)}.${base}${port ? `:${port}` : ""}/`;
}
