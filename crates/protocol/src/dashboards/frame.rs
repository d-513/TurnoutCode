//! The frame a dashboard's page runs in, shared by the Hub (`hub/src/dashboards/view.rs`) and the desktop
//! app (`desktop/src/dashboards.rs`), so both serve the same shell, the same files and the same headers.
//! See `docs/Dashboards.md`, "Page" and "Offline".
//!
//! The page is untrusted (an agent wrote it). It must not read the Hub's cookies or storage, call its API,
//! or reach any other address by any means. Two layers do that:
//! * the **page's** CSP (`sandbox allow-scripts allow-forms`: an origin of its own, and every source limited
//!   to its own path), and
//! * the **shell**, a second document in between whose `frame-src` allows only this dashboard's `web/`.
//!   The frame-src of the parent also governs navigations the framed page starts itself (links,
//!   `location`, `<meta refresh>`), which its own CSP cannot restrict.

use crate::{
    artifacts::normalize_path,
    dashboards::{BACKEND, CLIENT, DIR, MANIFEST, WEB, valid_name},
    ids::ProjectId,
};

/// The shell: frames `web/` and relays messages (`{turnout: 1, type, …}`) between the app and the page.
pub const SHELL_HTML: &str = include_str!("shell.html");

/// How long a view address works at least; it works up to twice as long and stays the same meanwhile,
/// so that browsers can cache what it serves.
pub const VIEW_TTL_MS: i64 = 24 * 3600 * 1000;

// ------------------------------------------------------------------------------------------ tokens

/// `{project}.{name}.{expires}.{mac}`: lets whoever has it read `web/` of one dashboard of one project
/// until `expires`. Names never contain a dot.
pub fn mint(secret: &str, p: ProjectId, name: &str, expires: i64) -> String {
    format!("{p}.{name}.{expires}.{}", mac(secret, p, name, expires))
}

/// The end of the window `now` is in plus one more: what [`mint`] is given.
pub fn expires_at(now: i64) -> i64 {
    (now / VIEW_TTL_MS + 2) * VIEW_TTL_MS
}

fn mac(secret: &str, p: ProjectId, name: &str, expires: i64) -> String {
    let key = blake3::derive_key("turnout 2026 dashboard view urls", secret.as_bytes());
    let mac = blake3::keyed_hash(&key, format!("{p}.{name}.{expires}").as_bytes());
    mac.to_hex()[..32].to_owned()
}

/// The project and dashboard a token is for, while it works.
pub fn check(secret: &str, token: &str, now: i64) -> Option<(ProjectId, String)> {
    let mut parts = token.splitn(4, '.');
    let p: ProjectId = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let expires: i64 = parts.next()?.parse().ok()?;
    let given = parts.next()?;
    if !valid_name(name) || expires <= now {
        return None;
    }
    let want = mac(secret, p, name, expires);
    // Both are hex of one length: compare without stopping at the first difference.
    let same = given.len() == want.len()
        && given
            .bytes()
            .zip(want.bytes())
            .fold(0u8, |d, (a, b)| d | (a ^ b))
            == 0;
    same.then(|| (p, name.to_owned()))
}

// ------------------------------------------------------------------------------------------ files

/// What a path under `web/` is.
#[derive(Debug, PartialEq, Eq)]
pub enum WebFile {
    /// `web/turnout.js`: always [`crate::dashboards::CLIENT_JS`], whatever the folder holds.
    Client,
    /// This file of the project's artifacts.
    Artifact(String),
}

/// What `web/<rel>` of dashboard `name` is. `None`: not a path inside `web/` (`..`, `.git`, odd
/// characters, another folder). `rel` is already decoded; `""` and a trailing `/` mean `index.html`.
pub fn resolve(name: &str, rel: &str) -> Option<WebFile> {
    if !valid_name(name) {
        return None;
    }
    let rel = rel.replace('\\', "/");
    let rel = if rel.is_empty() || rel.ends_with('/') {
        format!("{rel}index.html")
    } else {
        rel
    };
    // `normalize_path` refuses `..`, a leading `/` and anything a file system can't hold everywhere.
    let rel = normalize_path(&rel)?;
    if rel.eq_ignore_ascii_case(CLIENT) {
        return Some(WebFile::Client);
    }
    Some(WebFile::Artifact(format!("{DIR}/{name}/{WEB}/{rel}")))
}

/// Never served: the dashboard's own files that are not the page's.
pub fn is_private(rel: &str) -> bool {
    rel == MANIFEST || rel == BACKEND
}

// -------------------------------------------------------------------------------------------- CSP

/// How the browser reaches the shell: its own path as CSP sources, `scheme://host:port/path/`.
/// WebKit doesn't match a source without a scheme in a sandboxed document (it has no origin), so a
/// scheme is always written; where the Hub can't tell which one the browser used (a proxy ends TLS),
/// both of the same host and path are given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own(Vec<String>);

impl Own {
    /// `None` when the host or the path holds anything a CSP source could be tricked by. `scheme`: the
    /// one the browser used, if known (the app's own scheme, `http`, `https`).
    pub fn new(scheme: Option<&str>, host: &str, path: &str) -> Option<Own> {
        let host_ok = !host.is_empty()
            && host.len() <= 255
            && !host.starts_with(['.', '-', ':'])
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
            && host.bytes().filter(|b| *b == b':').count() <= 1;
        let path_ok = path.starts_with('/')
            && path.ends_with('/')
            && !path.contains("//")
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_'));
        let schemes = match scheme {
            Some(s)
                if !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) =>
            {
                vec![s]
            }
            Some(_) => return None,
            None => vec!["http", "https"],
        };
        (host_ok && path_ok).then(|| {
            Own(schemes
                .iter()
                .map(|s| format!("{s}://{host}{path}"))
                .collect())
        })
    }

    /// The sources of `<path><rest>`, for a source list.
    fn sources(&self, rest: &str) -> String {
        self.0
            .iter()
            .map(|o| format!("{o}{rest}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The shell's CSP. `own`: where the shell is ([`Own`]); it may frame only `web/` there. Without it (the
/// address isn't known) it frames anything of its origin, which only the shell's own code does.
pub fn shell_csp(own: Option<&Own>) -> String {
    let frames = own.map_or_else(|| "'self'".to_owned(), |o| o.sources("web/"));
    format!(
        "sandbox allow-scripts allow-forms; default-src 'none'; script-src 'unsafe-inline'; \
         style-src 'unsafe-inline'; frame-src {frames}; form-action 'none'; base-uri 'none'; \
         object-src 'none'"
    )
}

/// The page's CSP: an origin of its own (sandbox), and everything only from `web/` of [`Own`], `data:`,
/// `blob:` and inline. No address outside it can be loaded, fetched, framed, submitted to or navigated
/// to; without `own` there is no network at all.
pub fn page_csp(own: Option<&Own>) -> String {
    let only = own.map_or_else(|| "'none'".to_owned(), |o| o.sources("web/"));
    let own = own
        .map(|o| format!("{} ", o.sources("web/")))
        .unwrap_or_default();
    format!(
        "sandbox allow-scripts allow-forms; default-src 'none'; \
         script-src {own}'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval' blob: data:; \
         style-src {own}'unsafe-inline' data:; img-src {own}data: blob:; font-src {own}data: blob:; \
         media-src {own}data: blob:; connect-src {own}data: blob:; worker-src {own}blob:; \
         frame-src {only}; form-action {only}; base-uri {only}; object-src 'none'; manifest-src 'none'"
    )
}

/// What a response carries, besides its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Shell,
    Page,
}

/// The page's `Connection-Allowlist` (Chromium; others ignore it): which addresses anything the page
/// starts may connect to, `web/` of [`Own`] only. A CSP can't say it for what it doesn't govern: WebRTC
/// (TURN/STUN), `rel=prerender` (sent with the target's cookies, also to the Hub itself) and preconnect
/// all reach any address under CSP alone, and none does under this header (measured, Chromium 159).
/// Without an address the page may reach the origin it came from. Not on the shell: a header there
/// doesn't apply to the frame it embeds.
pub fn page_allowlist(own: Option<&Own>) -> String {
    own.map_or_else(
        || "(response-origin)".to_owned(),
        |o| {
            let list: Vec<String> = o.0.iter().map(|w| format!("\"{w}web/*\"")).collect();
            format!("({})", list.join(" "))
        },
    )
}

/// The headers of a response for the shell or a file of the page. `csp` is [`shell_csp`] / [`page_csp`],
/// `allowlist` [`page_allowlist`] (only used for the page).
pub fn headers(
    part: Part,
    csp: &str,
    allowlist: &str,
    etag: &str,
    mime: &str,
) -> Vec<(&'static str, String)> {
    let mut h = vec![
        ("Content-Type", mime.to_owned()),
        ("ETag", etag.to_owned()),
        ("Cache-Control", "private, no-cache".to_owned()),
        ("X-Content-Type-Options", "nosniff".to_owned()),
        ("Referrer-Policy", "no-referrer".to_owned()),
        // No hint of an address for the browser to look up before the CSP is asked.
        ("X-DNS-Prefetch-Control", "off".to_owned()),
        ("Permissions-Policy", PERMISSIONS.to_owned()),
    ];
    // Chromium shows no PDF in a sandboxed document; a PDF's own scripts don't run with a page's origin.
    if mime != "application/pdf" {
        h.push(("Content-Security-Policy", csp.to_owned()));
    }
    if part == Part::Page {
        // Module scripts and fetches come from the page's opaque origin.
        h.push(("Access-Control-Allow-Origin", "*".to_owned()));
        h.push(("Cross-Origin-Resource-Policy", "cross-origin".to_owned()));
        h.push(("Connection-Allowlist", allowlist.to_owned()));
    }
    h
}

/// Nothing a page could ask the user for, or reach out with, from here.
const PERMISSIONS: &str = "accelerometer=(), camera=(), display-capture=(), geolocation=(), \
    gyroscope=(), hid=(), magnetometer=(), microphone=(), midi=(), payment=(), serial=(), usb=(), \
    clipboard-read=(), clipboard-write=(), publickey-credentials-get=(), screen-wake-lock=()";

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> ProjectId {
        ProjectId::new()
    }

    #[test]
    fn tokens_are_for_one_project_and_one_dashboard() {
        let (p, q) = (project(), project());
        let exp = expires_at(1000);
        assert!(exp >= 1000 + VIEW_TTL_MS);
        let t = mint("k", p, "fan-out", exp);
        assert_eq!(check("k", &t, 1000), Some((p, "fan-out".to_owned())));
        // Stable within a window, so a cache keeps working.
        assert_eq!(mint("k", p, "fan-out", expires_at(2000)), t);
        // Ends.
        assert_eq!(check("k", &t, exp), None);
        // Another key, another dashboard, another project, a forged mac or expiry.
        assert_eq!(check("other", &t, 1000), None);
        let other_name = t.replacen(".fan-out.", ".fan-in.", 1);
        assert_eq!(check("k", &other_name, 1000), None);
        let other_project = t.replacen(&p.to_string(), &q.to_string(), 1);
        assert_eq!(check("k", &other_project, 1000), None);
        let longer = t.replacen(&format!(".{exp}."), &format!(".{}.", exp + 1), 1);
        assert_eq!(check("k", &longer, 1000), None);
        for bad in [
            "",
            ".",
            "a.b.c.d",
            &format!("{p}..{exp}.x"),
            &format!("{p}.Fan.{exp}.x"),
        ] {
            assert_eq!(check("k", bad, 1000), None, "{bad}");
        }
        // An artifacts view token is not a dashboard's.
        assert_eq!(
            check("k", &format!("{p}.{exp}.{}", "0".repeat(32)), 1000),
            None
        );
        // Short or long macs of the right prefix fail without a panic.
        assert_eq!(check("k", &t[..t.len() - 3], 1000), None);
        assert_eq!(check("k", &format!("{t}0"), 1000), None);
    }

    #[test]
    fn only_web_is_served() {
        use WebFile::*;
        let a = |p: &str| Some(Artifact(p.to_owned()));
        assert_eq!(resolve("d", ""), a("dashboards/d/web/index.html"));
        assert_eq!(resolve("d", "index.html"), a("dashboards/d/web/index.html"));
        assert_eq!(resolve("d", "sub/"), a("dashboards/d/web/sub/index.html"));
        assert_eq!(resolve("d", "js/app.mjs"), a("dashboards/d/web/js/app.mjs"));
        assert_eq!(resolve("d", "./a//b.css"), a("dashboards/d/web/a/b.css"));
        // Always ours, whatever the case or the way it's written.
        for c in [
            "turnout.js",
            "Turnout.JS",
            "./turnout.js",
            "a/../turnout.js",
        ] {
            let want = if c.contains("..") { None } else { Some(Client) };
            assert_eq!(resolve("d", c), want, "{c}");
        }
        assert_eq!(
            resolve("d", "sub/turnout.js"),
            a("dashboards/d/web/sub/turnout.js")
        );
        // Out of web/, other dashboards, odd names.
        for bad in [
            "../dashboard.toml",
            "../backend.js",
            "../../e/web/index.html",
            "..",
            "/etc/passwd",
            "a/../../b",
            "a\\..\\..\\backend.js",
            "%2e%2e/backend.js".replace("%2e", ".").as_str(),
            ".git/config",
            "a/.git/config",
            "c:/x",
            "a\0b",
            "a\nb",
        ] {
            assert_eq!(resolve("d", bad), None, "{bad:?}");
        }
        for name in ["", "..", "a/b", "A", "a.b", "-a"] {
            assert_eq!(resolve(name, "index.html"), None, "{name:?}");
        }
        assert!(is_private("dashboard.toml") && is_private("backend.js") && !is_private("a.js"));
    }

    #[test]
    fn own_sources_refuse_anything_that_could_widen_a_policy() {
        let own = Own::new(None, "127.0.0.1:7878", "/api/v1/dashboards/view/T/").unwrap();
        assert_eq!(
            own.sources("web/"),
            "http://127.0.0.1:7878/api/v1/dashboards/view/T/web/ https://127.0.0.1:7878/api/v1/dashboards/view/T/web/"
        );
        assert_eq!(
            Own::new(Some("dashboard"), "localhost", "/T/")
                .unwrap()
                .sources(""),
            "dashboard://localhost/T/"
        );
        for host in [
            "",
            "a b",
            "a;b",
            "a,b",
            "a'b",
            "*",
            "*.x",
            "a/b",
            "a:1:2",
            "[::1]:1",
            "x\r\ny",
            "a.b.c.d:80 evil.com",
        ] {
            assert_eq!(Own::new(None, host, "/x/"), None, "{host:?}");
        }
        for path in [
            "x/",
            "/x",
            "/x;y/",
            "/x y/",
            "//x/",
            "/x/ evil.com/",
            "/'x'/",
        ] {
            assert_eq!(Own::new(None, "h", path), None, "{path:?}");
        }
        assert_eq!(Own::new(Some("a b"), "h", "/x/"), None);
        assert_eq!(Own::new(Some(""), "h", "/x/"), None);
    }

    #[test]
    fn policies_keep_the_page_on_its_own_path() {
        let own = Own::new(None, "hub.lan:7878", "/api/v1/dashboards/view/T/").unwrap();
        let page = page_csp(Some(&own));
        let shell = shell_csp(Some(&own));
        let w = "http://hub.lan:7878/api/v1/dashboards/view/T/web/ https://hub.lan:7878/api/v1/dashboards/view/T/web/";
        assert!(page.starts_with("sandbox allow-scripts allow-forms;"));
        assert!(!page.contains("allow-same-origin") && !page.contains("allow-popups"));
        assert!(!page.contains("allow-top-navigation") && !page.contains("allow-modals"));
        for d in [
            "connect-src",
            "img-src",
            "frame-src",
            "form-action",
            "base-uri",
            "font-src",
        ] {
            let start = page.find(&format!("{d} ")).unwrap_or_else(|| panic!("{d}"));
            let part = &page[start..page[start..].find(';').map_or(page.len(), |e| start + e)];
            assert!(part.contains(w), "{part}");
            // Never a bare host, a wildcard or 'self' (the Hub's API is at its origin).
            assert!(!part.contains('*') && !part.contains("'self'"), "{part}");
        }
        assert!(page.contains("default-src 'none'") && page.contains("object-src 'none'"));
        assert!(
            shell.contains(&format!("frame-src {w};"))
                && shell.starts_with("sandbox allow-scripts allow-forms;")
        );
        assert!(!shell.contains("connect-src") && shell.contains("default-src 'none'"));
        // Without an address: no network at all for the page.
        let blind = page_csp(None);
        assert!(!blind.contains("'self'") && !blind.contains("http"));
        assert!(blind.contains("connect-src data: blob:;") && blind.contains("frame-src 'none';"));
        assert!(shell_csp(None).contains("frame-src 'self';"));
    }

    #[test]
    fn headers_say_what_each_response_is() {
        let h = |part, csp: &str, mime| headers(part, csp, "(response-origin)", "\"x\"", mime);
        let get = |h: &Vec<(&str, String)>, k: &str| {
            h.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
        };
        let page = h(Part::Page, "csp", "text/javascript");
        assert_eq!(
            get(&page, "Content-Security-Policy").as_deref(),
            Some("csp")
        );
        assert_eq!(
            get(&page, "Access-Control-Allow-Origin").as_deref(),
            Some("*")
        );
        assert_eq!(
            get(&page, "X-Content-Type-Options").as_deref(),
            Some("nosniff")
        );
        assert_eq!(get(&page, "X-DNS-Prefetch-Control").as_deref(), Some("off"));
        assert_eq!(
            get(&page, "Connection-Allowlist").as_deref(),
            Some("(response-origin)")
        );
        let shell = h(Part::Shell, "csp", "text/html");
        assert_eq!(get(&shell, "Access-Control-Allow-Origin"), None);
        assert_eq!(get(&shell, "Connection-Allowlist"), None);
        let own = Own::new(None, "hub.lan:7878", "/api/v1/dashboards/view/T/").unwrap();
        assert_eq!(
            page_allowlist(Some(&own)),
            "(\"http://hub.lan:7878/api/v1/dashboards/view/T/web/*\" \"https://hub.lan:7878/api/v1/dashboards/view/T/web/*\")"
        );
        assert_eq!(page_allowlist(None), "(response-origin)");
        let pdf = h(Part::Page, "csp", "application/pdf");
        assert_eq!(get(&pdf, "Content-Security-Policy"), None);
    }

    #[test]
    fn the_shell_and_the_client_are_ours() {
        assert!(SHELL_HTML.contains("frame.src = \"web/\""));
        assert!(SHELL_HTML.contains("e.source === frame.contentWindow"));
        assert!(crate::dashboards::CLIENT_JS.contains("window.turnout = turnout"));
        // Nothing of a page is ever put into the shell.
        assert!(!SHELL_HTML.contains("{{") && !SHELL_HTML.contains("innerHTML"));
    }
}
