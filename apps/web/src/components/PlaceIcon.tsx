// The one icon of each place (`lib/places.ts`), the same wherever a place is offered: the place switch under the top
// bar, the phone's bottom bar, the sidebar's project places and the palette.
import type { ReactElement } from "react";
import { IconArtifacts } from "../features/artifacts/glyphs";
import type { Place } from "../lib/places";
import { IconApp, IconChat, IconCode, IconCodeGraph, IconDashboard, IconGraph, IconTerminal, type IconProps } from "./icons";

const ICONS: Record<Place, (p: IconProps) => ReactElement> = {
  chat: IconChat,
  code: IconCode,
  terminal: IconTerminal,
  app: IconApp,
  timeline: IconGraph,
  artifacts: IconArtifacts,
  dashboards: IconDashboard,
  codegraph: IconCodeGraph,
};

export function PlaceIcon({ place, ...rest }: IconProps & { place: Place }) {
  const Icon = ICONS[place];
  return <Icon {...rest} />;
}
