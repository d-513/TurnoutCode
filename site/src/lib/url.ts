/**
 * Base-path helpers for GitHub Pages and subpath deployments.
 *
 * Uses Astro/Vite's `import.meta.env.BASE_URL` so every internal route, anchor,
 * and public asset resolves identically whether `base` is `"/"` or `"/TurnoutCode"`.
 */

const rawBase = import.meta.env.BASE_URL || "/";
const normalizedBase = rawBase === "/" ? "" : rawBase.replace(/\/+$/, "");

/**
 * Prefix a site-relative path with the configured Astro `base`.
 *
 * Examples with `base = "/"`:
 *   href("/")                  -> "/"
 *   href("/docs/deployment")   -> "/docs/deployment"
 *   href("/#signal-diagram")   -> "/#signal-diagram"
 *   href("/favicon.svg")       -> "/favicon.svg"
 *
 * Examples with `base = "/TurnoutCode"` (or `"/TurnoutCode/"`):
 *   href("/")                  -> "/TurnoutCode/"
 *   href("/docs/deployment")   -> "/TurnoutCode/docs/deployment"
 *   href("/#signal-diagram")   -> "/TurnoutCode/#signal-diagram"
 *   href("/favicon.svg")       -> "/TurnoutCode/favicon.svg"
 */
export function href(path: string): string {
  if (!path || path.startsWith("#") || /^[a-z][a-z0-9+.-]*:/i.test(path)) {
    return path;
  }
  const clean = path.startsWith("/") ? path : `/${path}`;
  if (!normalizedBase) {
    return clean;
  }
  if (clean === "/") {
    return `${normalizedBase}/`;
  }
  return `${normalizedBase}${clean}`;
}

/**
 * Strip the configured `base` and any trailing slash from a URL pathname
 * so active-link comparisons work against canonical routes like `"/docs/deployment"`.
 */
export function stripBase(pathname: string): string {
  let stripped = pathname;
  if (normalizedBase && stripped.startsWith(normalizedBase)) {
    const rest = stripped.slice(normalizedBase.length);
    if (rest === "" || rest.startsWith("/")) {
      stripped = rest || "/";
    }
  }
  return stripped.replace(/\/+$/, "") || "/";
}
