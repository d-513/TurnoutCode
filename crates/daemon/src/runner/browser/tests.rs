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
        async move { b.call(chat, ports, name, &args).await }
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
