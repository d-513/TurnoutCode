//! GitHub (and GitHub Enterprise): REST v3 with ETags, one GraphQL query for review threads.

use super::{
    Check, CheckState, Conditional, Forge, NewPull, Pull, RepoRef, ReviewComment, ReviewThread,
    http::Http,
};
use serde::Deserialize;
use turnout_protocol::model::{ForgeKind, PrState};

pub struct Github {
    http: Http,
    graphql: String,
}

impl Github {
    /// `web`: `https://github.com` or a GitHub Enterprise address.
    pub fn new(web: &str, token: &str) -> anyhow::Result<Self> {
        let web = web.trim_end_matches('/');
        let (api, graphql) = if web == "https://github.com" {
            (
                "https://api.github.com".to_owned(),
                "https://api.github.com/graphql".to_owned(),
            )
        } else {
            (format!("{web}/api/v3"), format!("{web}/api/graphql"))
        };
        Self::with_api(&api, &graphql, token)
    }

    pub fn with_api(api: &str, graphql: &str, token: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: Http::new(
                "GitHub",
                api,
                ("Authorization", format!("Bearer {token}")),
                vec![
                    ("Accept", "application/vnd.github+json"),
                    ("X-GitHub-Api-Version", "2022-11-28"),
                ],
            )?,
            graphql: graphql.to_owned(),
        })
    }
}

fn split(repo: &RepoRef) -> anyhow::Result<(&str, &str)> {
    repo.path
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("{repo} is not owner/repo"))
}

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
    updated_at: String,
}
#[derive(Deserialize)]
struct WireRef {
    #[serde(rename = "ref")]
    r#ref: String,
    sha: String,
}
impl From<WirePull> for Pull {
    fn from(p: WirePull) -> Self {
        let state = if p.merged_at.is_some() {
            PrState::Merged
        } else if p.state == "closed" {
            PrState::Closed
        } else if p.draft {
            PrState::Draft
        } else {
            PrState::Open
        };
        Pull {
            number: p.number,
            title: p.title,
            state,
            head_ref: p.head.r#ref,
            head_sha: p.head.sha,
            base_ref: p.base.r#ref,
            url: p.html_url,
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
}
#[derive(Deserialize)]
struct WireUser {
    login: String,
}

fn check_state(status: &str, conclusion: Option<&str>) -> CheckState {
    match conclusion {
        Some("failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure") => {
            CheckState::Failed
        }
        _ if status != "completed" => CheckState::Pending,
        Some("success") => CheckState::Passed,
        _ => CheckState::Neutral,
    }
}

const REVIEW_THREADS_QUERY: &str = r#"
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100) {
        nodes {
          isResolved isOutdated path line
          comments(first: 30) { nodes { author { login } body } }
        }
      }
    }
  }
}"#;

#[async_trait::async_trait]
impl Forge for Github {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Github
    }

    async fn whoami(&self) -> anyhow::Result<String> {
        Ok(self.http.get::<WireUser>("/user").await?.login)
    }

    async fn list_pulls(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Pull>>> {
        let path =
            format!("/repos/{repo}/pulls?state=all&sort=updated&direction=desc&per_page=100");
        Ok(self
            .http
            .conditional::<Vec<WirePull>>(&path, etag)
            .await?
            .map(|v| v.into_iter().map(Into::into).collect()))
    }

    async fn get_pull(&self, repo: &RepoRef, number: i64) -> anyhow::Result<Pull> {
        let path = format!("/repos/{repo}/pulls/{number}");
        Ok(self.http.get::<WirePull>(&path).await?.into())
    }

    async fn checks(
        &self,
        repo: &RepoRef,
        sha: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Check>>> {
        let path = format!("/repos/{repo}/commits/{sha}/check-runs?per_page=100");
        Ok(self
            .http
            .conditional::<WireChecks>(&path, etag)
            .await?
            .map(|v| {
                v.check_runs
                    .into_iter()
                    .map(|c| Check {
                        id: c.id,
                        state: check_state(&c.status, c.conclusion.as_deref()),
                        result: c.conclusion.unwrap_or(c.status),
                        name: c.name,
                        url: c.html_url,
                        title: c.output.as_ref().and_then(|o| o.title.clone()),
                        summary: c.output.and_then(|o| o.summary),
                    })
                    .collect()
            }))
    }

    async fn list_branches(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<String>>> {
        let path = format!("/repos/{repo}/branches?per_page=100");
        Ok(self
            .http
            .conditional::<Vec<WireBranch>>(&path, etag)
            .await?
            .map(|v| v.into_iter().map(|b| b.name).collect()))
    }

    async fn review_threads(
        &self,
        repo: &RepoRef,
        number: i64,
    ) -> anyhow::Result<Vec<ReviewThread>> {
        let (owner, name) = split(repo)?;
        let body = serde_json::json!({
            "query": REVIEW_THREADS_QUERY,
            "variables": { "owner": owner, "repo": name, "number": number },
        });
        let v: serde_json::Value = self.http.post(&self.graphql, &body).await?;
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
            .map(|t| ReviewThread {
                resolved: t["isResolved"].as_bool().unwrap_or(false),
                outdated: t["isOutdated"].as_bool().unwrap_or(false),
                path: t["path"].as_str().map(str::to_owned),
                line: t["line"].as_i64(),
                comments: t
                    .pointer("/comments/nodes")
                    .and_then(|c| c.as_array())
                    .map(|cs| {
                        cs.iter()
                            .map(|c| ReviewComment {
                                author: c
                                    .pointer("/author/login")
                                    .and_then(|a| a.as_str())
                                    .unwrap_or("ghost")
                                    .to_owned(),
                                body: c["body"].as_str().unwrap_or_default().to_owned(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .collect())
    }

    async fn create_pull(&self, repo: &RepoRef, pull: &NewPull) -> anyhow::Result<Pull> {
        let path = format!("/repos/{repo}/pulls");
        let body = serde_json::json!({
            "title": pull.title,
            "body": pull.body,
            "head": pull.head,
            "base": pull.base,
            "draft": pull.draft,
        });
        Ok(self.http.post::<WirePull>(&path, &body).await?.into())
    }

    async fn job_log(&self, repo: &RepoRef, check: &Check) -> anyhow::Result<String> {
        // For GitHub Actions the check run id is the job id. 302 -> short-lived signed URL;
        // reqwest follows it and drops `Authorization` on the cross-origin hop.
        self.http
            .get_text(&format!("/repos/{repo}/actions/jobs/{}/logs", check.id))
            .await
    }
}
