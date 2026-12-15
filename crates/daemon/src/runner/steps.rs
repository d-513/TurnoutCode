//! What a step of a chat ([`StepKind`]) changes for the agent on this node.
//!
//! * Plan and Review run in the agent's own plan mode, if it has one. When Claude is ready with a
//!   plan (`ExitPlanMode`), a Plan step saves it in the artifacts' `plans/` and the agent keeps
//!   planning, so the step ends with a plan instead of starting to code.
//! * Build never waits for the user: Turnout's `ask` and the agent's own questions are answered
//!   with [`DECIDE_YOURSELF`].
//! * Review ends with Turnout's `verdict` tool.
//!
//! [`StepKind`]: turnout_protocol::model::StepKind

use agent_client_protocol::v1::schema::{PermissionOptionKind, RequestPermissionRequest};
use serde_json::Value;
use std::path::Path;
use turnout_protocol::{artifacts::PLANS_DIR, model::SessionPayload};

/// What an agent is told when it asks during a build step.
pub const DECIDE_YOURSELF: &str = "Nobody answers questions during a build step. Decide yourself, \
write the decision and why under \"Decisions\" in the plan, and go on.";

/// Arguments of `verdict` → what is recorded in the chat.
pub fn verdict(args: &Value) -> Result<SessionPayload, String> {
    let ok = args["ok"].as_bool().ok_or("ok must be true or false")?;
    let problems: Vec<String> = args["problems"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::trim))
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    let pick = args["pick"]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    match (ok, problems.is_empty()) {
        (false, true) => Err("name the problems, or say ok".into()),
        (true, false) => Err("ok means there are no problems left; leave them out".into()),
        _ => Ok(SessionPayload::Verdict { ok, problems, pick }),
    }
}

/// Claude asks to leave its plan mode with a plan: the plan, and the option that keeps it planning.
pub fn exit_plan(req: &RequestPermissionRequest) -> Option<(String, String)> {
    let ours = req
        .options
        .iter()
        .any(|o| o.option_id.to_string().starts_with("exit-plan-"));
    if !ours {
        return None;
    }
    let tc = serde_json::to_value(&req.tool_call).unwrap_or_default();
    let plan = tc["rawInput"]["plan"].as_str().unwrap_or_default().trim();
    let keep = req
        .options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::RejectOnce)?;
    Some((plan.to_owned(), keep.option_id.to_string()))
}

/// Save `plan` as a new file in `plans/` of the artifacts folder `dir`; its path there.
pub async fn save_plan(dir: &Path, plan: &str) -> std::io::Result<String> {
    let folder = dir.join(PLANS_DIR);
    tokio::fs::create_dir_all(&folder).await?;
    let name = plan_name(plan);
    for n in 1.. {
        let file = match n {
            1 => format!("{name}.md"),
            n => format!("{name}-{n}.md"),
        };
        let path = folder.join(&file);
        if tokio::fs::try_exists(&path).await? {
            continue;
        }
        tokio::fs::write(&path, format!("{}\n", plan.trim_end())).await?;
        return Ok(format!("{PLANS_DIR}/{file}"));
    }
    unreachable!()
}

/// A file name from the plan's first heading.
fn plan_name(plan: &str) -> String {
    let title = plan
        .lines()
        .find_map(|l| l.trim().strip_prefix('#'))
        .map(|t| t.trim_start_matches('#').trim())
        .unwrap_or("plan");
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "plan".into()
    } else {
        slug.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn verdicts() {
        assert_eq!(
            verdict(&json!({"ok": true})),
            Ok(SessionPayload::Verdict {
                ok: true,
                problems: vec![],
                pick: None,
            })
        );
        assert_eq!(
            verdict(&json!({"ok": false, "problems": [" no test for login ", ""]})),
            Ok(SessionPayload::Verdict {
                ok: false,
                problems: vec!["no test for login".into()],
                pick: None,
            })
        );
        assert!(verdict(&json!({"ok": false, "problems": []})).is_err());
        assert!(verdict(&json!({"ok": true, "problems": ["x"]})).is_err());
        assert!(verdict(&json!({"problems": ["x"]})).is_err());
        assert_eq!(
            verdict(&json!({"ok": true, "pick": " feat-2 "})),
            Ok(SessionPayload::Verdict {
                ok: true,
                problems: vec![],
                pick: Some("feat-2".into()),
            })
        );
    }

    #[tokio::test]
    async fn plans_get_a_name_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let plan = "# Login with passkeys!\n\n- [ ] Schema\n";
        assert_eq!(
            save_plan(dir.path(), plan).await.unwrap(),
            "plans/login-with-passkeys.md"
        );
        assert_eq!(
            save_plan(dir.path(), plan).await.unwrap(),
            "plans/login-with-passkeys-2.md"
        );
        assert_eq!(
            save_plan(dir.path(), "- [ ] a").await.unwrap(),
            "plans/plan.md"
        );
        let text =
            std::fs::read_to_string(dir.path().join("plans/login-with-passkeys.md")).unwrap();
        assert_eq!(text, plan.trim_end().to_owned() + "\n");
    }

    #[test]
    fn claudes_ready_plan() {
        let req: RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "t", "rawInput": {"plan": "# P\n- [ ] a"}},
            "options": [
                {"optionId": "exit-plan-auto", "name": "Yes", "kind": "allow_always"},
                {"optionId": "reject", "name": "No, keep planning", "kind": "reject_once"},
            ],
        }))
        .unwrap();
        assert_eq!(
            exit_plan(&req),
            Some(("# P\n- [ ] a".into(), "reject".into()))
        );
        let other: RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "t"},
            "options": [{"optionId": "allow", "name": "Yes", "kind": "allow_once"}],
        }))
        .unwrap();
        assert_eq!(exit_plan(&other), None);
    }
}
