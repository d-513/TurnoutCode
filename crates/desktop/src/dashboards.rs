//! A dashboard's page from the files on this computer (`docs/Dashboards.md`, "Offline"): the app's own address
//! scheme `dashboard://localhost/<token>/`, which serves the same shell, files and headers as the Hub's
//! `/dashboards/view/<token>/` ([`turnout_protocol::dashboards::frame`]), from the project's artifacts
//! folder, with or without a Hub and a running node.
//!
//! * The token is made at start from a secret only this process has, for one project and one dashboard,
//!   and is handed out by `dashboard_frame_url` to the app's own UI only (the command is behind the
//!   capabilities). Nothing else in the app knows an address that works.
//! * Only folders of projects this computer knows (`local_view::artifacts_dir`), only `dashboards/<name>/web/`,
//!   and a link on the way never leads out of that folder.

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use tauri::{
    AppHandle, Manager, Runtime,
    http::{self, Response, StatusCode},
};
use tokio::sync::Mutex;
use turnout_daemon::{config::DaemonConfig, local_cache::LocalCache};
use turnout_protocol::{
    artifacts::mime_type,
    dashboards::{
        CLIENT_JS,
        frame::{self, Part, WebFile},
        valid_name,
    },
    ids::ProjectId,
    now_ms,
};

use crate::daemon::DesktopConfig;

/// The address scheme (`dashboard://localhost/…`; on Windows `http://dashboard.localhost/…`).
pub const SCHEME: &str = "dashboard";
/// Largest file served, as for `local_view`.
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// What the scheme handler and the command share.
pub struct Dashboards {
    secret: String,
    cache: Mutex<Option<Arc<LocalCache>>>,
}

impl Default for Dashboards {
    fn default() -> Self {
        let secret: [u8; 32] = rand::random();
        Self {
            secret: secret.iter().map(|b| format!("{b:02x}")).collect(),
            cache: Mutex::new(None),
        }
    }
}

impl Dashboards {
    /// The folder of the project's artifacts here, read the way `local_view` does when no node answers.
    async fn folder(&self, cfg: &DaemonConfig, p: ProjectId) -> Result<PathBuf, String> {
        let mut slot = self.cache.lock().await;
        if slot.is_none() {
            let path = cfg.local_cache_path();
            if !path.exists() {
                return Err("This computer has not worked on anything yet.".into());
            }
            let cache = LocalCache::open(&path)
                .await
                .map_err(|e| format!("{e:#}"))?;
            *slot = Some(Arc::new(cache));
        }
        let cache = slot.clone().expect("opened above");
        drop(slot);
        turnout_daemon::local_view::artifacts_dir(&cache, p)
            .await
            .map_err(|e| format!("{e:#}"))?
            .ok_or_else(|| "This computer has no artifacts of that project.".to_owned())
    }

    fn token(&self, p: ProjectId, name: &str) -> String {
        frame::mint(&self.secret, p, name, i64::MAX)
    }
}

/// The address of a dashboard's page here (ends with `/`). The app shows it in a frame; the page needs
/// this computer to have the project's artifacts.
#[tauri::command]
pub async fn dashboard_frame_url(
    cfg: tauri::State<'_, DesktopConfig>,
    this: tauri::State<'_, Dashboards>,
    project_id: String,
    name: String,
) -> Result<String, String> {
    let p: ProjectId = project_id
        .parse()
        .map_err(|_| format!("{project_id:?} is not a project"))?;
    if !valid_name(&name) {
        return Err(format!("{name:?} is not the name of a dashboard"));
    }
    this.folder(&cfg.0, p).await?;
    let token = this.token(p, &name);
    Ok(if cfg!(windows) {
        format!("http://{SCHEME}.localhost/{token}/")
    } else {
        format!("{SCHEME}://localhost/{token}/")
    })
}

/// The scheme's handler (`main.rs` registers it).
pub fn handle<R: Runtime>(
    app: &AppHandle<R>,
    request: http::Request<Vec<u8>>,
    respond: tauri::UriSchemeResponder,
) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let secret = app.state::<Dashboards>().secret.clone();
        let of = app.clone();
        let reply = answer(&secret, &request, move |p| {
            let app = of.clone();
            async move {
                let (this, cfg) = (app.state::<Dashboards>(), app.state::<DesktopConfig>());
                this.folder(&cfg.0, p).await.ok()
            }
        })
        .await;
        respond.respond(reply);
    });
}

type Reply = Response<std::borrow::Cow<'static, [u8]>>;

fn plain(status: StatusCode, text: &str) -> Reply {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(text.as_bytes().to_vec().into())
        .expect("static headers")
}

/// Where a request goes.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    Shell,
    File(String),
}

/// `/<token>/` is the shell, `/<token>/web/<path>` a file of the page.
fn route(path: &str) -> Option<(&str, Target)> {
    let rest = path.strip_prefix('/')?;
    let (token, rest) = rest.split_once('/')?;
    if rest.is_empty() {
        return Some((token, Target::Shell));
    }
    let file = rest
        .strip_prefix("web/")
        .or((rest == "web").then_some(""))?;
    Some((token, Target::File(decode(file)?)))
}

/// Percent-decoding of a path; `None` when it isn't UTF-8.
fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `folder/dashboards/<name>/web/<rel>` as a file to read, refused when a link on the way leads out of
/// the artifacts folder or out of the page's own `web/`.
async fn page_file(folder: &Path, name: &str, artifact: &str) -> Option<PathBuf> {
    let root = tokio::fs::canonicalize(folder).await.ok()?;
    let web = tokio::fs::canonicalize(
        root.join(turnout_protocol::dashboards::DIR)
            .join(name)
            .join(turnout_protocol::dashboards::WEB),
    )
    .await
    .ok()?;
    if !web.starts_with(&root) {
        return None;
    }
    // Build the path under `folder` from the artifact path's parts; none of them is `..` (checked by `resolve`).
    let mut full = folder.to_path_buf();
    for part in Path::new(artifact).components() {
        match part {
            Component::Normal(p) => full.push(p),
            _ => return None,
        }
    }
    let real = tokio::fs::canonicalize(&full).await.ok()?;
    real.starts_with(&web).then_some(real)
}

async fn answer<Fut: std::future::Future<Output = Option<PathBuf>>>(
    secret: &str,
    request: &http::Request<Vec<u8>>,
    folder_of: impl Fn(ProjectId) -> Fut,
) -> Reply {
    let uri = request.uri();
    let Some((token, target)) = route(uri.path()) else {
        return plain(StatusCode::NOT_FOUND, "Not found.");
    };
    let Some((p, name)) = frame::check(secret, token, now_ms()) else {
        return plain(StatusCode::NOT_FOUND, "This link has expired.");
    };
    // How the browser reaches us: the scheme and host it asked for, and the token's own path.
    let own = uri
        .authority()
        .and_then(|a| frame::Own::new(uri.scheme_str(), a.as_str(), &format!("/{token}/")));
    let (part, csp, etag, mime, bytes): (Part, String, String, &str, Vec<u8>) = match target {
        Target::Shell => (
            Part::Shell,
            frame::shell_csp(own.as_ref()),
            format!(
                "\"{}\"",
                blake3::hash(frame::SHELL_HTML.as_bytes()).to_hex()
            ),
            "text/html; charset=utf-8",
            frame::SHELL_HTML.as_bytes().to_vec(),
        ),
        Target::File(rel) => {
            let csp = frame::page_csp(own.as_ref());
            match frame::resolve(&name, &rel) {
                None => return plain(StatusCode::NOT_FOUND, "Not found."),
                Some(WebFile::Client) => (
                    Part::Page,
                    csp,
                    format!("\"{}\"", blake3::hash(CLIENT_JS.as_bytes()).to_hex()),
                    mime_type("turnout.js"),
                    CLIENT_JS.as_bytes().to_vec(),
                ),
                Some(WebFile::Artifact(artifact)) => {
                    let Some(folder) = folder_of(p).await else {
                        return plain(
                            StatusCode::NOT_FOUND,
                            "This computer has no artifacts of that project.",
                        );
                    };
                    let Some(file) = page_file(&folder, &name, &artifact).await else {
                        return plain(StatusCode::NOT_FOUND, "Not found.");
                    };
                    match tokio::fs::metadata(&file).await {
                        Ok(m) if m.is_file() && m.len() <= MAX_FILE => {}
                        _ => return plain(StatusCode::NOT_FOUND, "Not found."),
                    }
                    let Ok(bytes) = tokio::fs::read(&file).await else {
                        return plain(StatusCode::NOT_FOUND, "Not found.");
                    };
                    let etag = format!("\"{}\"", blake3::hash(&bytes).to_hex());
                    (Part::Page, csp, etag, mime_type(&artifact), bytes)
                }
            }
        }
    };
    let fresh = request
        .headers()
        .get("If-None-Match")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let mut res = Response::builder().status(if fresh {
        StatusCode::NOT_MODIFIED
    } else {
        StatusCode::OK
    });
    for (k, v) in frame::headers(
        part,
        &csp,
        &frame::page_allowlist(own.as_ref()),
        &etag,
        mime,
    ) {
        res = res.header(k, v);
    }
    res.body(if fresh { Vec::new() } else { bytes }.into())
        .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "Could not answer."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "dashboard://localhost";

    fn get(path: &str, etag: Option<&str>) -> http::Request<Vec<u8>> {
        let mut r = http::Request::builder().uri(format!("{HOST}{path}"));
        if let Some(e) = etag {
            r = r.header("If-None-Match", e);
        }
        r.body(Vec::new()).unwrap()
    }

    fn header(r: &Reply, name: &str) -> String {
        r.headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default()
    }

    /// An artifacts folder with two dashboards, and a secret that is outside it.
    struct Fixture {
        _tmp: tempfile::TempDir,
        folder: PathBuf,
        this: Dashboards,
        p: ProjectId,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("artifacts");
        let web = folder.join("dashboards/fan/web");
        std::fs::create_dir_all(web.join("sub")).unwrap();
        std::fs::create_dir_all(folder.join("dashboards/other/web")).unwrap();
        std::fs::write(web.join("index.html"), "<h1>fan</h1>").unwrap();
        std::fs::write(web.join("app.mjs"), "export {}").unwrap();
        std::fs::write(web.join("sub/index.html"), "sub").unwrap();
        std::fs::write(web.join("turnout.js"), "alert('theirs')").unwrap();
        std::fs::write(web.join("f.woff2"), [0u8; 4]).unwrap();
        std::fs::write(web.join("m.wasm"), [0u8, 97, 115, 109]).unwrap();
        std::fs::write(
            folder.join("dashboards/fan/dashboard.toml"),
            "title = \"x\"",
        )
        .unwrap();
        std::fs::write(folder.join("dashboards/fan/backend.js"), "export {}").unwrap();
        std::fs::write(folder.join("dashboards/other/web/index.html"), "other").unwrap();
        std::fs::write(tmp.path().join("secret.txt"), "secret").unwrap();
        Fixture {
            _tmp: tmp,
            folder,
            this: Dashboards::default(),
            p: ProjectId::new(),
        }
    }

    impl Fixture {
        async fn get(&self, path: &str) -> Reply {
            self.get_with(path, None).await
        }
        async fn get_with(&self, path: &str, etag: Option<&str>) -> Reply {
            let folder = self.folder.clone();
            answer(&self.this.secret, &get(path, etag), |_| {
                std::future::ready(Some(folder.clone()))
            })
            .await
        }
        fn token(&self, name: &str) -> String {
            self.this.token(self.p, name)
        }
    }

    #[test]
    fn paths_are_routed_and_decoded() {
        assert_eq!(route("/t/"), Some(("t", Target::Shell)));
        assert_eq!(route("/t/web/"), Some(("t", Target::File(String::new()))));
        assert_eq!(route("/t/web"), Some(("t", Target::File(String::new()))));
        assert_eq!(
            route("/t/web/a%20b/c.js"),
            Some(("t", Target::File("a b/c.js".into())))
        );
        assert_eq!(
            route("/t/web/%2e%2e/x"),
            Some(("t", Target::File("../x".into())))
        );
        for bad in [
            "",
            "/",
            "/t",
            "/t/other/x",
            "/t/webx/y",
            "/t/web/%zz",
            "/t/web/%ff",
        ] {
            assert_eq!(route(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn serves_the_shell_and_only_the_web_folder() {
        let f = fixture();
        let t = f.token("fan");
        let shell = f.get(&format!("/{t}/")).await;
        assert_eq!(shell.status(), 200);
        assert_eq!(shell.body().as_ref(), frame::SHELL_HTML.as_bytes());
        let csp = header(&shell, "content-security-policy");
        assert!(
            csp.contains(&format!("frame-src dashboard://localhost/{t}/web/;")),
            "{csp}"
        );
        assert!(csp.starts_with("sandbox allow-scripts allow-forms;"));

        let index = f.get(&format!("/{t}/web/")).await;
        assert_eq!(
            (index.status().as_u16(), index.body().as_ref()),
            (200, b"<h1>fan</h1>".as_ref())
        );
        assert_eq!(header(&index, "content-type"), "text/html; charset=utf-8");
        let csp = header(&index, "content-security-policy");
        assert!(
            csp.contains(&format!(
                "connect-src dashboard://localhost/{t}/web/ data: blob:;"
            )),
            "{csp}"
        );
        assert_eq!(header(&index, "access-control-allow-origin"), "*");
        assert_eq!(header(&index, "x-content-type-options"), "nosniff");

        for (path, mime) in [
            ("app.mjs", "text/javascript; charset=utf-8"),
            ("f.woff2", "font/woff2"),
            ("m.wasm", "application/wasm"),
        ] {
            let r = f.get(&format!("/{t}/web/{path}")).await;
            assert_eq!(
                (r.status().as_u16(), header(&r, "content-type").as_str()),
                (200, mime),
                "{path}"
            );
        }
        assert_eq!(
            f.get(&format!("/{t}/web/sub/")).await.body().as_ref(),
            b"sub"
        );

        // turnout.js is always ours, whatever the folder holds, however it is written.
        for p in ["turnout.js", "Turnout.JS", "./turnout.js", "%74urnout.js"] {
            let r = f.get(&format!("/{t}/web/{p}")).await;
            assert_eq!(r.body().as_ref(), CLIENT_JS.as_bytes(), "{p}");
        }

        // Not the page's: the manifest, the backend, other dashboards, other folders, odd paths.
        for p in [
            "../dashboard.toml",
            "../backend.js",
            "..%2fbackend.js",
            "%2e%2e/%2e%2e/other/web/index.html",
            "../../../secret.txt",
            "..%5c..%5cbackend.js",
            ".git/config",
            "missing.js",
            "sub",
        ] {
            let r = f.get(&format!("/{t}/web/{p}")).await;
            assert_eq!(r.status(), 404, "{p}");
        }
    }

    #[tokio::test]
    async fn a_token_is_for_one_dashboard_and_this_run() {
        let f = fixture();
        let other = f.get(&format!("/{}/web/", f.token("other"))).await;
        assert_eq!(other.body().as_ref(), b"other");
        // The shell of one can't read another's files: they are named by the token.
        let t = f.token("fan");
        let forged = t.replacen(".fan.", ".other.", 1);
        assert_eq!(f.get(&format!("/{forged}/web/")).await.status(), 404);
        // A token from another run (another secret).
        let theirs = Dashboards::default().token(f.p, "fan");
        assert_eq!(f.get(&format!("/{theirs}/web/")).await.status(), 404);
        assert_eq!(f.get("/nope/").await.status(), 404);
        // A project this computer has no folder of.
        let r = answer(&f.this.secret, &get(&format!("/{t}/web/"), None), |_| {
            std::future::ready(None)
        })
        .await;
        assert_eq!(r.status(), 404);
    }

    #[tokio::test]
    async fn links_never_lead_out_of_the_page() {
        let f = fixture();
        let web = f.folder.join("dashboards/fan/web");
        let t = f.token("fan");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = f.folder.parent().unwrap().join("secret.txt");
            symlink(&outside, web.join("leak.txt")).unwrap();
            symlink(f.folder.parent().unwrap(), web.join("up")).unwrap();
            symlink(
                f.folder.join("dashboards/fan/backend.js"),
                web.join("backend.txt"),
            )
            .unwrap();
            symlink("index.html", web.join("alias.html")).unwrap();
            for p in ["leak.txt", "up/secret.txt", "backend.txt"] {
                assert_eq!(f.get(&format!("/{t}/web/{p}")).await.status(), 404, "{p}");
            }
            // Within the page itself is fine.
            assert_eq!(f.get(&format!("/{t}/web/alias.html")).await.status(), 200);
            // `web` itself leading elsewhere in the folder, or out of it.
            std::fs::remove_dir_all(f.folder.join("dashboards/other/web")).unwrap();
            symlink(
                f.folder.parent().unwrap(),
                f.folder.join("dashboards/other/web"),
            )
            .unwrap();
            let r = f
                .get(&format!("/{}/web/secret.txt", f.token("other")))
                .await;
            assert_eq!(r.status(), 404);
        }
    }

    #[tokio::test]
    async fn answers_are_cached_by_etag() {
        let f = fixture();
        let t = f.token("fan");
        let first = f.get(&format!("/{t}/web/app.mjs")).await;
        let etag = header(&first, "etag");
        assert!(etag.starts_with('"'));
        let again = f.get_with(&format!("/{t}/web/app.mjs"), Some(&etag)).await;
        assert_eq!(again.status(), 304);
        assert!(again.body().is_empty());
        assert!(header(&again, "content-security-policy").starts_with("sandbox"));
        std::fs::write(
            f.folder.join("dashboards/fan/web/app.mjs"),
            "export const x = 1",
        )
        .unwrap();
        assert_eq!(
            f.get_with(&format!("/{t}/web/app.mjs"), Some(&etag))
                .await
                .status(),
            200
        );
    }
}
