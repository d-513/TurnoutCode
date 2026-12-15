// CSV and TSV as rows of cells (RFC 4180: quoted cells may hold the separator, quotes and line breaks). Pure, tested.

export type Table = { rows: string[][]; /** There were more rows than `max`. */ more: boolean };

/** Tabs for `.tsv`; otherwise whichever of `,` `;` `\t` the first line has most of. */
export function separatorFor(path: string, text: string): string {
  if (/\.tsv$/i.test(path)) return "\t";
  const nl = text.indexOf("\n");
  const first = nl < 0 ? text : text.slice(0, nl);
  const count = (c: string) => first.split(c).length - 1;
  return [",", ";", "\t"].reduce((best, c) => (count(c) > count(best) ? c : best), ",");
}

export function parseCsv(text: string, sep = ",", max = Infinity): Table {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  let i = text.charCodeAt(0) === 0xfeff ? 1 : 0;
  const endRow = () => {
    row.push(cell);
    cell = "";
    rows.push(row);
    row = [];
  };
  for (; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"') {
        if (text[i + 1] === '"') {
          cell += '"';
          i++;
        } else quoted = false;
      } else cell += c;
    } else if (c === '"' && cell === "") quoted = true;
    else if (c === sep) {
      row.push(cell);
      cell = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      endRow();
      if (rows.length > max) break;
    } else cell += c;
  }
  if (cell !== "" || row.length) endRow();
  const more = rows.length > max;
  return { rows: more ? rows.slice(0, max) : rows, more };
}
