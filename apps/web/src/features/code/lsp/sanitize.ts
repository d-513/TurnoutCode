// What a language server writes (hover, completion details) is Markdown that becomes HTML in the page.
// The server runs wherever the branch is, in a sandbox maybe, and its output is not trusted: only plain
// structure and text pass, no attributes except a web link's `href`, never a script, style or image.

const TAGS = new Set(["A", "P", "BR", "HR", "CODE", "PRE", "EM", "STRONG", "B", "I", "DEL", "SPAN", "DIV", "UL", "OL", "LI", "BLOCKQUOTE", "H1", "H2", "H3", "H4", "H5", "H6", "TABLE", "THEAD", "TBODY", "TR", "TH", "TD", "SUP", "SUB"]);
/** Colours of highlighted code arrive as classes of our own highlighter (`ͼ…`). */
const CLASS = /^[\wͼ-]{1,40}(\s[\wͼ-]{1,40})*$/;

const safeHref = (href: string) => /^(https?:|mailto:)/i.test(href.trim());

/** Everything of `html` that is on the list, as HTML. */
export function sanitizeHTML(html: string): string {
  const doc = new DOMParser().parseFromString(`<body>${html}`, "text/html");
  const clean = (node: Node, into: Node) => {
    for (const child of Array.from(node.childNodes)) {
      if (child.nodeType === Node.TEXT_NODE) {
        into.appendChild(document.createTextNode(child.textContent ?? ""));
        continue;
      }
      if (child.nodeType !== Node.ELEMENT_NODE) continue;
      const el = child as Element;
      if (!TAGS.has(el.tagName)) {
        // Unknown things lose their tag, not their words, except those that are code or markup of their own.
        if (!/^(SCRIPT|STYLE|IFRAME|OBJECT|EMBED|SVG|MATH|TEMPLATE|NOSCRIPT|FORM|INPUT|BUTTON|TEXTAREA|SELECT|LINK|META|BASE)$/i.test(el.tagName)) clean(el, into);
        continue;
      }
      const out = document.createElement(el.tagName.toLowerCase());
      const cls = el.getAttribute("class");
      if (cls && CLASS.test(cls)) out.setAttribute("class", cls);
      if (el.tagName === "A") {
        const href = el.getAttribute("href") ?? "";
        if (safeHref(href)) {
          out.setAttribute("href", href.trim());
          out.setAttribute("target", "_blank");
          out.setAttribute("rel", "noopener noreferrer");
        }
      }
      clean(el, out);
      into.appendChild(out);
    }
  };
  const box = document.createElement("div");
  clean(doc.body, box);
  return box.innerHTML;
}
