// Makes every icon file from mark.svg (`make icons`). Needs rsvg-convert, which the make target brings.
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const at = (p) => new URL(`../${p}`, import.meta.url);
const INK = "#09090b";
const PAPER = "#fafafa";

const glyph = /<svg[^>]*>([\s\S]*)<\/svg>/.exec(readFileSync(at("brand/mark.svg"), "utf8"))[1].trim();
// What the mark covers of its 24 units, round line ends included.
const BOX = { x: 6.875, y: 1.875, w: 12.525, h: 20.25 };

/** The mark, `h` high, centred in a square of `size`. */
function mark(size, h, color) {
  const k = h / BOX.h;
  const x = (size - BOX.w * k) / 2 - BOX.x * k;
  const y = (size - h) / 2 - BOX.y * k;
  return `<g transform="translate(${x.toFixed(2)} ${y.toFixed(2)}) scale(${k.toFixed(4)})" color="${color}" fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round">${glyph}</g>`;
}

/** Apple's icon shape (a superellipse), `w` wide, centred in a square of `size`. */
function squircle(size, w) {
  const pow = (v) => Math.sign(v) * Math.abs(v) ** (2 / 5);
  const points = Array.from({ length: 180 }, (_, i) => {
    const a = (i / 90) * Math.PI;
    return [Math.cos(a), Math.sin(a)].map((v) => (size / 2 + (w / 2) * pow(v)).toFixed(1)).join(" ");
  });
  return `M${points.join("L")}Z`;
}

const svg = (size, body) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size} ${size}">${body}</svg>\n`;

// macOS draws icons as they are: 824 of 1024 units for the tile, the rest is air and shadow.
const icon = svg(
  1024,
  `<defs><filter id="s" x="-20%" y="-20%" width="140%" height="140%"><feDropShadow dx="0" dy="10" stdDeviation="12" flood-opacity="0.3"/></filter></defs>` +
    `<path d="${squircle(1024, 824)}" fill="${PAPER}" filter="url(#s)"/>${mark(1024, 470, INK)}`,
);
// Android may cut away all but the middle 80%.
const full = svg(1024, `<rect width="1024" height="1024" fill="${PAPER}"/>${mark(1024, 500, INK)}`);
// Browser tabs have no room for air.
const favicon = svg(32, `<rect width="32" height="32" rx="7" fill="${PAPER}"/>${mark(32, 21, INK)}`);
// Menu bar: a template image, which macOS colours itself.
const tray = svg(44, mark(44, 32, "#000"));

const png = (source, size) => execFileSync("rsvg-convert", ["-w", String(size), "-h", String(size)], { input: source });

/** An .icns is a list of PNGs, each with a four-letter type that says its size. */
function icns(source) {
  const sizes = { ic11: 32, ic12: 64, ic07: 128, ic13: 256, ic08: 256, ic14: 512, ic09: 512, ic10: 1024 };
  const chunk = (type, data) => {
    const head = Buffer.alloc(8);
    head.write(type, "latin1");
    head.writeUInt32BE(data.length + 8, 4);
    return Buffer.concat([head, data]);
  };
  return chunk("icns", Buffer.concat(Object.entries(sizes).map(([type, size]) => chunk(type, png(source, size)))));
}

const files = {
  "brand/icon.svg": icon,
  "brand/icon-full.svg": full,
  "brand/icon-1024.png": png(icon, 1024),
  "crates/desktop/icons/icon.icns": icns(icon),
  "crates/desktop/icons/icon.png": png(icon, 256),
  "crates/desktop/icons/tray.png": png(tray, 44),
  "apps/web/public/favicon.svg": favicon,
  "apps/web/public/icon.svg": icon,
  "apps/web/public/icon-maskable.svg": full,
  "apps/web/public/apple-touch-icon.png": png(full, 180),
  // Android and Chrome install from PNGs: the tile as it is, and the full square for the shapes Android cuts.
  "apps/web/public/icon-192.png": png(icon, 192),
  "apps/web/public/icon-512.png": png(icon, 512),
  "apps/web/public/icon-maskable-192.png": png(full, 192),
  "apps/web/public/icon-maskable-512.png": png(full, 512),
};
for (const [path, data] of Object.entries(files)) {
  writeFileSync(at(path), data);
  console.log(path);
}
