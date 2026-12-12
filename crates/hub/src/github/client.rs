//! Mockable GitHub API seam ([`GithubApi`]) + the real HTTP implementation
//! ([`HttpGithub`], REST v3 with `If-None-Match` ETags + one GraphQL query for review
//! threads). Only the Hub holds the token.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// `owner/repo` on GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoRef {
    pub owner: String,
    pub repo: String,
}

impl std::fmt::Display for RepoRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.repo)
    }
}

/// Result of a conditional (`If-None-Match`) GET.
#[derive(Clone, Debug, PartialEq)]
pub enum Conditional<T> {
    /// HTTP 304: cached copy is still valid (doesn't count against the rate limit).
    NotModified,
    Modified {
        etag: Option<String>,
        value: T,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhPull {
    pub number: i64,
    pub title: String,
    /// `open` | `closed`
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub html_url: String,
    pub body: Option<String>,
    /// ISO-8601 from GitHub; bumps on new reviews/comments/pushes.
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhCheckRun {
    /// For GitHub Actions this equals the job id (`/actions/jobs/{id}/logs`).
    pub id: i64,
    pub name: String,
    /// `queued` | `in_progress` | `completed` | ...
    pub status: String,
    /// `success` | `failure` | `neutral` | `cancelled` | `skipped` | `timed_out` | `action_required` | ...
    pub conclusion: Option<String>,
    pub html_url: Option<String>,
    pub output_title: Option<String>,
    pub output_summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhBranch {
    pub name: String,
    pub sha: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhReviewComment {
    pub author: String,
    pub body: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhReviewThread {
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub comments: Vec<GhReviewComment>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewPull {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
}

#[async_trait::async_trait]
pub trait GithubApi: Send + Sync + 'static {
    /// 100 most recently updated PRs (any state).
    async fn list_pulls(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<GhPull>>>;
    async fn get_pull(&self, repo: &RepoRef, number: i64) -> anyhow::Result<GhPull>;
    async fn list_check_runs(
        &self,
        repo: &RepoRef,
        sha: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<GhCheckRun>>>;
    async fn list_branches(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<GhBranch>>>;
    async fn review_threads(
        &self,
        repo: &RepoRef,
        number: i64,
    ) -> anyhow::Result<Vec<GhReviewThread>>;
    async fn create_pull(&self, repo: &RepoRef, pull: &NewPull) -> anyhow::Result<GhPull>;
    /// Plain-text log of a GitHub Actions job.
    async fn job_logs(&self, repo: &RepoRef, job_id: i64) -> anyhow::Result<String>;
}

/// Real client: `reqwest` against `https://api.github.com` (or a GHES base URL).
pub struct HttpGithub {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl HttpGithub {
    pub fn new(token: String) -> anyhow::Result<Self> {
        Self::with_base_url(token, "https://api.github.com".into())
    }

    pub fn with_base_url(token: String, base: String) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("turnout-hub/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            token,
        })
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    async fn conditional<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<T>> {
        let mut rb = self.req(reqwest::Method::GET, path);
        if let Some(e) = etag {
            rb = rb.header(reqwest::header::IF_NONE_MATCH, e);
        }
        let resp = rb.send().await?;
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(Conditional::NotModified);
        }
        let resp = check(resp).await?;
        let etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok(Conditional::Modified {
            etag,
            value: resp.json().await?,
        })
    }
}

async fn check(resp: reqwest::Response) -> anyhow::Result<reqwest::Response> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    anyhow::bail!(
        "GitHub API {status}: {}",
        body.chars().take(500).collect::<String>()
    )
}

// ---- REST wire shapes -------------------------------------------------------------------

#[derive(Deserialize)]
struct WirePull {
    number: i64,
    title: String,
    state: String,
    #[serde(default)]
    draft: bool,
    merged_at: Option<String>,
    head: WireRef,
    base: WireRef,
    html_url: String,
    body: Option<String>,
    updated_at: String,
}
#[derive(Deserialize)]
struct WireRef {
    #[serde(rename = "ref")]
    r#ref: String,
    sha: String,
}
impl From<WirePull> for GhPull {
    fn from(p: WirePull) -> Self {
        GhPull {
            number: p.number,
            title: p.title,
            state: p.state,
            draft: p.draft,
            merged: p.merged_at.is_some(),
            head_ref: p.head.r#ref,
            head_sha: p.head.sha,
            base_ref: p.base.r#ref,
            html_url: p.html_url,
            body: p.body,
            updated_at: p.updated_at,
        }
    }
}
#[derive(Deserialize)]
struct WireChecks {
    check_runs: Vec<WireCheck>,
}
#[derive(Deserialize)]
struct WireCheck {
    id: i64,
    name: String,
    status: String,
    conclusion: Option<String>,
    html_url: Option<String>,
    output: Option<WireCheckOutput>,
}
#[derive(Deserialize)]
struct WireCheckOutput {
    title: Option<String>,
    summary: Option<String>,
}
#[derive(Deserialize)]
struct WireBranch {
    name: String,
    commit: WireSha,
}
#[derive(Deserialize)]
struct WireSha {
    sha: String,
}

const REVIEW_THREADS_QUERY: &str = r#"
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100) {
        nodes {
          isResolved isOutdated path line
          comments(first: 30) { nodes { author { login } body url } }
        }
      }
    }
  }
}"#;

#[async_trait::async_trait]
impl GithubApi for HttpGithub {
    async fn list_pulls(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<GhPull>>> {
        let path = format!(
            "/repos/{}/{}/pulls?state=all&sort=updated&direction=desc&per_page=100",
            repo.owner, repo.repo
        );
        Ok(
            match self.conditional::<Vec<WirePull>>(&path, etag).await? {
                Conditional::NotModified => Conditional::NotModified,
                Conditional::Modified { etag, value } => Conditional::Modified {
                    etag,
                    value: value.into_iter().map(Into::into).collect(),
                },
            },
        )
    }

    async fn get_pull(&self, repo: &RepoRef, number: i64) -> anyhow::Result<GhPull> {
        let path = format!("/repos/{}/{}/pulls/{number}", repo.owner, repo.repo);
        let resp = check(self.req(reqwest::Method::GET, &path).send().await?).await?;
        Ok(resp.json::<WirePull>().await?.into())
    }

    async fn list_check_runs(
        &self,
        repo: &RepoRef,
        sha: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<GhCheckRun>>> {
        let path = format!(
            "/repos/{}/{}/commits/{sha}/check-runs?per_page=100",
            repo.owner, repo.repo
        );
        Ok(match self.conditional::<WireChecks>(&path, etag).await? {
            Conditional::NotModified => Conditional::NotModified,
            Conditional::Modified { etag, value } => Conditional::Modified {
                etag,
                value: value
                    .check_runs
                    .into_iter()
                    .map(|c| GhCheckRun {
                        id: c.id,
                        name: c.name,
                        status: c.status,
                        conclusion: c.conclusion,
                        html_url: c.html_url,
                        output_title: c.output.as_ref().and_then(|o| o.title.clone()),
                        output_summary: c.output.and_then(|o| o.summary),
                    })
                    .collect(),
            },
        })
    }

    async fn list_branches(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<GhBranch>>> {
        let path = format!("/repos/{}/{}/branches?per_page=100", repo.owner, repo.repo);
        Ok(
            match self.conditional::<Vec<WireBranch>>(&path, etag).await? {
                Conditional::NotModified => Conditional::NotModified,
                Conditional::Modified { etag, value } => Conditional::Modified {
                    etag,
                    value: value
                        .into_iter()
                        .map(|b| GhBranch {
                            name: b.name,
                            sha: b.commit.sha,
                        })
                        .collect(),
                },
            },
        )
    }

    async fn review_threads(
        &self,
        repo: &RepoRef,
        number: i64,
    ) -> anyhow::Result<Vec<GhReviewThread>> {
        let body = serde_json::json!({
            "query": REVIEW_THREADS_QUERY,
            "variables": { "owner": repo.owner, "repo": repo.repo, "number": number },
        });
        let resp = check(
            self.req(reqwest::Method::POST, "/graphql")
                .json(&body)
                .send()
                .await?,
        )
        .await?;
        let v: serde_json::Value = resp.json().await?;
        if let Some(errs) = v.get("errors") {
            anyhow::bail!("GitHub GraphQL error: {errs}");
        }
        let nodes = v
            .pointer("/data/repository/pullRequest/reviewThreads/nodes")
            .and_then(|n| n.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(nodes
            .iter()
            .map(|t| GhReviewThread {
                is_resolved: t["isResolved"].as_bool().unwrap_or(false),
                is_outdated: t["isOutdated"].as_bool().unwrap_or(false),
                path: t["path"].as_str().map(str::to_owned),
                line: t["line"].as_i64(),
                comments: t
                    .pointer("/comments/nodes")
                    .and_then(|c| c.as_array())
                    .map(|cs| {
                        cs.iter()
                            .map(|c| GhReviewComment {
                                author: c
                                    .pointer("/author/login")
                                    .and_then(|a| a.as_str())
                                    .unwrap_or("ghost")
                                    .to_owned(),
                                body: c["body"].as_str().unwrap_or_default().to_owned(),
                                url: c["url"].as_str().map(str::to_owned),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .collect())
    }

    async fn create_pull(&self, repo: &RepoRef, pull: &NewPull) -> anyhow::Result<GhPull> {
        let path = format!("/repos/{}/{}/pulls", repo.owner, repo.repo);
        let resp = check(
            self.req(reqwest::Method::POST, &path)
                .json(&serde_json::json!({
                    "title": pull.title,
                    "body": pull.body,
                    "head": pull.head,
                    "base": pull.base,
                    "draft": pull.draft,
                }))
                .send()
                .await?,
        )
        .await?;
        Ok(resp.json::<WirePull>().await?.into())
    }

    async fn job_logs(&self, repo: &RepoRef, job_id: i64) -> anyhow::Result<String> {
        // 302 -> short-lived signed URL; reqwest follows it and drops `Authorization`
        // on the cross-origin hop.
        let path = format!(
            "/repos/{}/{}/actions/jobs/{job_id}/logs",
            repo.owner, repo.repo
        );
        let resp = check(self.req(reqwest::Method::GET, &path).send().await?).await?;
        Ok(resp.text().await?)
    }
}
