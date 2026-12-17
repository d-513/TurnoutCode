// The one place that says the Hub can't be reached: a quiet line in the top bar. No dots, no
// colour: nothing is wrong with what the user did, and what is shown is still true as of then.
import { useEffect, useState } from "react";
import { onThisComputer, retryNow, useHubLink, type HubLink } from "../api/hub";
import { relativeTime } from "../lib/format";
import { Button } from "./ui";
import { cx } from "./ui";

/** What the note says; `null` while the Hub answers. Pure. */
export function offlineWords(link: Pick<HubLink, "state" | "seen">, desktop: boolean, now = Date.now()): { short: string; long: string } | null {
  if (link.state !== "offline") return null;
  const showing = desktop ? "showing what's on this computer" : "showing what this device saved";
  const seen = link.seen ? `Hub last seen ${relativeTime(link.seen, now)}` : "Hub not reached yet";
  return { short: "Offline", long: `Offline, ${showing}. ${seen}.` };
}

export { onThisComputer };

export function OfflineNote({ className }: { className?: string }) {
  const link = useHubLink();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (link.state !== "offline") return;
    const t = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(t);
  }, [link.state]);
  const words = offlineWords(link, onThisComputer(), now);
  if (!words) return null;
  return (
    <p role="status" title={words.long} className={cx("flex min-w-0 items-center gap-2 text-2xs text-muted", className)}>
      <span className="truncate max-lg:hidden">{words.long}</span>
      <span className="lg:hidden">{words.short}</span>
      <Button size="xs" variant="ghost" onClick={retryNow}>
        Try now
      </Button>
    </p>
  );
}
