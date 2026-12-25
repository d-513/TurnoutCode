//! `GET /blocks/{block_id}/media/{hash}`: a file that an agent showed in the chat
//! ([`turnout_protocol::media`]). Only what the chat's own `Media` events refer to is served, never
//! anything else in the vault, and only images, audio and video as such: the rest is a download.

use super::parse_id;
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use turnout_protocol::{cas::BlobHash, ids::BlockId, media::shown_inline};

pub async fn get(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((block, hash)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let block: BlockId = parse_id(&block, "block")?;
    db::blocks::get_owned(&state.db, block, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("block {block}")))?;
    let hash: BlobHash = hash
        .parse()
        .map_err(|_| ApiErr::BadRequest("not a hash".into()))?;
    let mime = db::events::media_mime(&state.db, block, hash.as_str())
        .await?
        .ok_or_else(|| ApiErr::NotFound("this chat showed no such file".into()))?;
    let etag = format!("\"{}\"", hash.hex());
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let mut res = if fresh {
        StatusCode::NOT_MODIFIED.into_response()
    } else if state.vault.contains(&hash).await {
        state
            .vault
            .read_bytes(&hash)
            .await
            .map_err(|e| ApiErr::Internal(e.into()))?
            .into_response()
    } else {
        // The node couldn't send it (yet).
        return Err(ApiErr::NotFound("the file isn't on the Hub".into()));
    };
    let inline = shown_inline(&mime);
    let h = res.headers_mut();
    let mut set = |k, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(
        header::CONTENT_TYPE,
        if inline {
            &mime
        } else {
            "application/octet-stream"
        },
    );
    if !inline {
        set(header::CONTENT_DISPOSITION, "attachment");
    }
    set(header::ETAG, &etag);
    // The same hash is always the same bytes.
    set(
        header::CACHE_CONTROL,
        "private, max-age=31536000, immutable",
    );
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::REFERRER_POLICY, "no-referrer");
    set(
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:",
    );
    Ok(res)
}
