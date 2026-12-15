export type Indent = { tabs: boolean; size: number };

/** What a file is indented with, from the steps between its lines. */
export function detectIndent(text: string): Indent | null {
  const steps = new Map<number, number>();
  let tabs = 0;
  let spaces = 0;
  let last = 0;
  let seen = 0;
  for (const m of text.matchAll(/^([ \t]*)(?=[^\s])/gm)) {
    if (++seen > 2000) break;
    const ws = m[1];
    if (ws.startsWith("\t")) {
      tabs++;
      continue;
    }
    if (ws) spaces++;
    const step = Math.abs(ws.length - last);
    if (step > 1 && step <= 8) steps.set(step, (steps.get(step) ?? 0) + 1);
    last = ws.length;
  }
  if (!tabs && !spaces) return null;
  if (tabs >= spaces) return { tabs: true, size: 4 };
  let best = 0;
  for (const [n, count] of steps) if (count > (steps.get(best) ?? 0) || (count === steps.get(best) && n < best)) best = n;
  return { tabs: false, size: best || 2 };
}
