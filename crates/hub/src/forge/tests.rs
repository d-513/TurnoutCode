//! The sync against a scripted forge, and each HTTP client against a fake host.

use super::{
    sync::{CommitCiTracker, aggregate_ci, aggregate_commit_ci, sync_commits_ci},
    *,
};
use crate::forge::sync::SyncReport;
use axum::{
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex},
};
use turnout_protocol::{
    api::CommitCiState,
    ids::ProjectId,
    model::{CiStatus, ForgeKind, PrState},
    now_ms,
};

// ---- scripted forge ---------------------------------------------------------------------

/// Answers `NotModified` whenever the caller's ETag is the current one.
#[derive(Default)]
struct Mock {
    pulls: StdMutex<(String, Vec<Pull>)>,
    checks: StdMutex<HashMap<String, (String, Vec<Check>)>>,
    branches: StdMutex<(String, Vec<String>)>,
    threads: StdMutex<Vec<ReviewThread>>,
    calls: StdMutex<Vec<String>>,
}

impl Mock {
    fn log(&self, s: impl Into<String>) {
        self.calls.lock().unwrap().push(s.into());
    }
    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

fn cond<T: Clone>(cur: &str, value: &T, etag: Option<&str>) -> Conditional<T> {
    if etag == Some(cur) {
        Conditional::NotModified
    } else {
        Conditional::Modified {
            etag: Some(cur.to_owned()),
            value: value.clone(),
        }
    }
}

#[async_trait::async_trait]
impl Forge for Mock {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Github
    }
    async fn whoami(&self) -> anyhow::Result<String> {
        Ok("me".into())
    }
    async fn list_pulls(
        &self,
        _: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Pull>>> {
        let p = self.pulls.lock().unwrap();
        let r = cond(&p.0, &p.1, etag);
        self.log(format!(
            "pulls:{}",
            matches!(r, Conditional::NotModified) as u8
        ));
        Ok(r)
    }
    async fn get_pull(&self, _: &RepoRef, n: i64) -> anyhow::Result<Pull> {
        self.pulls
            .lock()
            .unwrap()
            .1
            .iter()
            .find(|p| p.number == n)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("404"))
    }
    async fn checks(
        &self,
        _: &RepoRef,
        sha: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Check>>> {
        let c = self.checks.lock().unwrap();
        let (cur, v) = c.get(sha).cloned().unwrap_or_default();
        let r = cond(&cur, &v, etag);
        self.log(format!(
            "checks:{sha}:{}",
            matches!(r, Conditional::NotModified) as u8
        ));
        Ok(r)
    }
    async fn list_branches(
        &self,
        _: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<String>>> {
        let b = self.branches.lock().unwrap();
        let r = cond(&b.0, &b.1, etag);
        self.log(format!(
            "branches:{}",
            matches!(r, Conditional::NotModified) as u8
        ));
        Ok(r)
    }
    async fn review_threads(&self, _: &RepoRef, n: i64) -> anyhow::Result<Vec<ReviewThread>> {
        self.log(format!("threads:{n}"));
        Ok(self.threads.lock().unwrap().clone())
    }
    async fn create_pull(&self, _: &RepoRef, _: &NewPull) -> anyhow::Result<Pull> {
        unreachable!()
    }
    async fn job_log(&self, _: &RepoRef, c: &Check) -> anyhow::Result<String> {
        Ok((0..200)
            .map(|i| format!("job{} line {i}", c.id))
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

fn pull(n: i64, sha: &str, updated: &str) -> Pull {
    Pull {
        number: n,
        title: format!("PR {n}"),
        state: PrState::Open,
        head_ref: format!("feat/{n}"),
        head_sha: sha.into(),
        base_ref: "main".into(),
        url: format!("https://github.com/o/r/pull/{n}"),
        updated_at: updated.into(),
    }
}

fn check(id: i64, state: CheckState, result: &str) -> Check {
    Check {
        id,
        name: format!("job-{id}"),
        state,
        result: result.into(),
        url: None,
        title: Some("Tests failed".into()),
        summary: None,
        started_at: None,
        finished_at: None,
    }
}

fn thread(resolved: bool, outdated: bool, path: Option<&str>, line: Option<i64>) -> ReviewThread {
    ReviewThread {
        resolved,
        outdated,
        path: path.map(Into::into),
        line,
        comments: vec![],
    }
}

async fn db_with_project(origin: &str) -> (SqlitePool, ProjectId) {
    let db = crate::db::test_pool().await;
    let pid = ProjectId::new();
    sqlx::query(
        "INSERT INTO projects (id, name, bare_repo_path, origin_url, default_branch, created_at)
         VALUES (?, 'p', '/x', ?, 'main', 0)",
    )
    .bind(pid.to_string())
    .bind(origin)
    .execute(&db)
    .await
    .unwrap();
    (db, pid)
}

fn repo() -> RepoRef {
    RepoRef { path: "o/r".into() }
}

#[test]
fn helpers() {
    use CheckState::*;
    assert_eq!(aggregate_ci(&[]), None);
    assert_eq!(
        aggregate_ci(&[check(1, Passed, "success"), check(2, Neutral, "skipped")]),
        Some(CiStatus::Success)
    );
    assert_eq!(
        aggregate_ci(&[check(1, Passed, "success"), check(2, Pending, "running")]),
        Some(CiStatus::Pending)
    );
    assert_eq!(
        aggregate_ci(&[check(1, Failed, "timed_out"), check(2, Pending, "queued")]),
        Some(CiStatus::Failure)
    );
    let (t, b) = draft_pr(
        "Add auth",
        Some("Adds login."),
        &["c1".into(), "c2".into()],
        " a.rs | 2 +-",
    );
    assert_eq!(t, "Add auth");
    assert!(b.starts_with("Adds login.") && b.contains("- c2\n- c1") && b.contains("a.rs"));
    assert_eq!(pr_ref(ForgeKind::Gitlab, 3), "MR !3");
    assert_eq!(pr_ref(ForgeKind::Gitea, 3), "PR #3");
}

#[tokio::test]
async fn etags_and_pr_ci_sync() {
    let (db, pid) = db_with_project("https://github.com/o/r.git").await;
    let mock = Mock::default();
    *mock.pulls.lock().unwrap() = ("p1".into(), vec![pull(1, "sha1", "t1")]);
    mock.checks.lock().unwrap().insert(
        "sha1".into(),
        (
            "c1".into(),
            vec![check(10, CheckState::Pending, "in_progress")],
        ),
    );
    *mock.branches.lock().unwrap() = ("b1".into(), vec![]);
    *mock.threads.lock().unwrap() = vec![
        thread(false, false, Some("a.rs"), Some(3)),
        thread(true, false, None, None),
    ];
    let sync = ForgeSync::default();

    // First poll: everything new, row inserted.
    let r = sync.sync_project(&db, pid, &mock, &repo()).await.unwrap();
    assert!(!r.pulls_not_modified && r.branches_changed);
    assert_eq!(r.updated_prs.len(), 1);
    let pr = &r.updated_prs[0];
    assert_eq!(
        (pr.state, pr.ci_status, pr.unresolved_cnt, pr.forge),
        (PrState::Open, Some(CiStatus::Pending), 1, ForgeKind::Github)
    );
    assert_eq!(
        (pr.branch.as_str(), pr.url.as_str()),
        ("feat/1", "https://github.com/o/r/pull/1")
    );
    assert_eq!(
        crate::db::prs::get(&db, pid, 1).await.unwrap().as_ref(),
        Some(pr)
    );
    assert_eq!(
        mock.take_calls(),
        vec!["pulls:0", "checks:sha1:0", "threads:1", "branches:0"]
    );
    let etag: Option<String> =
        sqlx::query_scalar("SELECT pulls_etag FROM origin_sync_state WHERE project_id = ?")
            .bind(pid.to_string())
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(etag.as_deref(), Some("p1"));

    // Second poll: nothing changed, no thread refetch, no updates.
    let r = sync.sync_project(&db, pid, &mock, &repo()).await.unwrap();
    assert_eq!(
        r,
        SyncReport {
            pulls_not_modified: true,
            updated_prs: vec![],
            updated_commit_ci: vec![],
            branches_changed: false
        }
    );
    assert_eq!(
        mock.take_calls(),
        vec!["pulls:1", "checks:sha1:1", "branches:1"]
    );

    // CI fails while the list is unchanged: CI still updates.
    mock.checks.lock().unwrap().insert(
        "sha1".into(),
        ("c2".into(), vec![check(10, CheckState::Failed, "failure")]),
    );
    let r = sync.sync_project(&db, pid, &mock, &repo()).await.unwrap();
    assert!(r.pulls_not_modified);
    assert_eq!(r.updated_prs.len(), 1);
    assert_eq!(r.updated_prs[0].ci_status, Some(CiStatus::Failure));

    // Merged: state changes; merged PRs are not polled for CI.
    let mut merged = pull(1, "sha1", "t2");
    merged.state = PrState::Merged;
    *mock.pulls.lock().unwrap() = ("p2".into(), vec![merged]);
    mock.take_calls();
    let r = sync.sync_project(&db, pid, &mock, &repo()).await.unwrap();
    assert_eq!(r.updated_prs.len(), 1);
    assert_eq!(r.updated_prs[0].state, PrState::Merged);
    assert_eq!(
        r.updated_prs[0].ci_status,
        Some(CiStatus::Failure),
        "last CI status kept"
    );
    assert_eq!(mock.take_calls(), vec!["pulls:0", "branches:1"]);
}

#[tokio::test]
async fn review_and_ci_contexts() {
    let mock = Mock::default();
    *mock.pulls.lock().unwrap() = ("p".into(), vec![pull(7, "abcdef0123456789", "t")]);
    mock.checks.lock().unwrap().insert(
        "abcdef0123456789".into(),
        (
            "c".into(),
            vec![
                check(1, CheckState::Passed, "success"),
                check(2, CheckState::Failed, "failure"),
            ],
        ),
    );
    let said = |author: &str, body: &str| ReviewComment {
        author: author.into(),
        body: body.into(),
    };
    *mock.threads.lock().unwrap() = vec![
        ReviewThread {
            comments: vec![said("bob", "stale")],
            ..thread(false, true, Some("old.rs"), None)
        },
        ReviewThread {
            comments: vec![said("alice", "rename this")],
            ..thread(false, false, Some("src/a.rs"), Some(12))
        },
        thread(true, false, None, None),
    ];
    let (_, ctx) = address_reviews_context(&mock, &repo(), 7).await.unwrap();
    assert!(ctx.contains("PR #7"));
    assert!(ctx.contains("### Thread 1 — `src/a.rs:12`"));
    assert!(ctx.contains("**@alice**: rename this"));
    assert!(ctx.contains("### Thread 2 — `old.rs` (outdated)"));
    assert!(!ctx.contains("Thread 3"));

    let (_, ctx) = fix_ci_context(&mock, &repo(), 7).await.unwrap();
    assert!(ctx.contains("## job-2 — failure"));
    assert!(!ctx.contains("## job-1"));
    assert!(ctx.contains("job2 line 199"));
    assert!(!ctx.contains("job2 line 49\n"), "only the tail is kept");
    assert!(ctx.contains("abcdef012345"));
}

// ---- fake hosts --------------------------------------------------------------------------

/// What a fake host was asked: method, path with query, headers, body.
type Seen = Arc<StdMutex<Vec<(String, String, HeaderMap, Value)>>>;

/// Serves `routes[(method, path?query)] = json` (else 404) on an ephemeral port.
async fn fake_host(routes: Vec<(&'static str, String, Value)>) -> (String, Seen) {
    let routes: Arc<HashMap<(String, String), Value>> = Arc::new(
        routes
            .into_iter()
            .map(|(m, p, v)| ((m.to_owned(), p), v))
            .collect(),
    );
    let seen: Seen = Default::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let (routes, log) = (routes.clone(), log.clone());
            async move {
                let path = uri
                    .path_and_query()
                    .map(|p| p.as_str())
                    .unwrap_or("")
                    .to_owned();
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                log.lock()
                    .unwrap()
                    .push((method.to_string(), path.clone(), headers, body));
                match routes.get(&(method.to_string(), path)) {
                    Some(Value::String(text)) => (StatusCode::OK, text.clone()),
                    Some(v) => (StatusCode::OK, v.to_string()),
                    None => (StatusCode::NOT_FOUND, "{\"message\":\"404\"}".into()),
                }
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

fn header(seen: &Seen, i: usize, name: &str) -> String {
    let s = seen.lock().unwrap();
    s[i].2
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn gitlab_over_http() {
    let p = "/api/v4/projects/group%2Fsub%2Frepo";
    let mr = |iid: i64, state: &str, draft: bool| {
        json!({
            "iid": iid, "id": 900 + iid, "title": format!("MR {iid}"), "state": state, "draft": draft,
            "source_branch": format!("feat/{iid}"), "target_branch": "main", "sha": "abc123",
            "web_url": format!("https://gl.example/group/sub/repo/-/merge_requests/{iid}"),
            "description": "", "updated_at": "2026-12-01T10:00:00Z",
        })
    };
    let (base, seen) = fake_host(vec![
        ("GET", "/api/v4/user".into(), json!({"username": "ann"})),
        (
            "GET",
            format!("{p}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=100"),
            json!([mr(1, "opened", false), mr(2, "opened", true), mr(3, "merged", false), mr(4, "closed", false)]),
        ),
        ("GET", format!("{p}/merge_requests/1"), mr(1, "opened", false)),
        (
            "GET",
            format!("{p}/repository/commits/abc123/statuses?per_page=100"),
            json!([
                {"id": 51, "name": "test", "status": "failed", "allow_failure": false, "target_url": "https://gl.example/j/51"},
                {"id": 52, "name": "lint", "status": "failed", "allow_failure": true},
                {"id": 53, "name": "build", "status": "success"},
                {"id": 54, "name": "deploy", "status": "manual"},
            ]),
        ),
        ("GET", format!("{p}/jobs/51/trace"), json!("step 1\nassertion failed")),
        (
            "GET",
            format!("{p}/merge_requests/1/discussions?per_page=100"),
            json!([
                {"notes": [{"author": {"username": "bob"}, "body": "nit", "system": false, "resolvable": true, "resolved": false,
                            "position": {"new_path": "src/a.rs", "new_line": 4, "old_path": "src/a.rs"}},
                           {"author": {"username": "ann"}, "body": "ok", "resolvable": true, "resolved": false}]},
                {"notes": [{"author": {"username": "bob"}, "body": "done", "resolvable": true, "resolved": true}]},
                {"notes": [{"author": {"username": "gitlab"}, "body": "added 1 commit", "system": true, "resolvable": false}]},
            ]),
        ),
        ("POST", format!("{p}/merge_requests"), mr(5, "opened", true)),
        ("GET", format!("{p}/repository/branches?per_page=100"), json!([{"name": "main"}])),
    ])
    .await;
    let gl = client(ForgeKind::Gitlab, &base, "glpat-x").unwrap();
    let repo = RepoRef {
        path: "group/sub/repo".into(),
    };
    assert_eq!(gl.whoami().await.unwrap(), "ann");
    assert_eq!(header(&seen, 0, "private-token"), "glpat-x");

    let Conditional::Modified { etag, value } = gl.list_pulls(&repo, None).await.unwrap() else {
        panic!("modified")
    };
    let states: Vec<_> = value.iter().map(|p| (p.number, p.state)).collect();
    assert_eq!(
        states,
        [
            (1, PrState::Open),
            (2, PrState::Draft),
            (3, PrState::Merged),
            (4, PrState::Closed)
        ]
    );
    assert_eq!(value[0].head_ref, "feat/1");
    // No ETag from the host: an unchanged body counts as not modified.
    assert_eq!(
        gl.list_pulls(&repo, etag.as_deref()).await.unwrap(),
        Conditional::NotModified
    );

    let Conditional::Modified { value: checks, .. } =
        gl.checks(&repo, "abc123", None).await.unwrap()
    else {
        panic!("modified")
    };
    let states: Vec<_> = checks.iter().map(|c| c.state).collect();
    use CheckState::*;
    assert_eq!(states, [Failed, Neutral, Passed, Neutral]);
    assert_eq!(aggregate_ci(&checks), Some(CiStatus::Failure));

    let threads = gl.review_threads(&repo, 1).await.unwrap();
    assert_eq!(threads.len(), 2);
    assert!(!threads[0].resolved && threads[1].resolved);
    assert_eq!(
        (
            threads[0].path.as_deref(),
            threads[0].line,
            threads[0].comments.len()
        ),
        (Some("src/a.rs"), Some(4), 2)
    );

    let (_, ctx) = fix_ci_context(gl.as_ref(), &repo, 1).await.unwrap();
    assert!(ctx.contains("CI is failing on MR !1"), "{ctx}");
    assert!(
        ctx.contains("## test — failed") && ctx.contains("assertion failed"),
        "{ctx}"
    );
    assert!(!ctx.contains("## lint"), "allowed to fail: {ctx}");

    let made = gl
        .create_pull(
            &repo,
            &NewPull {
                title: "Add x".into(),
                body: "b".into(),
                head: "feat/5".into(),
                base: "main".into(),
                draft: true,
            },
        )
        .await
        .unwrap();
    assert_eq!((made.number, made.state), (5, PrState::Draft));
    let body = seen.lock().unwrap().last().unwrap().3.clone();
    assert_eq!(
        body,
        json!({"source_branch": "feat/5", "target_branch": "main", "title": "Draft: Add x", "description": "b"})
    );

    // The whole sync, into the database.
    let (db, pid) = db_with_project("git@gl.example:group/sub/repo.git").await;
    let r = ForgeSync::default()
        .sync_project(&db, pid, gl.as_ref(), &repo)
        .await
        .unwrap();
    let one = r.updated_prs.iter().find(|p| p.number == 1).unwrap();
    assert_eq!(
        (one.forge, one.ci_status, one.unresolved_cnt),
        (ForgeKind::Gitlab, Some(CiStatus::Failure), 1)
    );
    assert!(one.url.ends_with("/merge_requests/1"));
}

#[tokio::test]
async fn gitea_over_http() {
    let pr = |n: i64, state: &str, merged: bool, title: &str| {
        json!({
            "number": n, "title": title, "state": state, "merged": merged,
            "head": {"ref": format!("feat/{n}"), "sha": "def456"}, "base": {"ref": "main", "sha": "000"},
            "html_url": format!("https://codeberg.org/o/r/pulls/{n}"), "body": "", "updated_at": "2026-12-01T10:00:00Z",
        })
    };
    let (base, seen) = fake_host(vec![
        ("GET", "/api/v1/user".into(), json!({"login": "ann"})),
        (
            "GET",
            "/api/v1/repos/o/r/pulls?state=all&sort=recentupdate&limit=50".into(),
            json!([pr(1, "open", false, "Add x"), pr(2, "open", false, "WIP: later"), pr(3, "closed", true, "Done")]),
        ),
        ("GET", "/api/v1/repos/o/r/pulls/1".into(), pr(1, "open", false, "Add x")),
        (
            "GET",
            "/api/v1/repos/o/r/commits/def456/status".into(),
            json!({"state": "failure", "statuses": [
                {"id": 7, "status": "failure", "context": "ci / test", "target_url": "https://codeberg.org/o/r/actions/runs/1/jobs/0", "description": "Failing after 3s", "created_at": "2026-12-01T12:00:00Z", "updated_at": "2026-12-01T12:00:03Z"},
                {"id": 8, "status": "success", "context": "ci / lint", "created_at": "2026-12-01T12:00:00Z", "updated_at": "2026-12-01T12:00:02Z"},
            ]}),
        ),
        (
            "GET",
            "/api/v1/repos/o/r/pulls/1/reviews".into(),
            json!([{"id": 31, "state": "REQUEST_CHANGES", "stale": false, "dismissed": false, "comments_count": 2},
                   {"id": 32, "state": "APPROVED", "comments_count": 0}]),
        ),
        (
            "GET",
            "/api/v1/repos/o/r/pulls/1/reviews/31/comments".into(),
            json!([{"body": "rename", "user": {"login": "bob"}, "path": "a.go", "position": 9, "resolver": null},
                   {"body": "typo", "user": {"login": "bob"}, "path": "b.go", "position": 2, "resolver": {"login": "ann"}}]),
        ),
        ("POST", "/api/v1/repos/o/r/pulls".into(), pr(4, "open", false, "WIP: New")),
    ])
    .await;
    let gt = client(ForgeKind::Gitea, &base, "tok").unwrap();
    assert_eq!(gt.whoami().await.unwrap(), "ann");
    assert_eq!(header(&seen, 0, "authorization"), "token tok");

    let Conditional::Modified { value, .. } = gt.list_pulls(&repo(), None).await.unwrap() else {
        panic!("modified")
    };
    let states: Vec<_> = value.iter().map(|p| p.state).collect();
    assert_eq!(states, [PrState::Open, PrState::Draft, PrState::Merged]);

    let Conditional::Modified { value: checks, .. } =
        gt.checks(&repo(), "def456", None).await.unwrap()
    else {
        panic!("modified")
    };
    assert_eq!(aggregate_ci(&checks), Some(CiStatus::Failure));

    let threads = gt.review_threads(&repo(), 1).await.unwrap();
    assert_eq!(threads.iter().filter(|t| !t.resolved).count(), 1);
    let (_, ctx) = address_reviews_context(gt.as_ref(), &repo(), 1)
        .await
        .unwrap();
    assert!(ctx.contains("`a.go:9`") && ctx.contains("**@bob**: rename") && !ctx.contains("typo"));
    let (_, ctx) = fix_ci_context(gt.as_ref(), &repo(), 1).await.unwrap();
    assert!(
        ctx.contains("## ci / test — failure") && ctx.contains("logs unavailable"),
        "{ctx}"
    );

    let made = gt
        .create_pull(
            &repo(),
            &NewPull {
                title: "New".into(),
                body: "b".into(),
                head: "feat/4".into(),
                base: "main".into(),
                draft: true,
            },
        )
        .await
        .unwrap();
    assert_eq!((made.number, made.state), (4, PrState::Draft));
    let body = seen.lock().unwrap().last().unwrap().3.clone();
    assert_eq!(body["title"], "WIP: New");
}

#[tokio::test]
async fn github_over_http() {
    let (base, seen) = fake_host(vec![
        ("GET", "/api/v3/user".into(), json!({"login": "octo"})),
        (
            "GET",
            "/api/v3/repos/o/r/commits/s1/check-runs?per_page=100".into(),
            json!({"check_runs": [
                {"id": 1, "name": "a", "status": "completed", "conclusion": "success", "html_url": "https://gh.example/1", "started_at": "2026-12-01T10:00:00Z", "completed_at": "2026-12-01T10:01:30Z"},
                {"id": 2, "name": "b", "status": "completed", "conclusion": "skipped"},
                {"id": 3, "name": "c", "status": "in_progress", "conclusion": null, "started_at": "2026-12-01T10:02:00Z"},
            ]}),
        ),
        (
            "GET",
            "/api/v3/repos/o/r/commits/s1/status".into(),
            json!({"state": "success", "statuses": [
                {"id": 99, "context": "deploy/vercel", "state": "success", "target_url": "https://vercel.example/1", "description": "Preview ready", "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:00:45Z"},
            ]}),
        ),
    ])
    .await;
    // GitHub Enterprise lives under /api/v3.
    let gh = client(ForgeKind::Github, &base, "ghp").unwrap();
    assert_eq!(gh.whoami().await.unwrap(), "octo");
    assert_eq!(header(&seen, 0, "authorization"), "Bearer ghp");
    let Conditional::Modified { etag, value } = gh.checks(&repo(), "s1", None).await.unwrap()
    else {
        panic!("modified")
    };
    assert_eq!(value.len(), 4);
    assert_eq!(aggregate_ci(&value), Some(CiStatus::Pending));
    let ci = aggregate_commit_ci(&value, 1234).unwrap();
    assert_eq!(ci.state, CommitCiState::Running);
    // Running check sorts before passed and neutral.
    assert_eq!(ci.checks[0].name, "c");
    assert_eq!(ci.checks[0].state, CommitCiState::Running);
    assert!(ci.checks.iter().any(|c| c.name == "deploy/vercel"
        && c.state == CommitCiState::Passed
        && c.url.as_deref() == Some("https://vercel.example/1")
        && c.started_at.as_deref() == Some("2026-12-01T10:00:00Z")
        && c.finished_at.as_deref() == Some("2026-12-01T10:00:45Z")));
    // Unchanged body on both endpoints yields NotModified with the composite ETag.
    assert_eq!(
        gh.checks(&repo(), "s1", etag.as_deref()).await.unwrap(),
        Conditional::NotModified
    );
}

#[tokio::test]
async fn gitlab_pipelines_fallback_and_timestamps() {
    let p = "/api/v4/projects/group%2Frepo";
    let (base, _) = fake_host(vec![
        (
            "GET",
            format!("{p}/repository/commits/pipe1/statuses?per_page=100"),
            json!([]),
        ),
        (
            "GET",
            format!("{p}/pipelines?sha=pipe1&per_page=20"),
            json!([
                {"id": 77, "status": "running", "web_url": "https://gl.example/group/repo/-/pipelines/77", "source": "push", "created_at": "2026-12-01T11:00:00Z", "updated_at": "2026-12-01T11:01:00Z"},
            ]),
        ),
    ])
    .await;
    let gl = client(ForgeKind::Gitlab, &base, "tok").unwrap();
    let repo = RepoRef {
        path: "group/repo".into(),
    };
    let Conditional::Modified { etag, value } = gl.checks(&repo, "pipe1", None).await.unwrap()
    else {
        panic!("modified")
    };
    assert_eq!(value.len(), 1);
    assert_eq!(value[0].name, "Pipeline #77");
    assert_eq!(value[0].state, CheckState::Running);
    assert_eq!(
        value[0].url.as_deref(),
        Some("https://gl.example/group/repo/-/pipelines/77")
    );
    assert_eq!(value[0].started_at.as_deref(), Some("2026-12-01T11:00:00Z"));
    assert_eq!(value[0].finished_at, None);
    assert_eq!(
        gl.checks(&repo, "pipe1", etag.as_deref()).await.unwrap(),
        Conditional::NotModified
    );
}

#[tokio::test]
async fn commit_ci_persistence_and_ttl() {
    let (db, pid) = db_with_project("https://github.com/o/r.git").await;
    let mock = Mock::default();
    mock.checks.lock().unwrap().insert(
        "sha-pass".into(),
        (
            "e1".into(),
            vec![
                check(1, CheckState::Passed, "success"),
                check(2, CheckState::Neutral, "skipped"),
            ],
        ),
    );
    mock.checks.lock().unwrap().insert(
        "sha-run".into(),
        (
            "e2".into(),
            vec![
                check(3, CheckState::Passed, "success"),
                check(4, CheckState::Running, "in_progress"),
            ],
        ),
    );
    let tracker = CommitCiTracker::default();
    let now = now_ms();
    let commits = vec![
        ("sha-pass".into(), now - 10_000),
        ("sha-run".into(), now - 5_000),
        ("sha-empty".into(), now - 1_000),
    ];

    // First sync fetches all three, persists them, and returns updates for the two with checks.
    let updates = sync_commits_ci(&db, &tracker, pid, &mock, &repo(), &commits, false).await;
    assert_eq!(updates.len(), 2);
    let by_sha: HashMap<_, _> = updates.into_iter().map(|u| (u.sha, u.ci)).collect();
    assert_eq!(by_sha["sha-pass"].state, CommitCiState::Passed);
    assert_eq!(by_sha["sha-run"].state, CommitCiState::Running);

    let cached = crate::db::commit_ci::get_for_shas(
        &db,
        pid,
        &["sha-pass".into(), "sha-run".into(), "sha-empty".into()],
    )
    .await
    .unwrap();
    assert_eq!(
        cached["sha-pass"].ci.as_ref().map(|c| c.state),
        Some(CommitCiState::Passed)
    );
    assert!(
        cached["sha-empty"].ci.is_none(),
        "empty checks stored as none"
    );
    mock.take_calls();

    // Immediate second sync skips all three due to TTL (zero forge API calls).
    let updates2 = sync_commits_ci(&db, &tracker, pid, &mock, &repo(), &commits, false).await;
    assert!(updates2.is_empty());
    assert!(mock.take_calls().is_empty());

    // Forced sync re-checks with ETags; when sha-run fails, it updates DB and emits an update.
    mock.checks.lock().unwrap().insert(
        "sha-run".into(),
        (
            "e3".into(),
            vec![
                check(3, CheckState::Passed, "success"),
                check(4, CheckState::Failed, "failure"),
            ],
        ),
    );
    let updates3 = sync_commits_ci(&db, &tracker, pid, &mock, &repo(), &commits, true).await;
    assert_eq!(updates3.len(), 1);
    assert_eq!(updates3[0].sha, "sha-run");
    assert_eq!(updates3[0].ci.state, CommitCiState::Failed);
    assert_eq!(updates3[0].ci.checks[0].name, "job-4");
}

#[test]
fn git_logins_per_host() {
    let a = |kind, base: &str, token: Option<&str>| hosts::Account {
        id: "x".into(),
        kind,
        base_url: base.into(),
        host: origin::host_of(base).unwrap(),
        token: token.map(Into::into),
        from_env: false,
    };
    let creds = hosts::git_credentials(&[
        a(
            ForgeKind::Gitlab,
            "https://gitlab.example.com",
            Some("glpat"),
        ),
        a(ForgeKind::Gitea, "http://localhost:3000/", Some("t")),
        a(ForgeKind::Github, "https://github.com", None),
    ]);
    let basic = |s: &str| {
        format!(
            "Authorization: Basic {}",
            crate::git::base64_encode(s.as_bytes())
        )
    };
    assert_eq!(
        creds,
        [
            (
                "https://gitlab.example.com/".to_owned(),
                basic("oauth2:glpat")
            ),
            (
                "http://localhost:3000/".to_owned(),
                basic("x-access-token:t")
            ),
        ]
    );
}
