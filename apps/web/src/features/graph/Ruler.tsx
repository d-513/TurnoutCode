import { Fragment } from "react";
import { RULER_H, timeTicks, type TickLayout, type TimelineLayout } from "../../lib/graph";
import { lineAt, strokeWidth, usePixelRatio } from "../../lib/pixels";
import { cx } from "../../components/ui";
import { inView, type TimelineView } from "./useTimeline";

/** Day names stick to the left edge for as long as that day is in view. */
export function Ruler({ layout, ticks, view }: { layout: TimelineLayout; ticks: TickLayout[]; view: TimelineView }) {
  const times = view.width ? timeTicks(layout, ticks, view.left - 240, view.left + view.width + 240) : [];
  // Ticks go on as the timeline's lines (Rails), so they start on the same screen pixel.
  const r = usePixelRatio();
  const edge = (x: number) => lineAt(x, 1, r) - strokeWidth(1, r) / 2;
  return (
    <div aria-hidden className="sticky top-0 z-40 shrink-0 border-b border-line-soft bg-bg" style={{ height: RULER_H }}>
      {times.map((h) =>
        Math.abs(h.x - layout.nowX) < 44 ? null : (
          <Fragment key={h.x}>
            <span className="absolute top-2 flex w-0 justify-center text-2xs leading-4 whitespace-nowrap text-faint tabular-nums" style={{ left: h.x }}>
              {h.label}
            </span>
            <span className="absolute top-7 h-1 border-l border-line" style={{ left: edge(h.x) }} />
          </Fragment>
        ),
      )}
      {ticks.map((t) =>
        // Right before Now there is no room for "Today", and no need.
        inView({ left: t.x, right: t.end }, view) && (t.label !== "Today" || layout.nowX - t.x > 76) ? (
          <span key={t.from} className="pointer-events-none absolute inset-y-0" style={{ left: edge(t.x), width: t.end - edge(t.x) }}>
            {t.x ? <span className="absolute bottom-0 left-0 h-2 border-l border-line-strong" /> : null}
            <span className={cx("sticky left-0 z-10 mt-2 inline-block bg-linear-to-r from-bg from-80% to-transparent pr-5 pl-4 text-2xs leading-4 whitespace-nowrap", t.label === "Today" ? "font-medium text-fg" : "text-muted")}>{t.label}</span>
          </span>
        ) : null,
      )}
      <span className="absolute bottom-0 z-20 flex w-0 flex-col" style={{ left: edge(layout.nowX) }}>
        <span className="flex justify-center">
          <span className="rounded-md bg-fg px-2 text-2xs leading-[18px] font-medium text-bg">Now</span>
        </span>
        <span className="h-1 border-l border-fg/55" />
      </span>
    </div>
  );
}
