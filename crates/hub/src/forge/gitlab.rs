//! GitLab (gitlab.com and self-hosted), REST v4: merge requests, commit statuses (the jobs of
//! its pipelines), MR discussions, job traces.

use super::{
    Check, CheckState, Conditional, Forge, NewPull, Pull, RepoRef, ReviewComment, ReviewThread,
    http::{Http, encode},
};
use serde::Deserialize;
use turnout_protocol::model::{ForgeKind, PrState};

pub struct Gitlab {
    http: Http,
}

impl Gitlab {
    /// `web`: e.g. `https://gitlab.com` or `https://git.example.com/gitlab`.
    pub fn new(web: &str, token: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: Http::new(
                "GitLab",
                &format!("{}/api/v4", web.trim_end_matches('/')),
                ("PRIVATE-TOKEN", token.to_owned()),
                vec![],
            )?,
        })
    }
}

/// `/projects/group%2Fsub%2Frepo`
fn project(repo: &RepoRef) -> String {
    format!("/projects/{}", encode(&repo.path))
}

#[derive(Deserialize)]
struct WireMr {
    iid: i64,
    title: String,
    /// `opened` | `closed` | `locked` | `merged`
    state: String,
    #[serde(default)]
    draft: bool,
    source_branch: String,
    target_branch: String,
    sha: Option<String>,
    web_url: String,
    updated_at: String,
}
impl From<WireMr> for Pull {
    fn from(m: WireMr) -> Self {
        let state = match m.state.as_str() {
            "merged" => PrState::Merged,
            "closed" | "locked" => PrState::Closed,
            _ if m.draft => PrState::Draft,
            _ => PrState::Open,
        };
        Pull {
            number: m.iid,
            title: m.title,
            state,
            head_ref: m.source_branch,
            head_sha: m.sha.unwrap_or_default(),
            base_ref: m.target_branch,
            url: m.web_url,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Deserialize)]
struct WireStatus {
    id: i64,
    name: String,
    status: String,
    #[serde(default)]
    allow_failure: bool,
    target_url: Option<String>,
    description: Option<String>,
}

fn check_state(status: &str, allow_failure: bool) -> CheckState {
    match status {
        "success" => CheckState::Passed,
        "failed" if allow_failure => CheckState::Neutral,
        "failed" | "canceled" => CheckState::Failed,
        "skipped" | "manual" => CheckState::Neutral,
        _ => CheckState::Pending,
    }
}

#[derive(Deserialize)]
struct WireBranch {
    name: String,
}
#[derive(Deserialize)]
struct WireUser {
    username: String,
}
#[derive(Deserialize)]
struct WireDiscussion {
    notes: Vec<WireNote>,
}
#[derive(Deserialize)]
struct WireNote {
    author: WireUser,
    body: String,
    #[serde(default)]
    system: bool,
    #[serde(default)]
    resolvable: bool,
    #[serde(default)]
    resolved: bool,
    position: Option<WirePosition>,
}
#[derive(Deserialize)]
struct WirePosition {
    new_path: Option<String>,
    new_line: Option<i64>,
    old_path: Option<String>,
}

#[async_trait::async_trait]
impl Forge for Gitlab {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Gitlab
    }

    async fn whoami(&self) -> anyhow::Result<String> {
        Ok(self.http.get::<WireUser>("/user").await?.username)
    }

    async fn list_pulls(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Pull>>> {
        let path = format!(
            "{}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=100",
            project(repo)
        );
        Ok(self
            .http
            .conditional::<Vec<WireMr>>(&path, etag)
            .await?
            .map(|v| v.into_iter().map(Into::into).collect()))
    }

    async fn get_pull(&self, repo: &RepoRef, number: i64) -> anyhow::Result<Pull> {
        let path = format!("{}/merge_requests/{number}", project(repo));
        Ok(self.http.get::<WireMr>(&path).await?.into())
    }

    async fn checks(
        &self,
        repo: &RepoRef,
        sha: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Check>>> {
        // The latest status per job name; a CI job's status id is the job id.
        let path = format!(
            "{}/repository/commits/{sha}/statuses?per_page=100",
            project(repo)
        );
        Ok(self
            .http
            .conditional::<Vec<WireStatus>>(&path, etag)
            .await?
            .map(|v| {
                v.into_iter()
                    .map(|s| Check {
                        id: s.id,
                        state: check_state(&s.status, s.allow_failure),
                        result: s.status,
                        name: s.name,
                        url: s.target_url,
                        title: s.description,
                        summary: None,
                    })
                    .collect()
            }))
    }

    async fn list_branches(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<String>>> {
        let path = format!("{}/repository/branches?per_page=100", project(repo));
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
        let path = format!(
            "{}/merge_requests/{number}/discussions?per_page=100",
            project(repo)
        );
        let discussions: Vec<WireDiscussion> = self.http.get(&path).await?;
        Ok(discussions
            .into_iter()
            .filter(|d| d.notes.iter().any(|n| n.resolvable))
            .map(|d| {
                let first = d.notes.first().and_then(|n| n.position.as_ref());
                ReviewThread {
                    resolved: d.notes.iter().filter(|n| n.resolvable).all(|n| n.resolved),
                    outdated: false,
                    path: first.and_then(|p| p.new_path.clone().or_else(|| p.old_path.clone())),
                    line: first.and_then(|p| p.new_line),
                    comments: d
                        .notes
                        .into_iter()
                        .filter(|n| !n.system)
                        .map(|n| ReviewComment {
                            author: n.author.username,
                            body: n.body,
                        })
                        .collect(),
                }
            })
            .collect())
    }

    async fn create_pull(&self, repo: &RepoRef, pull: &NewPull) -> anyhow::Result<Pull> {
        let title = match pull.draft {
            true => format!("Draft: {}", pull.title),
            false => pull.title.clone(),
        };
        let body = serde_json::json!({
            "source_branch": pull.head,
            "target_branch": pull.base,
            "title": title,
            "description": pull.body,
        });
        let path = format!("{}/merge_requests", project(repo));
        Ok(self.http.post::<WireMr>(&path, &body).await?.into())
    }

    async fn job_log(&self, repo: &RepoRef, check: &Check) -> anyhow::Result<String> {
        self.http
            .get_text(&format!("{}/jobs/{}/trace", project(repo), check.id))
            .await
    }
}
