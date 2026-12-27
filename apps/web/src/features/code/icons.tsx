// Icons only the Code page uses, matching Turnout's 24px / 1.6px rounded stroke style (`components/icons.tsx`).
import type { ReactNode } from "react";

type P = { size?: number; className?: string };
const Svg = ({ size = 15, className, children }: P & { children: ReactNode }) => (
  <svg aria-hidden width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" className={className}>
    {children}
  </svg>
);

export const IconFile = (p: P) => (
  <Svg {...p}>
    <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
    <path d="M14 3v4a1 1 0 0 0 1 1h4" />
  </Svg>
);
export const IconNewFile = (p: P) => (
  <Svg {...p}>
    <path d="M12 20H7a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h7l5 5v3" />
    <path d="M14 4v4a1 1 0 0 0 1 1h4" />
    <path d="M17 15v6M14 18h6" />
  </Svg>
);
export const IconNewFolder = (p: P) => (
  <Svg {...p}>
    <path d="M12 19H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v3" />
    <path d="M17 15v6M14 18h6" />
  </Svg>
);
export const IconCollapse = (p: P) => (
  <Svg {...p}>
    <rect x="4" y="8" width="12" height="12" rx="2" />
    <path d="M8 8V6a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2M7.5 14h5" />
  </Svg>
);
export const IconReload = (p: P) => (
  <Svg {...p}>
    <path d="M20 4v5h-5M19.4 9A8 8 0 1 0 20 12.5" />
  </Svg>
);
export const IconSplit = (p: P) => (
  <Svg {...p}>
    <rect x="3" y="4" width="18" height="16" rx="2.5" />
    <path d="M12 4v16" />
  </Svg>
);
export const IconInline = (p: P) => (
  <Svg {...p}>
    <rect x="3" y="4" width="18" height="16" rx="2.5" />
    <path d="M3 12h18" />
  </Svg>
);
