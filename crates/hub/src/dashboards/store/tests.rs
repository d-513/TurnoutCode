use super::*;

pub fn new_store(dir: &tempfile::TempDir) -> Store {
    Store {
        path: dir.path().join("p/tests.db"),
    }
}

async fn begin(store: &Store) -> Data {
    let deadline = Instant::now() + Duration::from_secs(60);
    store
        .begin(deadline, Duration::from_secs(60))
        .await
        .unwrap()
}

fn why(r: Result<Value, Fault>) -> String {
    match r {
        Err(Fault::Throw(why)) => why,
        r => panic!("{r:?}"),
    }
}

/// `db.t.<op>(args)`, which must work.
async fn ok(data: &mut Data, op: &str, args: Value) -> Value {
    ask(data, op, args).await.unwrap()
}

async fn ask(data: &mut Data, op: &str, args: Value) -> Result<Value, Fault> {
    let Value::Array(mut args) = args else {
        panic!()
    };
    args.insert(0, "t".into());
    data.ask(op, args).await
}

#[tokio::test]
async fn records_come_and_go() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(&dir);
    let mut d = begin(&store).await;
    // Reading makes no file.
    assert_eq!(ok(&mut d, "find", json!([])).await, json!([]));
    assert_eq!(ok(&mut d, "count", json!([])).await, 0);
    assert_eq!(ok(&mut d, "get", json!(["x"])).await, Value::Null);
    assert!(!d.commit(None).await.unwrap());
    assert!(!store.path.exists() && store.bytes().await == 0);

    let mut d = begin(&store).await;
    let id = ok(&mut d, "add", json!([{"b": 1, "a": "é\"'\\\u{0}"}])).await;
    let got = ok(&mut d, "get", json!([id])).await;
    assert_eq!((&got["id"], &got["a"]), (&id, &json!("é\"'\\\u{0}")));
    assert!((now_ms() - got["at"].as_i64().unwrap()).abs() < 60_000);
    // Fields keep their order.
    let keys: Vec<_> = got.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["id", "at", "b", "a"]);

    // Ids and times of one's own.
    ok(&mut d, "add", json!([{"id": "x", "at": 5, "n": {"a": 1}}])).await;
    let again = ask(&mut d, "add", json!([{"id": "x"}])).await;
    assert_eq!(why(again), "t already has \"x\"");
    ok(&mut d, "set", json!([7, {"id": "ignored", "n": 1}])).await;
    assert_eq!(ok(&mut d, "get", json!(["7"])).await["id"], "7");
    let updated = ok(
        &mut d,
        "update",
        json!(["x", {"m": null, "n": 2, "id": "y"}]),
    )
    .await;
    assert_eq!(updated, json!({"id": "x", "at": 5, "n": 2, "m": null}));
    assert_eq!(ok(&mut d, "get", json!(["x"])).await, updated);
    ok(&mut d, "set", json!(["x", {"k": 1}])).await;
    assert_eq!(
        ok(&mut d, "get", json!(["x"])).await,
        json!({"id": "x", "at": 5, "k": 1})
    );
    assert_eq!(
        why(ask(&mut d, "update", json!(["nope", {}])).await),
        "t has no \"nope\""
    );
    assert_eq!(ok(&mut d, "count", json!([])).await, 3);
    assert_eq!(ok(&mut d, "remove", json!(["x"])).await, true);
    assert_eq!(ok(&mut d, "remove", json!(["x"])).await, false);
    assert!(d.commit(None).await.unwrap());

    let mut d = begin(&store).await;
    assert_eq!(ok(&mut d, "clear", json!([])).await, 2);
    assert_eq!(ok(&mut d, "count", json!([])).await, 0);
    d.close().await;
    let mut d = begin(&store).await;
    assert_eq!(ok(&mut d, "count", json!([])).await, 2, "not committed");
    assert!(!d.commit(None).await.unwrap());

    assert!(store.bytes().await > 0);
    store.delete().await.unwrap();
    store.delete().await.unwrap();
    assert_eq!(store.bytes().await, 0);
}

#[tokio::test]
async fn wrong_questions_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = begin(&new_store(&dir)).await;
    for name in ["", "1a", "a b", "a;--", "é", "a.b", &"a".repeat(65)] {
        let e = why(d.ask("count", vec![name.into()]).await);
        assert!(e.contains("can't name a collection"), "{e}");
    }
    for (op, args, e) in [
        ("add", json!([]), "add() takes an object"),
        ("add", json!([[1]]), "add() takes an object"),
        ("add", json!([{"at": "noon"}]), "at must be a time"),
        ("add", json!([{"at": 1e300}]), "at must be a time"),
        ("add", json!([{"id": ""}]), "1 to 500"),
        ("get", json!([]), "an id must be"),
        ("get", json!([1.5]), "an id must be"),
        ("remove", json!([{"ok": true}]), "an id must be"),
        ("find", json!(["x"]), "a filter must be"),
        ("drop", json!([]), "no drop"),
    ] {
        let got = why(ask(&mut d, op, args).await);
        assert!(got.contains(e), "{got}");
    }
    d.close().await;
}

#[tokio::test]
async fn find_sorts_and_pages() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(&dir);
    let mut d = begin(&store).await;
    for (id, at, rest) in [
        ("a", 3, json!({"n": 10, "g": "y"})),
        ("b", 1, json!({"n": 9.5, "g": "x"})),
        ("c", 3, json!({"g": "x", "'\"": 1})),
        ("d", 2, json!({"n": "10", "g": "x"})),
    ] {
        let mut r = rest;
        r["id"] = id.into();
        r["at"] = at.into();
        ok(&mut d, "add", json!([r])).await;
    }
    for (args, want) in [
        (json!([]), "abcd"),
        (json!([null, {"sort": "at"}]), "bdac"),
        (json!([null, {"sort": "-at"}]), "cadb"),
        (
            json!([null, {"sort": "-at", "limit": 2, "offset": 1}]),
            "ad",
        ),
        // Nothing < numbers < strings.
        (json!([null, {"sort": "n"}]), "cbad"),
        (json!([null, {"sort": ["g", "-n"]}]), "dbca"),
        (
            json!([null, {"sort": ["g", "-n"], "limit": 1, "offset": 2}]),
            "c",
        ),
        (json!([null, {"sort": "'\"; --"}]), "abcd"),
        (json!([null, {"offset": 3}]), "d"),
        (json!([null, {"offset": 9}]), ""),
        (json!([null, {"limit": 0}]), ""),
        (json!([{"g": "x"}, {"limit": 2}]), "bc"),
        (json!([{"'\"": 1}]), "c"),
        (json!([{"at": {"$gte": 2}, "id": {"$ne": "a"}}]), "cd"),
    ] {
        let found = ok(&mut d, "find", args.clone()).await;
        let found = found.as_array().unwrap().iter();
        let ids: String = found.map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, want, "{args}");
    }
    assert_eq!(ok(&mut d, "count", json!([{"g": "x"}])).await, 3);
    d.close().await;
}

/// The limit of `find`, and of the file.
#[tokio::test]
async fn it_gets_full() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(&dir);
    let mut d = begin(&store).await;
    let big = "x".repeat(1 << 20);
    for _ in 0..9 {
        ok(&mut d, "add", json!([{"big": big}])).await;
    }
    for options in [json!({}), json!({"sort": "big"})] {
        let e = why(ask(&mut d, "find", json!([{}, options])).await);
        assert!(e.contains("more than 8 MiB"), "{e}");
    }
    ok(&mut d, "find", json!([{}, {"limit": 5}])).await;
    assert!(d.commit(Some("first")).await.unwrap());

    let mut d = begin(&store).await;
    let full = loop {
        if let Err(e) = ask(&mut d, "add", json!([{"big": big}])).await {
            break e;
        }
    };
    let Fault::Stop(full) = full else {
        panic!("{full:?}")
    };
    assert!(full.contains("full (at most 50 MiB)"), "{full}");
    d.close().await;

    // Nothing of that was kept, and removing gives the space back.
    let before = store.bytes().await;
    assert!(before > 9 << 20 && before < 12 << 20, "{before}");
    let mut d = begin(&store).await;
    ok(&mut d, "clear", json!([])).await;
    assert!(d.ran("first").await.unwrap() && !d.ran("second").await.unwrap());
    d.commit(Some("second")).await.unwrap();
    assert!(store.bytes().await < 1 << 20);
}

#[tokio::test]
async fn old_calls_are_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(&dir);
    begin(&store).await.commit(Some("old")).await.unwrap();
    let mut d = begin(&store).await;
    sqlx::query("UPDATE calls SET at = at - ?")
        .bind(REMEMBER_MS + 60_000)
        .execute(d.reader().unwrap())
        .await
        .unwrap();
    d.commit(Some("new")).await.unwrap();
    let mut d = begin(&store).await;
    assert!(!d.ran("old").await.unwrap() && d.ran("new").await.unwrap());
    d.close().await;
}

/// A query that takes too long is stopped within SQLite.
#[tokio::test]
async fn slow_queries_end() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(&dir);
    begin(&store).await.commit(Some("x")).await.unwrap();
    let mut d = store
        .begin(Instant::now(), Duration::from_secs(60))
        .await
        .unwrap();
    let forever =
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT max(i) FROM n";
    let e = sqlx::query(forever)
        .execute(d.reader().unwrap())
        .await
        .unwrap_err();
    assert!(matches!(Fault::from(e), Fault::Stop(why) if why.contains("30 s")));
    d.close().await;
}
