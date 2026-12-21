use super::*;
use serde_json::json;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

// Makes this test program a helper when it's started as one, like `main` does for the Hub: before the
// test harness, which would print to the pipe. So the tests below run the real thing without
// building the Hub's own program.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
static BEFORE_MAIN: extern "C" fn() = {
    extern "C" fn f() {
        helper_if_asked();
        #[cfg(target_os = "linux")]
        locked_in::probe_if_asked();
    }
    f
};

fn process() -> Engine {
    Engine::this_program().unwrap()
}

/// Answers with what it was asked, and counts.
#[derive(Default)]
struct Echo(AtomicUsize, Mutex<Vec<HostCall>>);

#[async_trait::async_trait]
impl Host for Echo {
    async fn call(&self, call: HostCall) -> Result<Value, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        self.1.lock().unwrap().push(call.clone());
        match call {
            HostCall::ProjectChats => Ok(json!([{"id": "c1", "__proto__": {"x": 1}}])),
            HostCall::ProjectBranches => Err("not allowed: choose Read project".into()),
            HostCall::ProjectChecks => Ok("x".repeat(9 << 20).into()),
            HostCall::StartChat(_) => Ok("c2".into()),
            HostCall::MessageChat { .. } => Ok(Value::Null),
            HostCall::Fetch { .. } => {
                Ok(json!({"status": 200, "headers": {"a": "b"}, "text": "{\"n\":1}"}))
            }
        }
    }
}

struct Bench {
    engine: Engine,
    store: Store,
    host: Echo,
    _dir: tempfile::TempDir,
}

fn bench(engine: Engine) -> Bench {
    let dir = tempfile::tempdir().unwrap();
    Bench {
        engine,
        store: Store {
            path: dir.path().join("d.db"),
        },
        host: Echo::default(),
        _dir: dir,
    }
}

fn call(source: &str, function: &str, args: Value) -> Invocation {
    let Value::Array(args) = args else { panic!() };
    Invocation {
        source: source.into(),
        function: function.into(),
        args,
        once: None,
    }
}

impl Bench {
    async fn run(&self, source: &str, function: &str, args: Value) -> Outcome {
        let call = call(source, function, args);
        self.engine
            .run(&self.store, call, &self.host)
            .await
            .unwrap()
    }

    /// Run `body` as a function's.
    async fn body(&self, body: &str) -> Result<Value, String> {
        let source = format!("export function f() {{\n{body}\n}}");
        self.run(&source, "f", json!([])).await.result
    }

    async fn fails(&self, body: &str, why: &str) {
        let e = self.body(body).await.unwrap_err();
        assert!(e.contains(why), "{body}\n{e}");
    }
}

const COUNTER: &str = "
export function post(data, from) {
  const now = db.counts.get('n') ?? { n: 0 };
  db.counts.set('n', { n: now.n + data.by });
  return { n: now.n + data.by, from: from.chat };
}
export const total = () => db.counts.get('n')?.n ?? 0;
export function bad() { db.counts.clear(); throw new Error('no'); }
export const notAFunction = 1;
";

#[tokio::test]
async fn calls_share_data() {
    for engine in [Engine::InProcess, process()] {
        let b = bench(engine);
        let o = b.run(COUNTER, "total", json!([])).await;
        assert_eq!((o.result, o.wrote), (Ok(json!(0)), false));
        assert!(!b.store.path.exists());
        let o = b
            .run(COUNTER, "post", json!([{"by": 2}, {"chat": "c"}]))
            .await;
        assert_eq!(
            (o.result, o.wrote),
            (Ok(json!({"n": 2, "from": "c"})), true)
        );
        let o = b.run(COUNTER, "bad", json!([])).await;
        assert_eq!(o.result, Err("no (backend.js:8)".into()));
        assert!(!o.wrote);
        assert_eq!(
            b.run(COUNTER, "total", json!([])).await.result,
            Ok(json!(2))
        );
    }
}

#[tokio::test]
async fn an_id_runs_once() {
    let b = bench(Engine::InProcess);
    let post = |once: &str, function: &str| {
        let mut c = call(COUNTER, function, json!([{"by": 1}, {}]));
        c.once = Some(once.into());
        b.engine.run(&b.store, c, &b.host)
    };
    // One that failed didn't run.
    assert!(post("a", "bad").await.unwrap().result.is_err());
    let o = post("a", "post").await.unwrap();
    assert!(o.wrote && !o.repeated);
    let o = post("a", "post").await.unwrap();
    assert_eq!(
        (o.result, o.wrote, o.repeated),
        (Ok(Value::Null), false, true)
    );
    // Also one that wrote nothing.
    assert!(!post("b", "total").await.unwrap().repeated);
    assert!(post("b", "total").await.unwrap().repeated);
    assert_eq!(
        b.run(COUNTER, "total", json!([])).await.result,
        Ok(json!(1))
    );
}

/// The caller runs them one by one; even if it didn't, none would be lost.
#[tokio::test(flavor = "multi_thread")]
async fn posts_at_once_all_count() {
    let b = bench(process());
    b.run(COUNTER, "post", json!([{"by": 0}, {}])).await;
    let posts = (0..20).map(|_| b.run(COUNTER, "post", json!([{"by": 1}, {}])));
    for o in futures::future::join_all(posts).await {
        assert!(o.result.is_ok(), "{o:?}");
    }
    assert_eq!(
        b.run(COUNTER, "total", json!([])).await.result,
        Ok(json!(20))
    );
}

#[tokio::test]
async fn errors_say_what_and_where() {
    let b = bench(Engine::InProcess);
    let o = b.run(COUNTER, "nope", json!([])).await;
    assert_eq!(
        o.result.unwrap_err(),
        "backend.js exports no function \"nope\"; it exports bad, post, total"
    );
    let o = b.run(COUNTER, "notAFunction", json!([])).await;
    assert!(o.result.unwrap_err().contains("no function"));
    for name in ["__proto__", "constructor", "toString", "then", ""] {
        let o = b.run("", name, json!([])).await;
        assert!(o.result.unwrap_err().contains("it exports no functions"));
    }
    for (source, why) in [
        ("export function f() {\n  let x = ;\n}", "SyntaxError"),
        ("import fs from 'fs'; export function f() {}", "fs"),
        (
            "await new Promise(() => {})",
            "waits forever while it loads",
        ),
        (
            "\nthrow new TypeError('early')",
            "TypeError: early (backend.js:2)",
        ),
        (
            "export function f() { return g() }",
            "ReferenceError: g is not defined (backend.js:1)",
        ),
        (
            "export async function f() {\n await null; throw Error('later') }",
            "later (backend.js:2)",
        ),
        ("export function f() { throw 'just text' }", "just text"),
        ("export function f() { throw {code: 1} }", "{\"code\":1}"),
        ("export function f() { throw undefined }", "undefined"),
        (
            "export function f() { return new Promise(() => {}) }",
            "never settles",
        ),
        ("export function f() { return 1n }", "BigInt"),
        (
            "export function f() { const a = {}; a.a = a; return a }",
            "circular",
        ),
        (
            "export function f() { return '\\ud800' }",
            "can't be kept as JSON",
        ),
        (
            "export function f() {\n\n db.x.add(1) }",
            "add() takes an object (backend.js:3)",
        ),
        (
            "export function f() { db['a b'].count() }",
            "can't name a collection",
        ),
        (
            "export function f() { db.x.find(r => r.ok) }",
            "a function can't",
        ),
        (
            "export function f() { db.x.count({ok: () => 1}) }",
            "can't have a function",
        ),
        (
            "export function f() { project.branches() }",
            "not allowed: choose Read project (backend.js:1)",
        ),
        (
            "export function f() { project.checks() }",
            "the answer of project.checks is",
        ),
        (
            "export function f() { chats.message(1, 'x') }",
            "must be a string",
        ),
        ("export function f() { db = 1 }", "read-only"),
    ] {
        let e = b.run(source, "f", json!([])).await.result.unwrap_err();
        assert!(e.contains(why), "{source}\n{e}");
    }
}

#[tokio::test]
async fn the_globals() {
    let b = bench(Engine::InProcess);
    let got = b
        .body(
            "const r = fetch('https://x.y/', {method: 'POST'});
             chats.message(chats.start({prompt: 'hi'}), 'more');
             return [r.status, r.json().n, Object.keys(r), project.chats()[0].id,
               Math.abs(now() - Date.now()) < 1000, typeof process, typeof require, typeof std,
               typeof os, typeof setTimeout, new Date(0).getHours() >= 0]",
        )
        .await
        .unwrap();
    assert_eq!(
        got,
        json!([
            200,
            1,
            ["status", "headers", "text"],
            "c1",
            true,
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            true
        ])
    );
    let asked = std::mem::take(&mut *b.host.1.lock().unwrap());
    let options = json!({"method": "POST"});
    let url = "https://x.y/".into();
    assert_eq!(asked[0], HostCall::Fetch { url, options });
    assert_eq!(asked[1], HostCall::StartChat(json!({"prompt": "hi"})));
    let (chat, text) = ("c2".into(), "more".into());
    assert_eq!(asked[2], HostCall::MessageChat { chat, text });

    // Async all the way, also what nobody waited for.
    let source = "export async function f(n) {
      (async () => { await null; await 0; db.late.add({n}) })();
      const r = await fetch('https://x.y/');
      return await (async () => r.status + n)();
    }
    export const late = async () => db.late.count({n: 5});
    export const forgotten = () => db.late.count({n: undefined});";
    let o = b.run(source, "f", json!([5])).await;
    assert_eq!((o.result, o.wrote), (Ok(json!(205)), true));
    assert_eq!(b.run(source, "late", json!([])).await.result, Ok(json!(1)));
    assert_eq!(
        b.run(source, "forgotten", json!([])).await.result,
        Ok(json!(0))
    );
}

#[tokio::test]
async fn logs() {
    let b = bench(Engine::InProcess);
    let o = b
        .run(
            "export function f() {
               const a = {}; a.a = a;
               console.log('a', 1, {b: [null]}, undefined, () => 1, Symbol('s'), a);
               console.error(new TypeError('bad'));
               console.log('é'.repeat(5000));
               throw new Error('end');
             }",
            "f",
            json!([]),
        )
        .await;
    assert!(o.result.is_err());
    let text = &o.log[0].text;
    assert!(
        text.starts_with("a 1 {\"b\":[null]} undefined [function] [symbol] [") && !o.log[0].error,
        "{text}"
    );
    assert_eq!(
        (o.log[1].text.as_str(), o.log[1].error),
        ("TypeError: bad", true)
    );
    assert_eq!(o.log[2].text.chars().count(), LOG_LINE_CHARS + 1);

    // The last ones are kept, wherever the questions fall.
    let o = b
        .run(
            "export function f() { for (let i = 0; i < 1000; i++) { console.log(i, '\\x01'.repeat(1e4)); if (i % 300 == 0) db.x.count() } }",
            "f",
            json!([]),
        )
        .await;
    assert_eq!((o.result, o.log.len()), (Ok(Value::Null), LOG_LINES));
    assert!(o.log[0].text.starts_with("800 ") && o.log[199].text.starts_with("999 "));
}

/// What the backend does to its own world is its own problem.
#[tokio::test]
async fn pollution() {
    let b = bench(Engine::InProcess);
    let source = "
      const boom = () => { throw new Error('polluted') };
      JSON.parse = JSON.stringify = boom;
      Object.defineProperty = Object.freeze = Date.now = boom;
      Array.prototype[Symbol.iterator] = boom;
      Function.prototype.call = Function.prototype.apply = boom;
      Object.defineProperties(Object.prototype, {
        $or: { value: [], enumerable: true, configurable: true },
        writable: { value: true, configurable: true } });
      Object.prototype.get = Object.prototype.set = Object.prototype.value = boom;
      Object.defineProperty = boom;
      globalThis.db2 = db;
      export function f() {
        db.a.add({n: 1}); db.a.set('x', {n: 2});
        console.log('hi', {a: 1});
        now();
        return [db.a.count({n: 2}), db.a.get('x').n, fetch('https://x.y/').json().n, db.a.find().length];
      }";
    let o = b.run(source, "f", json!([])).await;
    assert_eq!(o.result, Ok(json!([1, 2, 1, 2])));
    assert_eq!(o.log[0].text, "hi {\"a\":1}");

    // A key called __proto__ is a key, both ways and in the data.
    let source = r#"export function f(data) {
      const id = db.x.add(data);
      const r = db.x.get(id);
      return [Object.keys(data), r.admin === undefined, Object.keys(r).includes("__proto__"),
        ({}).admin === undefined, Object.hasOwn(project.chats()[0], "__proto__"), r];
    }"#;
    let data: Value = serde_json::from_str(r#"{"__proto__": {"admin": 1}}"#).unwrap();
    let got = b.run(source, "f", json!([data])).await.result.unwrap();
    assert_eq!(
        got.as_array().unwrap()[..5],
        [
            json!(["__proto__"]),
            true.into(),
            true.into(),
            true.into(),
            true.into()
        ]
    );
    assert_eq!(got[5]["__proto__"], json!({"admin": 1}));
}

#[tokio::test]
async fn sizes() {
    let b = bench(Engine::InProcess);
    b.fails("return 'x'.repeat(2e6)", "what f returned is")
        .await;
    b.fails("db.x.add({a: 'x'.repeat(2e6)})", "what db.add got is")
        .await;
    b.fails(
        "let a = []; for (let i = 0; i < 101; i++) a = [a]; return a",
        "100 levels",
    )
    .await;
    b.fails(
        "let a = []; for (let i = 0; i < 1e5; i++) a = [a]; db.x.add({a})",
        "",
    )
    .await;
    b.fails("for (;;) db.x.count()", "used db more than 10000 times")
        .await;
    b.fails(
        "for (;;) try { project.branches() } catch {}",
        "more than 100 times",
    )
    .await;
    assert_eq!(b.host.0.load(Ordering::Relaxed), 100);
    b.fails(
        "const big = 'x'.repeat(1e6); for (let i = 0; i < 9; i++) db.x.add({big}); db.x.find()",
        "more than 8 MiB",
    )
    .await;
    let full = "const big = 'x'.repeat(1e6);
        try { for (;;) db.x.add({big}) } catch {} return 'kept'";
    b.fails(full, "full (at most 50 MiB)").await;
    assert_eq!(b.body("return db.x.count()").await, Ok(json!(0)));

    let o = b
        .run(COUNTER, "total", json!(["x".repeat(MAX_ARGS_BYTES)]))
        .await;
    assert!(o.result.unwrap_err().contains("the arguments are"));
    let o = b.run(&" ".repeat(2 << 20), "f", json!([])).await;
    assert!(o.result.unwrap_err().contains("backend.js is 2048 KiB"));
    // The deepest that fits goes everywhere.
    let mut deep = json!(1);
    for _ in 0..MAX_DEPTH - 2 {
        deep = json!([deep]);
    }
    let source = "export const f = (a) => { db.d.set('x', {a}); return db.d.find({a})[0].a }";
    let o = b.run(source, "f", json!([deep])).await;
    assert_eq!(o.result, Ok(deep));
}

/// What QuickJS stops itself says where, and can't be caught.
#[tokio::test(flavor = "multi_thread")]
async fn endless_scripts_end() {
    let b = bench(process());
    let cpu = [
        "db.x.add({});\nfor (;;) {}",
        "for (;;) try { for (;;) {} } catch {} finally { continue }",
        "const f = () => { Promise.resolve().then(f) }; f()",
        "(async () => { for (;;) try { await null; for (;;) {} } catch {} })()",
        "return /^(a+)+$/.test('a'.repeat(50) + 'b')",
        "return { toJSON() { for (;;) {} } }",
        "throw { get message() { for (;;) {} }, toJSON() { for (;;) {} } }",
        "return eval('for (;;) {}')",
    ];
    let runs = cpu.map(|body| b.fails(body, "used more than 2 s of CPU"));
    futures::future::join_all(runs).await;
    assert_eq!(b.body("return db.x.count()").await, Ok(json!(0)));
}

/// Some loops within QuickJS's own functions look at nothing: the system ends those.
#[tokio::test(flavor = "multi_thread")]
async fn native_loops_end() {
    let b = bench(process());
    let runs = [
        "return Array.prototype.indexOf.call({length: 2 ** 53 - 1}, 1)",
        "return Array.prototype.copyWithin.call({length: 2 ** 53 - 1}, 0, 1)",
        "return 'x'.repeat(3e7).indexOf('x'.repeat(1.5e7) + 'y')",
    ]
    .map(|body| b.fails(body, "used more than 2 s of CPU"));
    futures::future::join_all(runs).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_ends() {
    let b = bench(process());
    for (body, why) in [
        (
            "const a = []; for (;;) a.push('y'.repeat(1e6) + a.length)",
            "64 MiB of memory",
        ),
        ("const a = []; for (;;) a.push({a})", "64 MiB of memory"),
        ("return new Uint8Array(1e9)", "64 MiB of memory"),
        ("return Array(1e8).fill(1).length", "64 MiB of memory"),
        ("let s = 'x'; for (;;) s += s", "string too long"),
    ] {
        b.fails(body, why).await;
    }
    // Nearly all of it is there to use, also with its answers on the way.
    let body = "const a = []; for (let i = 0; i < 50; i++) a.push(new Uint8Array(1 << 20).fill(1));
        for (let i = 0; i < 7; i++) db.x.add({big: 'x'.repeat(1e6)});
        return a.length";
    assert_eq!(b.body(body).await, Ok(json!(50)));
    b.fails("const f = () => f() + 1; f()", "stack").await;
    assert_eq!(
        b.body("const f = () => f() + 1; try { f() } catch { return 'ok' }")
            .await,
        Ok(json!("ok"))
    );
    b.fails(
        "const f = (a) => JSON.stringify({ toJSON: () => f(a) }); f()",
        "stack",
    )
    .await;
}

/// Never answers; says when it was asked and when it was let go.
struct Silent(tokio::sync::mpsc::UnboundedSender<&'static str>);

#[async_trait::async_trait]
impl Host for Silent {
    async fn call(&self, _: HostCall) -> Result<Value, String> {
        struct Gone<'a>(&'a Silent);
        impl Drop for Gone<'_> {
            fn drop(&mut self) {
                let _ = self.0.0.send("gone");
            }
        }
        let _gone = Gone(self);
        let _ = self.0.send("asked");
        std::future::pending().await
    }
}

#[tokio::test]
async fn waiting_is_limited_too() {
    let b = bench(process());
    // Create the SQLite file and tables beforehand so a busy host doesn't exhaust the 1s/6 DB budget
    // on initial DDL before `project.chats()` is even called.
    b.body("db.x.remove(db.x.add({}))").await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let host = Silent(tx);
    let c = call(
        "export function f() { db.x.add({}); project.chats() }",
        "f",
        json!([]),
    );
    let wall = Duration::from_secs(1);
    let o = b.engine.run_within(wall, &b.store, c, &host).await.unwrap();
    assert_eq!(o.result, Err("took longer than 30 s".into()));
    assert!(!o.wrote);
    drop(host);
    // Nobody goes on answering it.
    let mut heard = Vec::new();
    while let Some(what) = rx.recv().await {
        heard.push(what);
    }
    assert!(heard.is_empty() || heard == ["asked", "gone"], "{heard:?}");
    assert_eq!(b.body("return db.x.count()").await, Ok(json!(0)));
}

#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(target_os = "linux")]
fn pid_of(helper: &Helper) -> u32 {
    helper.child.as_ref().unwrap().id().unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stopped_helper_is_reaped() {
    let helper = Helper::start(&process()).unwrap();
    let pid = pid_of(&helper);
    assert!(alive(pid));
    helper.stop().await;
    assert!(!alive(pid));
}

/// Handlers run calls on tasks, which must be `Send`.
#[tokio::test]
async fn calls_can_be_spawned() {
    let done = tokio::spawn(async {
        let b = bench(Engine::InProcess);
        b.run(COUNTER, "total", json!([])).await
    });
    assert_eq!(done.await.unwrap().result, Ok(json!(0)));
}

/// A caller that goes away takes the helper and what was written along.
#[tokio::test]
async fn a_dropped_call_leaves_nothing() {
    let b = bench(process());
    b.run(COUNTER, "post", json!([{"by": 1}, {}])).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let host = Silent(tx);
    let c = call(
        "export function f() { db.counts.clear(); project.chats() }",
        "f",
        json!([]),
    );
    tokio::select! {
        _ = b.engine.run(&b.store, c, &host) => panic!("it can't end"),
        asked = rx.recv() => assert_eq!(asked, Some("asked")),
    }
    assert_eq!(
        b.run(COUNTER, "total", json!([])).await.result,
        Ok(json!(1))
    );
}

/// The helper as it is just before it reads the script: what it can reach, and what happens without
/// a Hub.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_helper_is_locked_in() {
    use std::os::fd::IntoRawFd;
    // Something the Hub could have left open for children.
    let leaky = std::fs::File::open("/proc/self/status")
        .unwrap()
        .into_raw_fd();
    // SAFETY: a valid descriptor of ours.
    assert_eq!(unsafe { libc::fcntl(leaky, libc::F_SETFD, 0) }, 0);
    let mut helper = Helper::start(&process()).unwrap();
    let pid = pid_of(&helper);
    let start = Start {
        source: "export function f() { project.chats(); for (;;) {} }".into(),
        function: "f".into(),
        args: vec![],
    };
    helper.tell(&start).await.unwrap();
    // It asked, so it runs the script and waits for us.
    assert!(matches!(helper.hear().await.unwrap().say, Say::Ask { .. }));
    let read = |what: &str| std::fs::read_to_string(format!("/proc/{pid}/{what}")).unwrap();
    assert_eq!(read("environ"), "");
    let mut open: Vec<_> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    open.sort();
    assert_eq!(open, ["0", "1", "2"]);
    let status = read("status");
    for line in ["NoNewPrivs:\t1", "Seccomp:\t2", "Threads:\t1"] {
        assert!(status.contains(line), "{line} in\n{status}");
    }
    let limits = read("limits");
    for (what, soft, hard) in [
        ("Max cpu time", "3", "4"),
        ("Max file size", "0", "0"),
        ("Max core file size", "0", "0"),
        ("Max processes", "0", "0"),
        ("Max open files", "3", "3"),
    ] {
        let line = limits.lines().find(|l| l.starts_with(what)).unwrap();
        let of: Vec<_> = line[what.len()..].split_whitespace().take(2).collect();
        assert_eq!(of, [soft, hard], "{line}");
    }
    assert!(!limits.contains("Max address space         unlimited"));

    // The Hub dies: it's asked for nothing more, so the script's loop is all that could go on.
    helper.input = Box::new(tokio::io::sink());
    let output = std::mem::replace(&mut helper.output, Box::new(tokio::io::empty()));
    drop(output);
    let status = helper.child.as_mut().unwrap().wait().await.unwrap();
    assert!(!alive(pid), "{status}");
    // SAFETY: ours.
    unsafe { libc::close(leaky) };
}

/// What code of its own could do in the helper: nothing.
#[cfg(target_os = "linux")]
mod locked_in {
    use super::*;

    const ARG: &str = "dashboard-backend-probe";

    /// Try it all and say what worked.
    pub fn probe_if_asked() {
        if std::env::args().nth(1).is_none_or(|a| a != ARG) {
            return;
        }
        lockdown::enter().unwrap();
        // SAFETY: plain system calls with valid or null arguments, in a process of their own.
        let tried = unsafe {
            let here = c"/etc/passwd".as_ptr();
            [
                ("open", i64::from(libc::open(here, libc::O_RDONLY))),
                (
                    "socket",
                    libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0).into(),
                ),
                (
                    "unix",
                    libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0).into(),
                ),
                ("fork", libc::fork().into()),
                ("kill", libc::kill(libc::getppid(), 0).into()),
                ("dup", libc::dup(0).into()),
                (
                    "execve",
                    libc::execv(here, [std::ptr::null()].as_ptr()).into(),
                ),
                ("unlink", libc::unlink(here).into()),
                ("ptrace", libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0)),
                ("io_uring", libc::syscall(libc::SYS_io_uring_setup, 1, 0)),
            ]
        };
        let worked: Vec<_> = tried.iter().filter(|t| t.1 >= 0).map(|t| t.0).collect();
        let said = format!("worked: {worked:?}\n");
        // SAFETY: as in `helper_if_asked`.
        unsafe {
            libc::write(1, said.as_ptr().cast(), said.len());
            libc::_exit(0)
        }
    }

    #[test]
    fn nothing_works() {
        let mut probe = std::process::Command::new("/proc/self/exe");
        let out = probe.arg(ARG).env_clear().output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "worked: []\n");
    }
}

/// What a script that took over the helper could try against the Hub.
#[tokio::test]
async fn lies_of_the_helper() {
    let b = bench(Engine::InProcess);
    let line = |at| DashboardLogLine {
        at,
        error: false,
        text: "é".repeat(3000),
    };
    let honest = |log, say| pack(&Said { log, say }).unwrap();
    let ask = |name: &str, args| Say::Ask {
        name: name.into(),
        args,
    };
    let done = honest(vec![], Say::Done(Ok(json!("x".repeat(2 << 20)))));
    for (frames, why) in [
        (vec![], "ended early"),
        (vec![u32::MAX.to_be_bytes().to_vec()], "makes no sense"),
        (vec![vec![0, 0, 0, 9, 1]], "ended early"),
        (vec![vec![0, 0, 0, 1, b'{']], "makes no sense"),
        (vec![done], "what it returned is"),
        (
            vec![
                honest(vec![], ask("db.nope", vec![json!("a")])),
                honest(vec![], ask("db.find", vec![])),
                honest(vec![], ask("system.run", vec![json!("rm")])),
                honest(vec![], ask("fetch", vec![json!(1)])),
                honest(
                    vec![line(i64::MAX); 300],
                    Say::Done(Err("y".repeat(1 << 20))),
                ),
            ],
            "yyy",
        ),
    ] {
        let (ours, theirs) = tokio::io::duplex(8 << 20);
        let (output, input) = tokio::io::split(ours);
        let mut helper = Helper {
            child: None,
            input: Box::new(input),
            output: Box::new(output),
        };
        let (heard, mut says) = tokio::io::split(theirs);
        for frame in frames {
            says.write_all(&frame).await.unwrap();
        }
        says.shutdown().await.unwrap();
        let mut call = Call {
            started_at: now_ms(),
            deadline: Instant::now() + WALL,
            log: VecDeque::new(),
            host: &b.host,
        };
        let mut data = b.store.begin(call.deadline, WALL).await.unwrap();
        let start = Start {
            source: String::new(),
            function: "f".into(),
            args: vec![],
        };
        let Err(Fault::Stop(e) | Fault::Throw(e)) = call.talk(&mut helper, &mut data, start).await
        else {
            panic!("{why}")
        };
        assert!(
            e.contains(why) && e.chars().count() <= ERROR_CHARS + 1,
            "{e}"
        );
        if why == "yyy" {
            assert_eq!(call.log.len(), LOG_LINES);
            assert!(
                call.log
                    .iter()
                    .all(|l| l.at <= now_ms() && l.text.chars().count() <= LOG_LINE_CHARS + 1)
            );
        }
        data.close().await;
        drop((heard, says));
    }
    assert_eq!(b.host.0.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_clock_that_was_set_back_during_a_call_breaks_nothing() {
    let b = bench(Engine::InProcess);
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (output, input) = tokio::io::split(ours);
    let mut helper = Helper {
        child: None,
        input: Box::new(input),
        output: Box::new(output),
    };
    let (_heard, mut says) = tokio::io::split(theirs);
    let line = DashboardLogLine {
        at: 1,
        text: "hi".into(),
        error: false,
    };
    let said = Said {
        log: vec![line],
        say: Say::Done(Ok(json!(1))),
    };
    says.write_all(&pack(&said).unwrap()).await.unwrap();
    let started_at = now_ms() + 3_600_000;
    let mut call = Call {
        started_at,
        deadline: Instant::now() + WALL,
        log: VecDeque::new(),
        host: &b.host,
    };
    let mut data = b.store.begin(call.deadline, WALL).await.unwrap();
    let start = Start {
        source: String::new(),
        function: "f".into(),
        args: vec![],
    };
    let r = call.talk(&mut helper, &mut data, start).await;
    assert!(r.is_ok());
    assert_eq!(call.log[0].at, started_at);
    data.close().await;
}

#[tokio::test]
async fn a_helper_that_cannot_start_is_our_failure() {
    let b = bench(Engine::Process("/nonexistent/turnout-hub".into()));
    let e = b
        .engine
        .run(&b.store, call(COUNTER, "total", json!([])), &b.host);
    assert!(
        e.await
            .unwrap_err()
            .to_string()
            .contains("starting /nonexistent")
    );
}

/// Questions about data cost the Hub's time, not the helper's, whose CPU is limited.
#[tokio::test(flavor = "multi_thread")]
async fn work_for_data_is_limited() {
    let b = bench(Engine::InProcess);
    let fill =
        "for (let i = 0; i < 20000; i++) l.push(i); for (let i = 0; i < 100; i++) db.x.add({l})";
    b.body(&format!("const l = []; {fill}")).await.unwrap();
    let c = call(
        "export function f() { for (;;) try { db.x.count({q: 1}) } catch {} }",
        "f",
        json!([]),
    );
    let wall = Duration::from_secs(12);
    let from = Instant::now();
    let o = b.engine.run_within(wall, &b.store, c, &b.host).await;
    let why = o.unwrap().result.unwrap_err();
    assert!(why.contains("too long in all"), "{why}");
    assert!(from.elapsed() < wall / 2, "{:?}", from.elapsed());
}
