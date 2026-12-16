//! Deletes blobs of the vault that no snapshot, artifact, undo point or file shown in a chat needs any more, forgets
//! undo points after 30 days, and has Git tidy the mirrors.
//!
//! The vault belongs to all projects at once, so deleting a project or a branch just drops its
//! snapshots and asks for a round ([`soon`]).

use crate::{branches, db, history, state::AppState};
use std::{collections::HashSet, time::Duration};
use turnout_cas::store::GRACE;
use turnout_protocol::{cas::CasManifest, ids::ProjectId};

const EVERY: Duration = Duration::from_secs(6 * 3600);

/// Delete what nothing refers to and is older than `grace`. Returns the bytes freed.
pub async fn sweep_vault(state: &AppState, grace: Duration) -> anyhow::Result<u64> {
    let mut keep = HashSet::new();
    let snapshots = db::leases::manifests(&state.db).await?;
    let kept = db::undo::manifests(&state.db).await?;
    for json in snapshots.into_iter().chain(kept) {
        let m: CasManifest = serde_json::from_str(&json)?;
        keep.extend(m.blob_hashes().into_iter().cloned());
    }
    for h in db::artifacts::hashes(&state.db).await? {
        keep.insert(h.parse()?);
    }
    // What agents showed in chats stays as long as the chat.
    for h in db::events::media_hashes(&state.db).await? {
        keep.insert(h.parse()?);
    }
    Ok(state.vault.sweep(keep, grace).await?)
}

async fn round(state: &AppState) {
    // Before the sweep: what only expired undo points kept goes in this round.
    if let Err(e) = history::expire(state).await {
        tracing::warn!(error = %e, "forgetting old undo points failed");
    }
    match sweep_vault(state, GRACE).await {
        Ok(0) => {}
        Ok(bytes) => tracing::info!(bytes, "deleted old blobs"),
        Err(e) => tracing::warn!(error = %e, "deleting old blobs failed"),
    }
    let projects: Vec<ProjectId> = match db::projects::list(&state.db).await {
        Ok(all) => all.into_iter().map(|p| p.id).collect(),
        Err(e) => return tracing::warn!(error = %e, "listing projects failed"),
    };
    for p in projects {
        if let Err(e) = branches::drop_finished(state, p).await {
            tracing::warn!(project = %p, error = %e, "cleaning up finished merges failed");
        }
        if state.repos.exists(p).await
            && let Err(e) = state.repos.tidy(p).await
        {
            tracing::warn!(project = %p, error = %e, "tidying a mirror failed");
        }
    }
}

pub fn soon(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move { round(&state).await });
}

pub async fn run_background(state: AppState) {
    let mut iv = tokio::time::interval(EVERY);
    loop {
        iv.tick().await;
        round(&state).await;
    }
}
