// OWNER: W5 (web). Placeholder shell: replace with Branch Graph, Block view, Nodes, etc.
import { useEffect, useState } from "react";
import type { HealthResponse } from "./bindings";
import { api } from "./api/client";

export function App() {
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.health().then(setHealth, (e: unknown) => setError(String(e)));
  }, []);

  return (
    <main className="min-h-dvh bg-neutral-950 p-6 font-mono text-sm text-neutral-200">
      <h1 className="text-lg font-semibold">Turnout Code</h1>
      <p className="mt-2 text-neutral-400">
        Hub: {health ? `v${health.version} (${health.endpoint_id ?? "no endpoint"})` : (error ?? "connecting…")}
      </p>
    </main>
  );
}
