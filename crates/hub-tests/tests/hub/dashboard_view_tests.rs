//! A dashboard's page over HTTP: the shell and the files of `web/`, what each answer carries, and what
//! is never served (`docs/Dashboards.md`, "Page"). Isolation in real browsers is checked by hand, see
//! `docs/Dashboards.md`; here the headers are the ones the browsers are given.

use std::{net::SocketAddr, sync::Arc};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turnout_hub::{
    api, artifacts, config::HubConfig, dashboards::view, db, git::RepoStore, scheduler::Scheduler,
    state::AppState, transport::NodeRegistry,
};
use turnout_protocol::{
    dashboards::{CLIENT_JS, frame},
    ids::ProjectId,
    now_ms,
};

const SECRET: &str = "ab";

struct Rig {
    state: AppState,
    addr: SocketAddr,
    p: ProjectId,
    _dir: tempfile::TempDir,
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map_or("", |(_, v)| v)
    }
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let config = HubConfig {
        hub_config: None,
        hub_http_addr: "127.0.0.1:0".into(),
        hub_data_dir: dir.path().to_path_buf(),
        database_url: Some("sqlite::memory:".into()),
        admin_user: "admin".into(),
        admin_password: "pw".into(),
        api_token: Some("test-token".into()),
        secret_key: SECRET.repeat(32),
        github_token: None,
        origin_poll_secs: 45,
        web_dist: None,
        preview_domain: "turnout.local".into(),
        cors_origins: vec![],
        hub_iroh_port: 0,
        hub_iroh_advertise_addrs: vec![],
        hub_guest_url: None,
        guest_daemon_dir: None,
    };
    let state = AppState {
        config: Arc::new(config),
        db: db::test_pool().await,
        events: tokio::sync::broadcast::channel(16).0,
        nodes: NodeRegistry::new("test-endpoint".into()),
        repos: RepoStore::new(dir.path().join("repos")),
        vault: turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        branches: Default::default(),
        live: Default::default(),
        browsers: Default::default(),
        desktops: Default::default(),
        ports: Default::default(),
        apps: Default::default(),
        terminals: Default::default(),
        dashboards: turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
        codegraph: turnout_hub::codegraph::CodeGraph::new(dir.path().join("codegraph")),
    };
    let sched = Arc::new(Scheduler::new(state.clone()));
    let p = turnout_protocol::model::Project {
        id: ProjectId::new(),
        name: "demo".into(),
        bare_repo_path: "/tmp/x.git".into(),
        origin_url: None,
        forge: None,
        repo: None,
        default_branch: "main".into(),
        created_at: now_ms(),
    };
    db::projects::insert(&state.db, &p).await.unwrap();
    for (path, text) in [
        ("dashboards/fan/web/index.html", "<h1>fan</h1>"),
        ("dashboards/fan/web/app.mjs", "export {}"),
        ("dashboards/fan/web/sub/index.html", "sub"),
        ("dashboards/fan/web/turnout.js", "alert('theirs')"),
        ("dashboards/fan/dashboard.toml", "title = \"Fan\""),
        ("dashboards/fan/backend.js", "export const secret = 1"),
        ("dashboards/other/web/index.html", "OTHER-PAGE"),
        ("notes/private.md", "# private"),
    ] {
        sched
            .put_artifact(p.id, path, None, text.as_bytes())
            .await
            .unwrap();
    }
    sched
        .put_artifact(p.id, "dashboards/fan/web/f.woff2", None, &[0, 1, 2, 3])
        .await
        .unwrap();
    sched
        .put_artifact(p.id, "dashboards/fan/web/m.wasm", None, b"\0asm")
        .await
        .unwrap();
    let app = api::router_with(state.clone(), sched);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Rig {
        state,
        addr,
        p: p.id,
        _dir: dir,
    }
}

impl Rig {
    fn token(&self, name: &str) -> String {
        let u = view::url(&self.state.config.secret_key, self.p, name, now_ms());
        u.url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap()
            .to_owned()
    }

    /// A GET with the path as written (no client that tidies `..` or `%2f` first).
    async fn get(&self, path: &str, extra: &[(&str, &str)]) -> Reply {
        let mut s = tokio::net::TcpStream::connect(self.addr).await.unwrap();
        let mut req = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.addr
        );
        for (k, v) in extra {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        s.write_all(format!("{req}\r\n").as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut lines = head.lines();
        let status = lines
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        let mut body = raw[split + 4..].to_vec();
        // Chunked: the page is small enough to be one chunk, whose size line we cut off.
        if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            let nl = body.windows(2).position(|w| w == b"\r\n").unwrap();
            let size =
                usize::from_str_radix(std::str::from_utf8(&body[..nl]).unwrap(), 16).unwrap();
            body = body[nl + 2..nl + 2 + size].to_vec();
        }
        Reply {
            status,
            headers,
            body,
        }
    }

    fn base(&self, token: &str) -> String {
        format!("/api/v1/dashboards/view/{token}/")
    }
}

#[tokio::test]
async fn the_shell_may_frame_only_its_own_page() {
    let r = rig().await;
    let t = r.token("fan");
    let shell = r.get(&r.base(&t), &[]).await;
    assert_eq!(shell.status, 200);
    assert!(shell.body == frame::SHELL_HTML.as_bytes());
    assert_eq!(shell.header("content-type"), "text/html; charset=utf-8");
    let csp = shell.header("content-security-policy");
    let own = format!(
        "http://{a}/api/v1/dashboards/view/{t}/web/ https://{a}/api/v1/dashboards/view/{t}/web/",
        a = r.addr
    );
    assert!(csp.contains(&format!("frame-src {own};")), "{csp}");
    assert!(
        csp.starts_with("sandbox allow-scripts allow-forms;"),
        "{csp}"
    );
    assert!(csp.contains("default-src 'none'"), "{csp}");
    assert_eq!(shell.header("x-content-type-options"), "nosniff");
    assert_eq!(shell.header("referrer-policy"), "no-referrer");
    assert_eq!(shell.header("set-cookie"), "");
    // Public: no login, but only what the token is for.
    assert_eq!(r.get("/api/v1/projects", &[]).await.status, 401);

    // Behind a proxy that rewrites the host, the one the browser used.
    let shell = r
        .get(&r.base(&t), &[("X-Forwarded-Host", "localhost:5173")])
        .await;
    let csp = shell.header("content-security-policy");
    assert!(
        csp.contains(&format!(
            "frame-src http://localhost:5173/api/v1/dashboards/view/{t}/web/ https://localhost:5173/api/v1/dashboards/view/{t}/web/;"
        )),
        "{csp}"
    );
    // A host that could widen the policy is not used: the shell may then frame its own origin only.
    let odd = r
        .get(&r.base(&t), &[("X-Forwarded-Host", "a.test; frame-src *")])
        .await;
    assert!(
        odd.header("content-security-policy")
            .contains("frame-src 'self';")
    );
}

#[tokio::test]
async fn the_page_has_an_origin_of_its_own_and_only_its_own_path() {
    let r = rig().await;
    let t = r.token("fan");
    let base = r.base(&t);
    let own = format!("http://{a}{base}web/ https://{a}{base}web/", a = r.addr);
    let index = r.get(&format!("{base}web/"), &[]).await;
    assert_eq!(
        (index.status, index.body.as_slice()),
        (200, b"<h1>fan</h1>".as_slice())
    );
    assert_eq!(index.header("content-type"), "text/html; charset=utf-8");
    let csp = index.header("content-security-policy");
    assert!(
        csp.starts_with("sandbox allow-scripts allow-forms;"),
        "{csp}"
    );
    for d in [
        "connect-src",
        "img-src",
        "frame-src",
        "form-action",
        "base-uri",
    ] {
        assert!(csp.contains(&format!("{d} {own}")), "{d}: {csp}");
    }
    assert!(
        !csp.contains("allow-same-origin") && !csp.contains("'self'") && !csp.contains('*'),
        "{csp}"
    );
    assert_eq!(
        index.header("connection-allowlist"),
        format!(
            "(\"http://{a}{base}web/*\" \"https://{a}{base}web/*\")",
            a = r.addr
        )
    );
    // Module scripts of an opaque origin need this.
    assert_eq!(index.header("access-control-allow-origin"), "*");
    assert_eq!(index.header("cache-control"), "private, no-cache");
    for (path, mime) in [
        ("web/app.mjs", "text/javascript; charset=utf-8"),
        ("web/f.woff2", "font/woff2"),
        ("web/m.wasm", "application/wasm"),
        ("web/sub/", "text/html; charset=utf-8"),
    ] {
        let f = r.get(&format!("{base}{path}"), &[]).await;
        assert_eq!((f.status, f.header("content-type")), (200, mime), "{path}");
        assert_eq!(f.header("content-security-policy"), csp, "{path}");
    }
    // The same bytes are not sent twice.
    let app = r.get(&format!("{base}web/app.mjs"), &[]).await;
    let etag = app.header("etag").to_owned();
    let again = r
        .get(&format!("{base}web/app.mjs"), &[("If-None-Match", &etag)])
        .await;
    assert_eq!((again.status, again.body.len()), (304, 0));
    assert!(
        again
            .header("content-security-policy")
            .starts_with("sandbox")
    );
}

#[tokio::test]
async fn only_web_of_this_dashboard_is_served() {
    let r = rig().await;
    let t = r.token("fan");
    let base = r.base(&t);
    // turnout.js is ours, however it is asked for.
    for p in ["turnout.js", "Turnout.js", "./turnout.js", "%74urnout.js"] {
        let f = r.get(&format!("{base}web/{p}"), &[]).await;
        assert_eq!(f.status, 200, "{p}");
        assert!(f.body == CLIENT_JS.as_bytes(), "{p}");
    }
    for p in [
        "web/../dashboard.toml",
        "web/../backend.js",
        "web/%2e%2e/backend.js",
        "web/..%2fbackend.js",
        "web/..%2f..%2fother/web/index.html",
        "web/%2e%2e%2f%2e%2e%2fother%2fweb%2findex.html",
        "web/..%5cbackend.js",
        "web/....//backend.js",
        "web//etc/passwd",
        "web/.git/config",
        "web/missing.js",
        "web/sub",
        "dashboard.toml",
        "backend.js",
        "index.html",
        "other/web/index.html",
        "../../../../api/v1/projects",
        "..%2f..%2f..%2f..%2fprojects",
        "web/..%2f..%2f..%2fnotes/private.md",
    ] {
        let f = r.get(&format!("{base}{p}"), &[]).await;
        assert!(matches!(f.status, 400 | 404), "{p}: {}", f.status);
        let text = String::from_utf8_lossy(&f.body);
        assert!(
            !text.contains("secret = 1")
                && !text.contains("title = ")
                && !text.contains("# private")
                && !text.contains("OTHER-PAGE"),
            "{p}: {text}"
        );
    }
    // Another dashboard has its own token and shows its own page.
    let other = r
        .get(&format!("{}web/", r.base(&r.token("other"))), &[])
        .await;
    assert_eq!(other.body, b"OTHER-PAGE");
    // A dashboard without a page.
    let none = r
        .get(&format!("{}web/", r.base(&r.token("nothing"))), &[])
        .await;
    assert_eq!(none.status, 404);
}

#[tokio::test]
async fn a_token_is_for_one_project_one_dashboard_and_a_while() {
    let r = rig().await;
    let key = &r.state.config.secret_key;
    let good = r.token("fan");
    let page = |t: &str| format!("/api/v1/dashboards/view/{t}/web/");
    assert_eq!(r.get(&page(&good), &[]).await.status, 200);
    // Another dashboard's name in the token, another project, a forged or an expired one, an artifacts' one.
    let renamed = good.replacen(".fan.", ".other.", 1);
    let elsewhere = good.replacen(&r.p.to_string(), &ProjectId::new().to_string(), 1);
    let expired = frame::mint(key, r.p, "fan", now_ms() - 1);
    let wrong_key = frame::mint("other", r.p, "fan", frame::expires_at(now_ms()));
    let artifacts_token = artifacts::view_token(key, r.p, now_ms()).0;
    for t in [
        renamed,
        elsewhere,
        expired,
        wrong_key,
        artifacts_token,
        "x".into(),
        String::new(),
    ] {
        for path in [page(&t), format!("/api/v1/dashboards/view/{t}/")] {
            let f = r.get(&path, &[]).await;
            assert_eq!(f.status, 404, "{path}");
            assert_eq!(f.header("content-security-policy"), "", "{path}");
        }
    }
    // A dashboard's token doesn't open the project's other files.
    let art = r
        .get(
            &format!("/api/v1/artifacts/view/{good}/notes/private.md"),
            &[],
        )
        .await;
    assert_eq!(art.status, 404);
}
