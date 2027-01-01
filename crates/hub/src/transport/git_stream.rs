//! `StreamHeader::Git` tunnel: pipes an iroh bi-stream through
//! `git <upload-pack|receive-pack> --stateless-rpc [--advertise-refs] <bare repo>`.
//!
//! Contract with the daemon's loopback smart-HTTP proxy (W4):
//! * advertise (`GET /info/refs?service=...`): open stream with `advertise_refs: true`,
//!   finish the send side immediately, read stdout to EOF, prepend the
//!   `# service=git-<svc>\n` pkt-line + `0000` flush in the HTTP response.
//! * RPC (`POST /git-<svc>`): open with `advertise_refs: false`, write the (already
//!   gunzipped) request body, finish the send side, read the response to EOF.
//!
//! A push that would bring back a branch the user deleted is refused, from every node.
//!
//! If the project has no bare repo the stream is reset (daemon sees a read error).

use crate::{branches, db, state::AppState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use turnout_protocol::{
    cas::UNFINISHED_REFS,
    ids::{NodeId, ProjectId},
    model::IsolationTier,
    rpc::GitService,
};

/// Reads the ref updates at the start of a push: `<old> <new> <ref>[\0caps]` pkt-lines up to
/// the flush packet. Returns the new commits and refs, and the bytes read, which git still has to
/// get.
async fn read_push_commands(
    r: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<(Vec<(String, String)>, Vec<u8>)> {
    const MAX: usize = 1024 * 1024;
    let (mut refs, mut raw) = (Vec::new(), Vec::new());
    loop {
        let mut head = [0u8; 4];
        match r.read_exact(&mut head).await {
            Ok(_) => {}
            // An empty request (git probes the connection like this).
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && raw.is_empty() => {
                return Ok((refs, raw));
            }
            Err(e) => return Err(e.into()),
        }
        raw.extend(head);
        let len = usize::from_str_radix(std::str::from_utf8(&head)?, 16)?;
        if len == 0 {
            return Ok((refs, raw));
        }
        anyhow::ensure!(len > 4 && raw.len() + len <= MAX, "malformed push");
        let mut line = vec![0u8; len - 4];
        r.read_exact(&mut line).await?;
        raw.extend(&line);
        let line = std::str::from_utf8(line.split(|b| *b == 0).next().unwrap_or_default())?;
        if line.starts_with("shallow ") {
            continue; // from a shallow clone
        }
        let mut parts = line.trim_end().splitn(3, ' ');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(_), Some(new), Some(name)) => refs.push((new.to_owned(), name.to_owned())),
            _ => anyhow::bail!("unsupported push command"),
        }
    }
}

/// Agents in a sandbox are root there and can talk to the Hub as its node, so the Hub decides
/// what a sandbox may push: the branches it holds, and refs set aside for it.
pub async fn sandbox_may_push(
    state: &AppState,
    node: NodeId,
    p: ProjectId,
    commit: &str,
    name: &str,
) -> anyhow::Result<bool> {
    // The name says what is in it: this can't replace or delete anybody's.
    if let Some(named) = name.strip_prefix(UNFINISHED_REFS) {
        return Ok(named == commit);
    }
    if name.starts_with(&format!("{}{node}/", branches::INCOMING)) {
        return Ok(true);
    }
    if let Some(branch) = name.strip_prefix("refs/turnout/offline/") {
        let holds = db::leases::get(&state.db, p, branch)
            .await?
            .is_some_and(|l| l.holder_node_id == Some(node));
        let had_ws = db::workspaces::get(&state.db, node, p, branch)
            .await?
            .is_some();
        return Ok(holds || had_ws);
    }
    // New tags only: one that is there already isn't a sandbox's to move or delete.
    if name.starts_with("refs/tags/") {
        return Ok(state.repos.rev_parse(p, name).await?.is_none());
    }
    let Some(branch) = name
        .strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/turnout/worktree/"))
    else {
        return Ok(false);
    };
    Ok(db::leases::get(&state.db, p, branch)
        .await?
        .is_some_and(|l| l.holder_node_id == Some(node)))
}

/// The branch was deleted, and this node still has it. What it has on it arrives as offline work
/// (`refs/turnout/offline/`) or as a new branch (`refs/turnout/incoming/`).
async fn was_deleted(
    state: &AppState,
    node: NodeId,
    p: ProjectId,
    name: &str,
) -> anyhow::Result<bool> {
    let Some(branch) = name
        .strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/turnout/worktree/"))
    else {
        return Ok(false);
    };
    Ok(db::deleted::get(&state.db, p, branch).await?.is_some()
        || db::deleted::removal(&state.db, node, p, branch)
            .await?
            .is_some_and(|r| r.branch_too))
}

pub async fn serve(
    state: &AppState,
    node_id: NodeId,
    project_id: ProjectId,
    service: GitService,
    advertise_refs: bool,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> anyhow::Result<()> {
    let repos = &state.repos;
    if !repos.exists(project_id).await {
        let _ = send.reset(404u32.into());
        let _ = recv.stop(404u32.into());
        anyhow::bail!("git stream for unknown project {project_id}");
    }
    let node_owner = db::nodes::owner_of(&state.db, node_id).await?;
    let project_owner = db::projects::owner_of(&state.db, project_id).await?;
    if node_owner.is_none() || node_owner != project_owner {
        tracing::warn!(%node_id, %project_id, "refused cross-user git stream");
        let _ = send.reset(403u32.into());
        let _ = recv.stop(403u32.into());
        anyhow::bail!("refused cross-user git access from {node_id} to {project_id}");
    }
    let sandbox = db::nodes::get(&state.db, node_id)
        .await?
        .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed);
    let mut commands = Vec::new();
    let mut refused = None;
    if sandbox
        && !db::blocks::node_works_on(&state.db, node_id, project_id).await?
        // It has to hand over its work before it deletes the folder.
        && !db::deleted::removals_on(&state.db, node_id, project_id).await?
    {
        refused = Some(format!("no chat of project {project_id} runs there"));
    } else if matches!(service, GitService::ReceivePack) && !advertise_refs {
        let (refs, raw) = read_push_commands(&mut recv).await?;
        commands = raw;
        for (commit, name) in refs {
            if sandbox && !sandbox_may_push(state, node_id, project_id, &commit, &name).await? {
                refused = Some(format!("it may not push {name}"));
                break;
            }
            if was_deleted(state, node_id, project_id, &name).await? {
                refused = Some(format!("{name} was deleted"));
                break;
            }
        }
    }
    if let Some(why) = refused {
        tracing::warn!(%node_id, %project_id, "refused git access: {why}");
        let _ = send.reset(403u32.into());
        let _ = recv.stop(403u32.into());
        anyhow::bail!("refused git access from {node_id}: {why}");
    }
    let before = match service {
        GitService::ReceivePack if !advertise_refs => Some(repos.list_branches(project_id).await?),
        _ => None,
    };
    let mut child = repos
        .stateless_rpc_command(project_id, service, advertise_refs)
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");

    let to_git = async {
        if advertise_refs {
            drop(stdin);
            let _ = recv.stop(0u32.into());
        } else {
            // git may exit early (e.g. bad request) -> broken pipe; that's reported via exit
            // status below, not here.
            let _ = stdin.write_all(&commands).await;
            let _ = tokio::io::copy(&mut recv, &mut stdin).await;
            let _ = stdin.shutdown().await;
            drop(stdin);
        }
    };
    let from_git = async {
        let r = tokio::io::copy(&mut stdout, &mut send).await;
        r.map(|_| ())
    };
    let err_buf = async {
        let mut buf = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut buf).await;
        buf
    };
    let ((), copied, err) = tokio::join!(to_git, from_git, err_buf);
    let status = child.wait().await?;
    if !status.success() {
        tracing::warn!(
            %project_id,
            service = service.as_str(),
            %status,
            stderr = %String::from_utf8_lossy(&err).trim(),
            "git stateless-rpc failed"
        );
    }
    // Before the node hears that the push is done, so that what it asks next sees the result. Also
    // when the node can't hear it any more: git may have taken the push, and the node's next push
    // of the same commits sends nothing.
    if let Some(before) = before
        && let Err(e) = branches::received(state, project_id, node_id, &before).await
    {
        tracing::warn!(%project_id, %node_id, error = %e, "processing a push failed");
    }
    if let Err(e) = copied {
        let _ = send.reset(1u32.into());
        anyhow::bail!("git stream write failed: {e}");
    }
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(s: &str) -> String {
        format!("{:04x}{s}", s.len() + 4)
    }

    #[tokio::test]
    async fn push_commands_are_read_and_kept() {
        let z = "0".repeat(40);
        let body = format!(
            "{}{}{}0000PACKrest",
            pkt(&format!("shallow {z}\n")),
            pkt(&format!("{z} {z} refs/heads/a\0 report-status agent=git/2")),
            pkt(&format!("{z} {z} refs/heads/b\n")),
        );
        let mut r = body.as_bytes();
        let (refs, raw) = read_push_commands(&mut r).await.unwrap();
        let names: Vec<_> = refs
            .iter()
            .map(|(new, name)| (new == &z, &name[..]))
            .collect();
        assert_eq!(names, [(true, "refs/heads/a"), (true, "refs/heads/b")]);
        assert_eq!(r, b"PACKrest");
        assert_eq!([raw.as_slice(), r].concat(), body.as_bytes());

        assert!(
            read_push_commands(&mut &b"0000"[..])
                .await
                .unwrap()
                .0
                .is_empty()
        );
        assert!(
            read_push_commands(&mut &b""[..])
                .await
                .unwrap()
                .0
                .is_empty()
        );
        for bad in ["zzzz", "0003", "0010push-cert\n00", "00ffshort"] {
            assert!(
                read_push_commands(&mut bad.as_bytes()).await.is_err(),
                "{bad}"
            );
        }
    }
}
