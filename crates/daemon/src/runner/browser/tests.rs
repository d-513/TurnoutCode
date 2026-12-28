//! With a real Chromium, if this computer has one.

use super::*;
use crate::local_cache::LocalCache;
use crate::runner::tools::Content;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;

const PAGE: &str = r#"<!doctype html><title>Test page</title>
<h1>Hello</h1>
<label>Name <input id="name"></label>
<button onclick="document.getElementById('out').textContent = 'Clicked ' + document.getElementById('name').value; console.log('pressed')">Press me</button>
<button onclick="document.getElementById('out').textContent = confirm('Sure?') ? 'yes' : 'no'">Ask</button>
<button onclick="document.getElementById('out').textContent = 'Name: ' + prompt('Your name?', 'x')">Name</button>
<div style="cursor: pointer" onclick="this.textContent = 'Div clicked'">Fake button</div>
<a href="/second" target="_blank">Open</a>
<p id="out"></p>
<iframe src="/same" title="Same" width="300" height="80"></iframe>
<iframe src="http://127.0.0.1:PORT/other" title="Other" width="300" height="80"></iframe>
<script>document.body.addEventListener('click', () => {});</script>"#;

const SECOND: &str = "<!doctype html><title>Second</title><p>Second page</p>";

/// `NAME` is the frame's.
const FRAME: &str = r#"<!doctype html><title>NAME</title>
<button onclick="this.textContent = 'NAME pressed: ' + document.querySelector('input').value">NAME button</button>
<input aria-label="NAME field">"#;

/// Serves [`PAGE`], and the pages it links to.
async fn serve() -> u16 {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut b = vec![0; 8192];
                let n = s.read(&mut b).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&b[..n]);
                let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
                let page = match path.as_str() {
                    "/second" => SECOND.to_owned(),
                    "/same" => FRAME.replace("NAME", "Same"),
                    "/other" => FRAME.replace("NAME", "Other"),
                    _ => PAGE.replace("PORT", &port.to_string()),
                };
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });
    port
}

fn text(r: &tools::Reply) -> String {
    r.content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.as_str()),
            Content::Jpeg(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The ref of the line that contains `what`.
fn ref_of(snapshot: &str, what: &str) -> String {
    let line = snapshot
        .lines()
        .find(|l| l.contains(what))
        .unwrap_or_else(|| panic!("no {what:?} in\n{snapshot}"));
    let at = line.rfind("[e").unwrap();
    line[at + 1..line.len() - 1].to_owned()
}

async fn start(exe: PathBuf, tmp: &Path) -> (Arc<Browsers>, CancellationToken) {
    let link = HubLink::new(LocalCache::in_memory().await.unwrap());
    let stop = CancellationToken::new();
    let b = Browsers::new(tmp.join("browser"), Some(exe), false, link, stop.clone());
    (b, stop)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_browser_opens_types_clicks_and_shoots() {
    let Some(exe) = find(None) else {
        eprintln!(
            "skipped: no browser on PATH (chrome-headless-shell, chromium, google-chrome-stable)"
        );
        return;
    };
    let port = serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let (browsers, stop) = start(exe, tmp.path()).await;
    let chat = BlockId::new();
    let ports = policy::Allowed::block(port..=port);
    let call = |name: &'static str, args: Value| {
        let (b, ports) = (&browsers, ports.clone());
        async move { b.call(chat, ports, None, name, &args).await }
    };

    let url = format!("http://localhost:{port}/");
    let r = call("browser_navigate", json!({"url": url})).await.unwrap();
    let snap = text(&r);
    assert!(snap.starts_with(HEADER), "{snap}");
    assert!(snap.contains("Title: Test page"), "{snap}");
    assert!(snap.contains("heading \"Hello\" level=1 [e1]"), "{snap}");
    let button = ref_of(&snap, "button \"Press me\"");
    let field = ref_of(&snap, "textbox \"Name\"");
    let profile = tmp.path().join("browser").join(chat.to_string());
    assert!(profile.is_dir());
    assert_eq!(browsers.get(chat).unwrap().state().title, "Test page");
    // A div that is only clickable by its style and listener; not the page-wide listener.
    let fake = ref_of(&snap, "clickable \"Fake button\"");
    assert_eq!(snap.matches("clickable").count(), 1, "{snap}");
    // Both iframes, the cross-site one too, with refs inside.
    let same = ref_of(&snap, "button \"Same button\"");
    let other = ref_of(&snap, "button \"Other button\"");
    let other_field = ref_of(&snap, "textbox \"Other field\"");

    // Actions say what changed, not the whole page again.
    let r = call("browser_type", json!({"ref": field, "text": "Ada"}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(
        t.starts_with(&format!("Typed into {field}.\n{HEADER}\nChanges:")),
        "{t}"
    );
    assert!(
        t.contains(&format!(
            "~ textbox \"Name\" value=\"Ada\" focused [{field}]"
        )),
        "{t}"
    );
    assert!(!t.contains("Hello"), "{t}");
    let r = call("browser_click", json!({"ref": button})).await.unwrap();
    assert!(text(&r).contains("+ \"Clicked Ada\""), "{}", text(&r));
    let r = call("browser_click", json!({"ref": button})).await.unwrap();
    assert!(
        text(&r).ends_with("The page didn't change."),
        "{}",
        text(&r)
    );
    let r = call("browser_console", json!({})).await.unwrap();
    assert!(text(&r).contains("[log] pressed"), "{}", text(&r));
    let r = call("browser_click", json!({"ref": fake})).await.unwrap();
    assert!(text(&r).contains("Div clicked"), "{}", text(&r));

    // In the iframes: a click, and typing into the cross-site one.
    let r = call("browser_click", json!({"ref": same})).await.unwrap();
    assert!(text(&r).contains("Same pressed"), "{}", text(&r));
    call("browser_type", json!({"ref": other_field, "text": "Bob"}))
        .await
        .unwrap();
    let r = call("browser_click", json!({"ref": other})).await.unwrap();
    assert!(text(&r).contains("Other pressed: Bob"), "{}", text(&r));

    // Snapshots of a part, of what contains a text, of the controls.
    let r = call("browser_snapshot", json!({"find": "pressed"}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(
        t.contains("iframe \"Same\"") && t.contains("Same pressed"),
        "{t}"
    );
    assert!(!t.contains("Hello"), "{t}");
    let r = call("browser_snapshot", json!({"interactive": true}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(t.contains("Press me") && !t.contains("Clicked Ada"), "{t}");
    let r = call("browser_snapshot", json!({"ref": same}))
        .await
        .unwrap();
    assert!(text(&r).ends_with(&format!("[{same}]")), "{}", text(&r));

    let r = call("browser_screenshot", json!({})).await.unwrap();
    let jpeg = r.shot.as_ref().map(|(j, _)| j.clone()).unwrap();
    assert!(jpeg.starts_with(&[0xff, 0xd8]));
    assert!(r.content.contains(&Content::Jpeg(jpeg)));
    assert!(text(&r).contains("1280 x 800 px"), "{}", text(&r));
    assert_eq!(r.shot.unwrap().1, url);
    let r = call("browser_screenshot", json!({"ref": button}))
        .await
        .unwrap();
    assert!(
        text(&r).contains(&format!("Screenshot of {button}")),
        "{}",
        text(&r)
    );
    let r = call("browser_screenshot", json!({"full_page": true}))
        .await
        .unwrap();
    assert!(text(&r).contains("the whole page"), "{}", text(&r));

    // A dialog is answered "no" unless the action says otherwise, and reported.
    let ask = ref_of(&snap, "button \"Ask\"");
    let r = call("browser_click", json!({"ref": ask})).await.unwrap();
    let t = text(&r);
    assert!(t.contains("+ \"no\"") || t.contains("~ \"no\""), "{t}");
    assert!(
        t.contains("The page asked (confirm): \"Sure?\"; dismissed"),
        "{t}"
    );
    let r = call("browser_click", json!({"ref": ask, "dialog": "accept"}))
        .await
        .unwrap();
    assert!(text(&r).contains("\"yes\""), "{}", text(&r));
    let name = ref_of(&snap, "button \"Name\"");
    let r = call("browser_click", json!({"ref": name, "dialog": "Grace"}))
        .await
        .unwrap();
    assert!(text(&r).contains("Name: Grace"), "{}", text(&r));

    // Values JSON would lose.
    let r = call(
        "browser_eval",
        json!({"expression": "const o = {d: new Date(0), u: undefined, n: NaN, big: 10n, m: new Map([['a', 1]]), s: new Set([2]), e: new TypeError('bad'), el: document.querySelector('h1')}; o.self = o; o"}),
    )
    .await
    .unwrap();
    let t = text(&r);
    for want in [
        "d: Date(\"1970-01-01T00:00:00.000Z\")",
        "u: undefined",
        "n: NaN",
        "big: 10n",
        "Map(1) {\"a\" => 1}",
        "Set(1) [2]",
        "TypeError(\"bad\")",
        "<h1> \"Hello\"",
        "self: [Circular]",
    ] {
        assert!(t.contains(want), "{want} in {t}");
    }
    let r = call("browser_eval", json!({"expression": "1 + 2"}))
        .await
        .unwrap();
    assert!(text(&r).ends_with("\n3"), "{}", text(&r));
    let r = call(
        "browser_eval",
        json!({"expression": "await Promise.resolve(undefined)"}),
    )
    .await
    .unwrap();
    assert!(text(&r).ends_with("\nundefined"), "{}", text(&r));
    let stale = call("browser_click", json!({"ref": "e999999"}))
        .await
        .unwrap_err();
    assert!(
        stale.to_string().contains("not a ref of this page"),
        "{stale}"
    );

    // A phone, at once: its user agent and client hints, touch, `pointer: coarse`; and back.
    let r = call(
        "browser_resize",
        json!({"width": 390, "height": 844, "mobile": true}),
    )
    .await
    .unwrap();
    assert!(text(&r).contains("reloaded"), "{}", text(&r));
    let probe = "[navigator.userAgent, navigator.userAgentData.mobile, matchMedia('(pointer: coarse)').matches, navigator.maxTouchPoints, screen.width].join(' ')";
    let r = call("browser_eval", json!({"expression": probe}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(
        t.contains("Mobile Safari") && t.contains(" true true 5 390"),
        "{t}"
    );
    let snap = text(&call("browser_snapshot", json!({})).await.unwrap());
    let tap = ref_of(&snap, "button \"Press me\"");
    let r = call("browser_click", json!({"ref": tap})).await.unwrap();
    assert!(text(&r).contains("Clicked"), "taps click: {}", text(&r));
    call("browser_resize", json!({"width": 1280, "height": 800}))
        .await
        .unwrap();
    let r = call("browser_eval", json!({"expression": probe}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(
        t.contains(" false false 0 1280") && !t.contains("Headless"),
        "{t}"
    );

    // A link to a new tab: the agent goes on there.
    let snap = text(&call("browser_snapshot", json!({})).await.unwrap());
    let open = ref_of(&snap, "link \"Open\"");
    let r = call("browser_click", json!({"ref": open})).await.unwrap();
    let t = text(&r);
    let r = if t.contains("Title: Second") {
        r
    } else {
        call("browser_wait", json!({"text": "Second page"}))
            .await
            .unwrap()
    };
    let t = text(&r);
    assert!(
        t.contains("it is the current page now") || t.contains("Title: Second"),
        "{t}"
    );
    assert!(t.contains("Second page"), "{t}");
    assert_eq!(browsers.get(chat).unwrap().state().title, "Second");

    // Another port of this computer is not the chat's.
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = other.local_addr().unwrap().port();
    let refused = call(
        "browser_navigate",
        json!({"url": format!("http://127.0.0.1:{other}/")}),
    )
    .await
    .unwrap_err();
    assert!(
        refused.to_string().contains("outside this chat's ports"),
        "{refused}"
    );

    let r = call("browser_close", json!({})).await.unwrap();
    assert_eq!(text(&r), "Closed.");
    for _ in 0..50 {
        if !profile.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!profile.exists(), "the profile goes with the browser");
    assert!(browsers.get(chat).is_none());
    stop.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_watches_takes_over_and_clicks() {
    use tokio::io::{DuplexStream, ReadHalf};
    use turnout_protocol::browser::{BrowserIn, PointerKind};
    use turnout_protocol::framing::{read_frame, write_frame};
    use turnout_protocol::rpc::Json;
    let Some(exe) = find(None) else {
        eprintln!("skipped: no browser on PATH");
        return;
    };
    let port = serve().await;
    let tmp = tempfile::tempdir().unwrap();
    let link = HubLink::new(LocalCache::in_memory().await.unwrap());
    let stop = CancellationToken::new();
    let browsers = Browsers::new(
        tmp.path().join("browser"),
        Some(exe),
        false,
        link,
        stop.clone(),
    );
    let chat = BlockId::new();

    // Nothing open: the stream says so and ends.
    let (ours, mut theirs) = tokio::io::duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    browsers.view(chat, w, r).await.unwrap();
    let first: BrowserOut = read_frame(&mut theirs).await.unwrap();
    assert_eq!(first, BrowserOut::Closed);

    let nav = json!({"url": format!("http://127.0.0.1:{port}/")});
    let r = browsers
        .call(
            chat,
            policy::Allowed::block(port..=port),
            None,
            "browser_navigate",
            &nav,
        )
        .await
        .unwrap();
    let button = ref_of(&text(&r), "button \"Press me\"");
    let browser = browsers.get(chat).unwrap();
    let at = browser
        .center(&browser.node(&button).unwrap())
        .await
        .unwrap();

    let (ours, theirs) = tokio::io::duplex(1 << 22);
    let (r, w) = tokio::io::split(ours);
    let (mut rx, mut tx) = tokio::io::split(theirs);
    async fn next(rx: &mut ReadHalf<DuplexStream>) -> BrowserOut {
        tokio::time::timeout(Duration::from_secs(10), read_frame(rx))
            .await
            .expect("the browser said nothing for 10 s")
            .unwrap()
    }
    let viewer = async {
        let BrowserOut::State(s) = next(&mut rx).await else {
            panic!("state first")
        };
        assert_eq!((s.title.as_str(), s.taken_over), ("Test page", false));
        loop {
            if let BrowserOut::Frame { jpeg, width, .. } = next(&mut rx).await {
                assert!(jpeg.starts_with(&[0xff, 0xd8]) && width == SIZE.0);
                break;
            }
        }
        write_frame(&mut tx, &Json(BrowserIn::Take)).await.unwrap();
        loop {
            if let BrowserOut::State(s) = next(&mut rx).await {
                assert!(s.taken_over);
                break;
            }
        }
        for kind in [PointerKind::Down, PointerKind::Up] {
            let click = BrowserIn::Pointer {
                kind,
                x: at.0,
                y: at.1,
                button: "left".into(),
                clicks: 1,
                modifiers: 0,
            };
            write_frame(&mut tx, &Json(click)).await.unwrap();
        }
        // While the user has it, the agent waits; giving it back lets it go on.
        let wait = json!({"text": "Clicked"});
        let agent = browsers.call(
            chat,
            policy::Allowed::block(port..=port),
            None,
            "browser_wait",
            &wait,
        );
        let give_back = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(browsers.get(chat).unwrap().is_taken());
            write_frame(&mut tx, &Json(BrowserIn::GiveBack))
                .await
                .unwrap();
        };
        let (r, ()) = tokio::join!(agent, give_back);
        let t = text(&r.unwrap());
        assert!(
            t.starts_with("Done waiting.") && t.contains("+ \"Clicked\""),
            "{t}"
        );
    };
    tokio::select! {
        r = browsers.view(chat, w, r) => panic!("the view ended: {r:?}"),
        () = viewer => {}
    }
    stop.cancel();
}

#[test]
fn a_configured_browser_that_is_missing_finds_nothing() {
    assert_eq!(find(Some(Path::new("/nonexistent/chrome"))), None);
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("chrome");
    std::fs::write(&exe, "").unwrap();
    assert_eq!(find(Some(&exe)), Some(exe));
}

const FEATURES_PAGE: &str = r#"<!doctype html><title>Features</title>
<label>First <input id="first"></label>
<label>Second <input id="second"></label>
<button id="go" onclick="document.getElementById('out').textContent = first.value + '+' + second.value">Submit</button>
<button id="off" disabled>Disabled</button>
<div style="position:relative; display:inline-block">
  <button id="covered" onclick="document.getElementById('out').textContent = 'Underneath'">Under</button>
  <div id="overlay" style="position:absolute; inset:0; background:rgba(0,0,0,0.4)" onclick="this.remove()">Cookie banner</div>
</div>
<label>Upload <input id="file" type="file" onchange="document.getElementById('files').textContent = Array.from(this.files).map(f => f.name).join(',')"></label>
<p id="out"></p>
<p id="files"></p>"#;

#[tokio::test(flavor = "multi_thread")]
async fn actionability_annotate_batch_upload_and_tabs() {
    let Some(exe) = find(None) else {
        eprintln!(
            "skipped: no browser on PATH (chrome-headless-shell, chromium, google-chrome-stable)"
        );
        return;
    };
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut b = vec![0; 8192];
                let n = s.read(&mut b).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&b[..n]);
                let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
                let page = match path.as_str() {
                    "/two" => "<!doctype html><title>Tab Two</title><p>Hello from tab two</p>",
                    _ => FEATURES_PAGE,
                };
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("sample.txt"), "hello upload").unwrap();
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, "secret").unwrap();

    let (browsers, stop) = start(exe, tmp.path()).await;
    let chat = BlockId::new();
    let ports = policy::Allowed::block(port..=port);
    let call = |name: &'static str, args: Value| {
        let (b, ports, ws) = (&browsers, ports.clone(), workspace.clone());
        async move { b.call(chat, ports, Some(&ws), name, &args).await }
    };

    let url = format!("http://127.0.0.1:{port}/");
    let snap = text(&call("browser_navigate", json!({"url": url})).await.unwrap());
    let first = ref_of(&snap, "textbox \"First\"");
    let second = ref_of(&snap, "textbox \"Second\"");
    let go = ref_of(&snap, "button \"Submit\"");
    let off = ref_of(&snap, "button \"Disabled\"");
    let covered = ref_of(&snap, "button \"Under\"");
    let overlay = ref_of(&snap, "clickable \"Cookie banner\"");
    let file = ref_of(&snap, "Upload");

    // 1. Pre-click actionability: disabled button and covered button fail clearly.
    let err = call("browser_click", json!({"ref": off}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("disabled"), "{err}");

    let err = call("browser_click", json!({"ref": covered}))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("covered by") && err.to_string().contains("#overlay"),
        "{err}"
    );
    // Dismissing the overlay lets the click succeed.
    call("browser_click", json!({"ref": overlay}))
        .await
        .unwrap();
    let r = call("browser_click", json!({"ref": covered}))
        .await
        .unwrap();
    assert!(text(&r).contains("Underneath"), "{}", text(&r));

    // 2. Annotated screenshot draws [eN] boxes and returns a legend of interactive elements.
    let r = call("browser_screenshot", json!({"annotate": true}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(t.contains("Annotated elements:"), "{t}");
    assert!(t.contains(&format!("[{go}]")), "{t}");
    let jpeg = r.shot.as_ref().map(|(j, _)| j.clone()).unwrap();
    assert!(jpeg.starts_with(&[0xff, 0xd8]));

    // 3. Batching runs multiple steps and returns one diff; stops on error.
    let r = call(
        "browser_batch",
        json!({
            "steps": [
                {"tool": "type", "ref": first, "text": "alpha"},
                {"tool": "type", "ref": second, "text": "beta"},
                {"tool": "click", "ref": go},
            ]
        }),
    )
    .await
    .unwrap();
    let t = text(&r);
    assert!(t.contains("alpha+beta"), "{t}");

    let r = call(
        "browser_batch",
        json!({
            "steps": [
                {"tool": "type", "ref": first, "text": "gamma", "clear": true},
                {"tool": "click", "ref": off},
                {"tool": "click", "ref": go},
            ]
        }),
    )
    .await
    .unwrap();
    let t = text(&r);
    assert!(
        t.contains("Step 2 failed:") && t.contains("disabled"),
        "{t}"
    );
    assert!(!t.contains("gamma+beta"), "step 3 must not have run: {t}");

    // 4a. Workspace-scoped upload succeeds inside workspace and rejects outside.
    let err = call(
        "browser_upload",
        json!({"ref": file, "paths": ["../outside.txt"]}),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("outside"), "{err}");

    let r = call(
        "browser_upload",
        json!({"ref": file, "paths": ["sample.txt"]}),
    )
    .await
    .unwrap();
    assert!(text(&r).contains("sample.txt"), "{}", text(&r));

    // 4b. Tabs: open, list, switch, close, refuse closing last tab.
    let r = call(
        "browser_tabs",
        json!({"action": "new", "url": format!("http://127.0.0.1:{port}/two")}),
    )
    .await
    .unwrap();
    assert!(text(&r).contains("Hello from tab two"), "{}", text(&r));

    let list = text(&call("browser_tabs", json!({})).await.unwrap());
    assert!(list.contains("Tabs (2):"), "{list}");
    assert!(
        list.contains("Features") && list.contains("Tab Two"),
        "{list}"
    );

    let r = call("browser_tabs", json!({"action": "switch", "tab": 1}))
        .await
        .unwrap();
    assert!(text(&r).contains("Title: Features"), "{}", text(&r));

    // Close background tab 2.
    let r = call("browser_tabs", json!({"action": "close", "tab": 2}))
        .await
        .unwrap();
    assert!(text(&r).contains("Closed tab 2"), "{}", text(&r));

    // Open tab 3, then close the current tab (omitting `tab`): switches back to tab 1.
    call(
        "browser_tabs",
        json!({"action": "new", "url": format!("http://127.0.0.1:{port}/two")}),
    )
    .await
    .unwrap();
    let r = call("browser_tabs", json!({"action": "close"}))
        .await
        .unwrap();
    let t = text(&r);
    assert!(
        t.contains("Closed tab 3; now on tab 1.") && t.contains("Title: Features"),
        "{t}"
    );

    // Cannot close the only remaining tab.
    let err = call("browser_tabs", json!({"action": "close"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("only tab"), "{err}");

    call("browser_close", json!({})).await.unwrap();
    stop.cancel();
}
