// Where a port of a chat or an application opens (`lib/ports.ts::portUrl`) needs two facts the page learns from the Hub:
// the preview domain (a setting) and where the page talks to the Hub. Shared by the chat header and the Application page.
import { useEffect, useState } from "react";
import { api } from "./client";
import { hubLink } from "./hub";
import type { PortContext } from "../lib/ports";

let domain: Promise<string | null> | null = null;

/** The Hub's preview domain, asked once. */
export function usePreviewDomain(wanted: boolean): string | null {
  const [value, setValue] = useState<string | null>(null);
  useEffect(() => {
    if (!wanted) return;
    domain ??= api.getHubSettings().then(
      (s) => s.preview_domain,
      () => {
        domain = null;
        return null;
      },
    );
    let live = true;
    void domain.then((d) => live && setValue(d));
    return () => {
      live = false;
    };
  }, [wanted]);
  return value;
}

export function hubParts(): PortContext["hub"] {
  const base = hubLink.get().base;
  const u = new URL(base || location.origin);
  return { protocol: u.protocol, hostname: u.hostname, port: u.port };
}
