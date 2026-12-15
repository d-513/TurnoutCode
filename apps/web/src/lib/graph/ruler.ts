// The time ruler: whole days (or the weeks and months they are merged into when there is no room), and times
// of day inside them, down to the minute.
import type { TimelineLayout } from "./layout";

const MIN = 60_000;
const DAY = 86_400_000;

export interface TickLayout {
  x: number;
  /** Where the next stretch begins (the label sticks to the left edge until then). */
  end: number;
  label: string;
  /** A single day, which has times in it. */
  day: boolean;
  from: number;
  to: number;
}
export interface TimeLayout {
  x: number;
  label: string;
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTH_NAMES = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const midnight = (t: number, plusDays = 0) => {
  const d = new Date(t);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + plusDays).getTime();
};
const monthStart = (t: number) => {
  const d = new Date(t);
  return new Date(d.getFullYear(), d.getMonth(), 1).getTime();
};

/** `Today`, `Yesterday`, `Wed 9 Dec`, `9 Dec 2025`; a range as `3 – 7 Dec`, `November` or `Oct – Nov 2025`. */
export function dayLabel(from: number, to: number, now: number): string {
  const a = new Date(from);
  const b = new Date(to);
  const year = b.getFullYear() === new Date(now).getFullYear() ? "" : ` ${b.getFullYear()}`;
  if (midnight(from) === midnight(to)) {
    if (midnight(from) === midnight(now)) return "Today";
    if (midnight(from) === midnight(now, -1)) return "Yesterday";
    return year ? `${a.getDate()} ${MONTHS[a.getMonth()]}${year}` : `${WEEKDAYS[a.getDay()]} ${a.getDate()} ${MONTHS[a.getMonth()]}`;
  }
  const wholeMonths = a.getDate() === 1 && new Date(midnight(to, 1)).getDate() === 1;
  const sameMonth = a.getMonth() === b.getMonth() && a.getFullYear() === b.getFullYear();
  if (sameMonth && wholeMonths) return `${MONTH_NAMES[a.getMonth()]}${year}`;
  if (to - from > 45 * DAY || wholeMonths) {
    const fromYear = a.getFullYear() === b.getFullYear() ? "" : ` ${a.getFullYear()}`;
    return `${MONTHS[a.getMonth()]}${fromYear} – ${MONTHS[b.getMonth()]}${year}`;
  }
  return `${a.getDate()}${sameMonth ? "" : ` ${MONTHS[a.getMonth()]}`} – ${b.getDate()} ${MONTHS[b.getMonth()]}${year}`;
}

const labelW = (label: string) => label.length * 6.4 + 26;

/** Consecutive stretches of whole days, each wide enough for its label. Today always has its own. */
export function dayTicks(l: TimelineLayout): TickLayout[] {
  const { scale, nowX, width } = l;
  const now = l.model.now;
  const first = Math.min(scale.points[0][0], now);
  const out: TickLayout[] = [];
  let end = width;
  let until = now;
  let d = midnight(now);
  for (;;) {
    const last = d <= first;
    const from = last ? midnight(first) : d;
    const x = last ? 0 : scale.at(d);
    const label = dayLabel(from, until, now);
    const month = monthStart(d);
    // A few days left over at the start of a month join the rest of it.
    const rest = !last && d < midnight(until) && d > month && x - scale.at(month) < labelW("30 Sep – 1 Oct");
    if ((end - x >= labelW(label) && !rest) || !out.length) {
      out.push({ x, end: out.length ? end : Math.max(end, nowX), label, day: midnight(from) === midnight(until), from, to: until });
      end = x;
      until = d - 1;
    } else if (last) {
      // Nothing left to write in: the oldest label covers it.
      const oldest = out[out.length - 1];
      oldest.x = 0;
      oldest.from = from;
      oldest.day = false;
    }
    if (last) break;
    // Day by day, or whole months where a month has room for little more than its name.
    const before = midnight(d, -1);
    const start = monthStart(before);
    d = rest ? month : scale.at(until) - scale.at(start) < 300 && midnight(until, 1) === midnight(monthStart(midnight(until, 1))) ? start : before;
  }
  return out.reverse();
}

/** Times of day from coarse to fine. Each level only fills what the one before left empty. */
const STEPS = [12 * 60, 6 * 60, 3 * 60, 60, 30, 15, 5, 1];
const TIME_W = 64;

/** Times of day between two edges of the view, wherever there is room. */
export function timeTicks(l: TimelineLayout, days: TickLayout[], left: number, right: number): TimeLayout[] {
  const out: TimeLayout[] = [];
  const { at } = l.scale;
  const fill = (from: number, to: number, xa: number, xb: number, day: number, level: number) => {
    if (level === STEPS.length || xb - xa < TIME_W * 2 || xb < left || xa > right) return;
    const step = STEPS[level] * MIN;
    let a = from;
    let ax = xa;
    for (let t = day + (Math.floor((from - day) / step) + 1) * step; t < to; t += step) {
      const x = at(t);
      if (t < start || x - ax < TIME_W || xb - x < TIME_W) continue;
      // Odd minutes only where their neighbours have room too: 20:17 alone says nothing.
      if (STEPS[level] < 60 && Math.min(x - at(t - step), at(t + step) - x) < TIME_W * 0.8) continue;
      const date = new Date(t);
      out.push({ x, label: `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}` });
      fill(a, t, ax, x, day, level + 1);
      a = t;
      ax = x;
    }
    fill(a, to, ax, xb, day, level + 1);
  };
  // Everything before the first event is at the same place.
  const start = l.scale.points[0][0];
  for (const d of days) {
    if (!d.day || d.end < left || d.x > right) continue;
    const to = Math.min(d.to, l.model.now);
    // Times are centred on their mark, the day is written after its own.
    fill(d.from, to, d.x + labelW(d.label) - TIME_W + 24, Math.min(d.end, l.nowX + 8), d.from, 0);
  }
  return out.sort((a, b) => a.x - b.x);
}
