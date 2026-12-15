// Turnout's tokens (`index.css`) as hex: Mermaid computes with colours and can't read oklch. Keep in step with index.css.
import type { MermaidConfig } from "mermaid";

const LIGHT = {
  bg: "#fafbfa",
  surface: "#f0f3f1",
  raised: "#ebefec",
  overlay: "#ffffff",
  fg: "#151816",
  muted: "#444946",
  faint: "#5d625e",
  ghost: "#8f9490",
  line: "#e1e2e1",
  lineStrong: "#c7c9c8",
  rails: ["#151816", "#1174b4", "#a14791", "#0b7f7f", "#697720", "#7358c2"],
};
const DARK: typeof LIGHT = {
  bg: "#121413",
  surface: "#0c0e0d",
  raised: "#1c1f1d",
  overlay: "#212422",
  fg: "#ecefed",
  muted: "#b4b8b6",
  faint: "#989d99",
  ghost: "#585c59",
  line: "#2a2c2b",
  lineStrong: "#424543",
  rails: ["#ecefed", "#63b9fe", "#eb8ad7", "#64c3c3", "#abbb67", "#b49cff"],
};

export const FONT_FAMILY = '"Atkinson Hyperlegible Next Variable", ui-sans-serif, system-ui, sans-serif';
/** The size Mermaid lays out with, also for whiteboards made from Mermaid. */
export const MERMAID_FONT_SIZE = 16;

/**
 * Ink on paper: boxes are paper with a ghost line, lines and text ink. Series (pie, git) take the branch colours. The
 * whiteboard's converter reads the same light one (it expects Mermaid's defaults otherwise: mirrored actors, linear curves).
 */
export function mermaidConfig(dark: boolean): MermaidConfig {
  const c = dark ? DARK : LIGHT;
  const series = Object.fromEntries(
    c.rails.slice(1).flatMap((rail, i) => [
      [`pie${i + 1}`, rail],
      [`git${i}`, rail],
      [`gitBranchLabel${i}`, c.bg],
    ]),
  );
  return {
    startOnLoad: false,
    securityLevel: "strict",
    theme: "base",
    darkMode: dark,
    fontFamily: FONT_FAMILY,
    flowchart: { curve: "linear", padding: 12 },
    maxEdges: 500,
    maxTextSize: 50000,
    themeVariables: {
      darkMode: dark,
      fontFamily: FONT_FAMILY,
      fontSize: `${MERMAID_FONT_SIZE}px`,
      background: c.bg,
      textColor: c.fg,
      titleColor: c.fg,
      lineColor: c.muted,
      primaryColor: c.overlay,
      primaryTextColor: c.fg,
      primaryBorderColor: c.ghost,
      secondaryColor: c.surface,
      secondaryTextColor: c.fg,
      secondaryBorderColor: c.ghost,
      tertiaryColor: c.surface,
      tertiaryTextColor: c.fg,
      tertiaryBorderColor: c.lineStrong,
      mainBkg: c.overlay,
      nodeBorder: c.ghost,
      nodeTextColor: c.fg,
      clusterBkg: c.surface,
      clusterBorder: c.lineStrong,
      edgeLabelBackground: c.bg,
      noteBkgColor: c.raised,
      noteTextColor: c.fg,
      noteBorderColor: c.lineStrong,
      actorBkg: c.overlay,
      actorBorder: c.ghost,
      actorTextColor: c.fg,
      actorLineColor: c.lineStrong,
      signalColor: c.fg,
      signalTextColor: c.fg,
      labelBoxBkgColor: c.surface,
      labelBoxBorderColor: c.lineStrong,
      labelTextColor: c.fg,
      loopTextColor: c.muted,
      activationBkgColor: c.raised,
      activationBorderColor: c.ghost,
      sequenceNumberColor: c.bg,
      classText: c.fg,
      stateLabelColor: c.fg,
      altBackground: c.surface,
      pieOpacity: "1",
      pieStrokeColor: c.bg,
      pieOuterStrokeColor: c.lineStrong,
      pieTitleTextColor: c.fg,
      pieSectionTextColor: c.bg,
      pieLegendTextColor: c.fg,
      ...series,
    },
  };
}
