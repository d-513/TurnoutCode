// A glyph per kind of file, on a 16px grid with thin lines like the Code page's icons. Ink only: the name says the rest.
import type { ReactNode } from "react";
import type { ArtifactKind } from "../../bindings";

type P = { size?: number; className?: string };
const Svg = ({ size = 16, className, children }: P & { children: ReactNode }) => (
  <svg aria-hidden width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={1.2} strokeLinecap="round" strokeLinejoin="round" className={className}>
    {children}
  </svg>
);

/** The sidebar's: sheets on a pile, on the 24px grid of `components/icons`. */
export const IconArtifacts = ({ size = 16, className }: P) => (
  <svg aria-hidden width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" className={className}>
    <path d="M8 3h8l4 4v10a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z" />
    <path d="M16 3v4h4M4 7v13a1 1 0 0 0 1 1h11" />
  </svg>
);

const PAPER = "M9.5 1.5h-6v13h9v-10zM9.5 1.5v3h3";

const KIND: Record<ArtifactKind, ReactNode> = {
  plan: (
    <>
      <path d="M2.5 1.5h11v13h-11z" />
      <path d="m4.75 5 1 1 1.75-2M9 5h2.5M4.75 10l1 1 1.75-2M9 10h2.5" />
    </>
  ),
  markdown: (
    <>
      <path d={PAPER} />
      <path d="M5.5 7.5h5M5.5 9.5h5M5.5 11.5h3" />
    </>
  ),
  text: (
    <>
      <path d={PAPER} />
      <path d="m6 8-1.5 1.5L6 11M10 8l1.5 1.5L10 11" />
    </>
  ),
  html: (
    <>
      <path d="M1.5 2.5h13v11h-13zM1.5 5.5h13" />
      <path d="M3.5 4h.01M5 4h.01" />
    </>
  ),
  whiteboard: (
    <>
      <path d="M2 9.5h5v5H2z" />
      <circle cx="11.5" cy="4.5" r="3" />
      <path d="m7 11.5 3.5-4.5" />
    </>
  ),
  mermaid: (
    <>
      <path d="M5.5 1.5h5v3h-5zM1.5 11.5h5v3h-5zM9.5 11.5h5v3h-5zM8 4.5V8M4 11.5V8h8v3.5" />
    </>
  ),
  image: (
    <>
      <path d="M1.5 2.5h13v11h-13z" />
      <circle cx="5.5" cy="6" r="1.25" />
      <path d="m1.5 11.5 4-3.5 3 2.5 2-1.5 4 3" />
    </>
  ),
  pdf: (
    <>
      <path d={PAPER} />
      <path d="M5.5 12.5v-4h1.25a1.25 1.25 0 0 1 0 2.5H5.5" />
    </>
  ),
  video: (
    <>
      <path d="M1.5 2.5h13v11h-13z" />
      <path d="M6.5 5.5v5l4-2.5z" />
    </>
  ),
  audio: (
    <>
      <path d="M6 12V3.5l7-1.5v8.5" />
      <circle cx="4.25" cy="12" r="1.75" />
      <circle cx="11.25" cy="10.5" r="1.75" />
    </>
  ),
  table: <path d="M1.5 2.5h13v11h-13zM1.5 6h13M1.5 9.75h13M6 2.5v11" />,
  other: <path d={PAPER} />,
};

export const KindGlyph = ({ kind, ...p }: P & { kind: ArtifactKind }) => <Svg {...p}>{KIND[kind]}</Svg>;

export const IconUpload = (p: P) => (
  <Svg {...p}>
    <path d="M8 10.5v-8M4.5 6 8 2.5 11.5 6M2.5 10.5v3h11v-3" />
  </Svg>
);
export const IconDownload = (p: P) => (
  <Svg {...p}>
    <path d="M8 2.5v8M4.5 7 8 10.5 11.5 7M2.5 10.5v3h11v-3" />
  </Svg>
);
export const IconNewFile = (p: P) => (
  <Svg {...p}>
    <path d="M7 14.5H3.5v-13h6l3 3V7M9.5 1.5v3h3M11.5 9.5v5M9 12h5" />
  </Svg>
);
export const IconNewFolder = (p: P) => (
  <Svg {...p}>
    <path d="M7 13.5H1.5v-11h4.25L7.5 4.5h7V7M11.5 9.5v5M9 12h5" />
  </Svg>
);
