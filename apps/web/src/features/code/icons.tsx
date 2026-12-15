// Icons only the Code page uses, on a 16px grid with 1px lines so they stay sharp at 16px.
import type { ReactNode } from "react";

type P = { size?: number; className?: string };
const Svg = ({ size = 16, className, children }: P & { children: ReactNode }) => (
  <svg aria-hidden width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={size > 16 ? 1.1 : 1.2} strokeLinecap="round" strokeLinejoin="round" className={className}>
    {children}
  </svg>
);

export const IconFile = (p: P) => (
  <Svg {...p}>
    <path d="M9.5 1.5h-6v13h9v-10zM9.5 1.5v3h3" />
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
export const IconCollapse = (p: P) => (
  <Svg {...p}>
    <path d="M5.5 5.5v-3h8v8h-3M2.5 5.5h8v8h-8zM4.5 9.5h4" />
  </Svg>
);
export const IconReload = (p: P) => (
  <Svg {...p}>
    <path d="M13.5 2.5v3h-3M13.2 5.5A5.75 5.75 0 1 0 13.75 8" />
  </Svg>
);
export const IconSplit = (p: P) => (
  <Svg {...p}>
    <path d="M2.5 2.5h11v11h-11zM8 2.5v11" />
  </Svg>
);
export const IconInline = (p: P) => (
  <Svg {...p}>
    <path d="M2.5 2.5h11v11h-11zM2.5 8h11" />
  </Svg>
);
