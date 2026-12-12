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
//! If the project has no bare repo the stream is reset (daemon sees a read error).

use crate::git::RepoStore;
use tokio::io::AsyncWriteExt;
use turnout_protocol::{ids::ProjectId, rpc::GitService};

pub async fn serve(
    repos: &RepoStore,
    project_id: ProjectId,
    service: GitService,
    advertise_refs: bool,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> anyhow::Result<()> {
    if !repos.exists(project_id).await {
        let _ = send.reset(404u32.into());
        let _ = recv.stop(404u32.into());
        anyhow::bail!("git stream for unknown project {project_id}");
    }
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
    if let Err(e) = copied {
        let _ = send.reset(1u32.into());
        anyhow::bail!("git stream write failed: {e}");
    }
    if !status.success() {
        tracing::warn!(
            %project_id,
            service = service.as_str(),
            %status,
            stderr = %String::from_utf8_lossy(&err).trim(),
            "git stateless-rpc failed"
        );
    }
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}
