//! Gitea and Forgejo (Codeberg and self-hosted), API v1: pull requests, combined commit status,
//! review comments. There is no API for the logs of Actions jobs: "fix CI" gets the statuses.

use super::{
    Check, CheckState, Conditional, Forge, NewPull, Pull, RepoRef, ReviewComment, ReviewThread,
    http::{Http, non_empty},
};
use serde::Deserialize;
use turnout_protocol::model::{ForgeKind, PrState};

pub struct Gitea {
    http: Http,
}

impl Gitea {
    /// `web`: e.g. `https://codeberg.org` or `https://example.com/gitea`.
    pub fn new(web: &str, token: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: Http::new(
                "Gitea",
                &format!("{}/api/v1", web.trim_end_matches('/')),
                ("Authorization", format!("token {token}")),
                vec![("Accept", "application/json")],
            )?,
        })
    }
}

/// Title prefixes that make a pull request a draft ("work in progress").
const WIP: &[&str] = &["WIP:", "[WIP]", "Draft:", "[Draft]"];

#[derive(Deserialize)]
struct WirePull {
    number: i64,
    title: String,
    /// `open` | `closed`
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    merged: bool,
    head: WireRef,
    base: WireRef,
    html_url: String,
    updated_at: String,
}
#[derive(Deserialize)]
struct WireRef {
    #[serde(rename = "ref")]
    r#ref: String,
    #[serde(default)]
    sha: String,
}
impl From<WirePull> for Pull {
    fn from(p: WirePull) -> Self {
        let wip = p.draft
            || WIP.iter().any(|w| {
                p.title
                    .to_ascii_lowercase()
                    .starts_with(&w.to_ascii_lowercase())
            });
        let state = if p.merged {
            PrState::Merged
        } else if p.state == "closed" {
            PrState::Closed
        } else if wip {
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
struct WireCombined {
    #[serde(default)]
    statuses: Option<Vec<WireStatus>>,
}
#[derive(Deserialize)]
struct WireStatus {
    id: i64,
    /// `pending` | `success` | `error` | `failure` | `warning`
    status: String,
    context: String,
    target_url: Option<String>,
    description: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
}

fn check_state(status: &str) -> CheckState {
    match status {
        "success" => CheckState::Passed,
        "error" | "failure" => CheckState::Failed,
        "running" => CheckState::Running,
        "cancelled" | "canceled" => CheckState::Cancelled,
        "warning" => CheckState::Neutral,
        _ => CheckState::Pending,
    }
}

#[derive(Deserialize)]
struct WireBranch {
    name: String,
}
#[derive(Deserialize)]
struct WireUser {
    login: String,
}
#[derive(Deserialize)]
struct WireReview {
    id: i64,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    comments_count: i64,
}
#[derive(Deserialize)]
struct WireReviewComment {
    body: String,
    user: Option<WireUser>,
    path: Option<String>,
    #[serde(default)]
    position: i64,
    resolver: Option<WireUser>,
}

#[async_trait::async_trait]
impl Forge for Gitea {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Gitea
    }

    async fn whoami(&self) -> anyhow::Result<String> {
        Ok(self.http.get::<WireUser>("/user").await?.login)
    }

    async fn list_pulls(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Pull>>> {
        let path = format!("/repos/{repo}/pulls?state=all&sort=recentupdate&limit=50");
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
        // The latest status per context.
        let path = format!("/repos/{repo}/commits/{sha}/status");
        Ok(self
            .http
            .conditional::<WireCombined>(&path, etag)
            .await?
            .map(|c| {
                c.statuses
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| {
                        let state = check_state(&s.status);
                        let finished_at =
                            (!matches!(state, CheckState::Pending | CheckState::Running))
                                .then_some(non_empty(s.updated_at))
                                .flatten();
                        Check {
                            id: s.id,
                            state,
                            result: s.status,
                            name: s.context,
                            url: non_empty(s.target_url),
                            title: non_empty(s.description),
                            summary: None,
                            started_at: non_empty(s.created_at),
                            finished_at,
                        }
                    })
                    .collect()
            }))
    }

    async fn list_branches(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<String>>> {
        let path = format!("/repos/{repo}/branches?limit=50");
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
        let reviews: Vec<WireReview> = self
            .http
            .get(&format!("/repos/{repo}/pulls/{number}/reviews"))
            .await?;
        let mut out = Vec::new();
        for r in reviews
            .iter()
            .filter(|r| r.comments_count > 0 && !r.dismissed)
        {
            let comments: Vec<WireReviewComment> = self
                .http
                .get(&format!(
                    "/repos/{repo}/pulls/{number}/reviews/{}/comments",
                    r.id
                ))
                .await?;
            // Gitea has no threads: every inline comment is one.
            out.extend(comments.into_iter().map(|c| ReviewThread {
                resolved: c.resolver.is_some(),
                outdated: r.stale,
                path: c.path,
                line: (c.position > 0).then_some(c.position),
                comments: vec![ReviewComment {
                    author: c.user.map_or_else(|| "ghost".into(), |u| u.login),
                    body: c.body,
                }],
            }));
        }
        Ok(out)
    }

    async fn create_pull(&self, repo: &RepoRef, pull: &NewPull) -> anyhow::Result<Pull> {
        let title = match pull.draft {
            true => format!("WIP: {}", pull.title),
            false => pull.title.clone(),
        };
        let body = serde_json::json!({
            "head": pull.head,
            "base": pull.base,
            "title": title,
            "body": pull.body,
        });
        let path = format!("/repos/{repo}/pulls");
        Ok(self.http.post::<WirePull>(&path, &body).await?.into())
    }

    async fn job_log(&self, _: &RepoRef, _: &Check) -> anyhow::Result<String> {
        anyhow::bail!("Gitea and Forgejo have no API for job logs")
    }
}
