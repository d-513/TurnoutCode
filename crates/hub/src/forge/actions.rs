//! What the user can do with a pull request: open one, have reviews addressed, have CI fixed.
//! Called by `api/projects.rs::pr_action`.

use super::{CheckState, Conditional, Forge, NewPull, Pull, RepoRef, pr_ref};
use crate::{db, state::AppState};
use turnout_protocol::{events::ServerEvent, ids::ProjectId, model::PullRequest, now_ms};

/// Title and description of a new PR, from the chat and its commits.
pub fn draft_pr(
    block_title: &str,
    summary: Option<&str>,
    commits: &[String],
    diff_stat: &str,
) -> (String, String) {
    let title = commits
        .last()
        .filter(|_| block_title.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| block_title.trim().to_owned());
    let mut body = String::new();
    if let Some(s) = summary.filter(|s| !s.trim().is_empty()) {
        body.push_str(s.trim());
        body.push_str("\n\n");
    }
    if !commits.is_empty() {
        body.push_str("## Commits\n");
        for c in commits.iter().rev() {
            body.push_str(&format!("- {c}\n"));
        }
        body.push('\n');
    }
    if !diff_stat.trim().is_empty() {
        body.push_str("## Diff stat\n```\n");
        body.push_str(diff_stat.trim_end());
        body.push_str("\n```\n\n");
    }
    body.push_str("_Opened by Turnout Code._\n");
    (title, body)
}

/// Push `branch` from the Hub's mirror to origin and open a PR against `base`; store and announce
/// it.
#[allow(clippy::too_many_arguments)]
pub async fn push_and_open_pr(
    state: &AppState,
    forge: &dyn Forge,
    repo: &RepoRef,
    project_id: ProjectId,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> anyhow::Result<(PullRequest, Pull)> {
    crate::history::push(state, project_id, branch).await?;
    let pull = forge
        .create_pull(
            repo,
            &NewPull {
                title: title.into(),
                body: body.into(),
                head: branch.into(),
                base: base.into(),
                draft,
            },
        )
        .await?;
    let pr = PullRequest {
        project_id,
        forge: forge.kind(),
        number: pull.number,
        branch: pull.head_ref.clone(),
        title: pull.title.clone(),
        url: pull.url.clone(),
        state: pull.state,
        ci_status: None,
        unresolved_cnt: 0,
        updated_at: now_ms(),
    };
    db::prs::upsert(&state.db, &pr).await?;
    state
        .emit_for_project(project_id, ServerEvent::PrUpdated { pr: pr.clone() })
        .await;
    Ok((pr, pull))
}

/// Prompt with the unresolved review threads (current ones first).
pub async fn address_reviews_context(
    forge: &dyn Forge,
    repo: &RepoRef,
    number: i64,
) -> anyhow::Result<(Pull, String)> {
    let pull = forge.get_pull(repo, number).await?;
    let mut threads: Vec<_> = forge
        .review_threads(repo, number)
        .await?
        .into_iter()
        .filter(|t| !t.resolved)
        .collect();
    threads.sort_by_key(|t| t.outdated);
    let mut out = format!(
        "Address the unresolved review comments on {} \"{}\" ({}), branch `{}`.\n\
         Make the requested changes, then summarize what you changed per thread.\n\n",
        pr_ref(forge.kind(), number),
        pull.title,
        pull.url,
        pull.head_ref
    );
    if threads.is_empty() {
        out.push_str("There are no unresolved review threads.\n");
    }
    for (i, t) in threads.iter().enumerate() {
        let loc = match (&t.path, t.line) {
            (Some(p), Some(l)) => format!("`{p}:{l}`"),
            (Some(p), None) => format!("`{p}`"),
            _ => "general".into(),
        };
        out.push_str(&format!(
            "### Thread {} — {loc}{}\n",
            i + 1,
            if t.outdated { " (outdated)" } else { "" }
        ));
        for c in &t.comments {
            out.push_str(&format!("**@{}**: {}\n\n", c.author, c.body.trim()));
        }
    }
    Ok((pull, out))
}

/// Max log lines kept per failing job in the "fix CI" prompt.
pub const CI_LOG_TAIL_LINES: usize = 150;

/// Prompt with the failing checks and the end of their logs.
pub async fn fix_ci_context(
    forge: &dyn Forge,
    repo: &RepoRef,
    number: i64,
) -> anyhow::Result<(Pull, String)> {
    let pull = forge.get_pull(repo, number).await?;
    let checks = match forge.checks(repo, &pull.head_sha, None).await? {
        Conditional::Modified { value, .. } => value,
        Conditional::NotModified => vec![],
    };
    let failed: Vec<_> = checks
        .iter()
        .filter(|c| c.state == CheckState::Failed)
        .collect();
    let mut out = format!(
        "CI is failing on {} \"{}\" (branch `{}`, commit {}). \
         Find the root cause and fix it; run the failing checks locally if possible.\n\n",
        pr_ref(forge.kind(), number),
        pull.title,
        pull.head_ref,
        &pull.head_sha[..pull.head_sha.len().min(12)]
    );
    if failed.is_empty() {
        out.push_str("No failing checks were found.\n");
    }
    for c in failed {
        out.push_str(&format!("## {} — {}\n", c.name, c.result));
        for line in [&c.url, &c.title].into_iter().flatten() {
            out.push_str(&format!("{line}\n"));
        }
        if let Some(s) = c.summary.as_ref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&format!("{}\n", s.trim()));
        }
        match forge.job_log(repo, c).await {
            Ok(log) => {
                out.push_str("```\n");
                out.push_str(&tail_lines(&log, CI_LOG_TAIL_LINES));
                out.push_str("\n```\n\n");
            }
            Err(e) => out.push_str(&format!("_(logs unavailable: {e})_\n\n")),
        }
    }
    Ok((pull, out))
}

/// "Opened PR #3 for feat: <url>"
pub fn opened_notice(pr: &PullRequest) -> String {
    format!(
        "Opened {} for {}: {}",
        pr_ref(pr.forge, pr.number),
        pr.branch,
        pr.url
    )
}

fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}
