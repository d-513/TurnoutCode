//! `GET|PUT /voice` (the Hub's cloud provider) and `POST /voice/transcribe` (see `crate::voice`).

use super::body;
use crate::{
    error::ApiResult,
    state::AppState,
    voice::{self, VoiceBaseUrl},
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Query, State, rejection::JsonRejection},
};
use serde::Deserialize;
use turnout_protocol::voice::{SaveVoiceSettingsRequest, TranscribeResponse, VoiceSettings};

pub async fn get(State(state): State<AppState>) -> ApiResult<Json<VoiceSettings>> {
    Ok(Json(voice::settings(&state).await?))
}

pub async fn put(
    State(state): State<AppState>,
    req: Result<Json<SaveVoiceSettingsRequest>, JsonRejection>,
) -> ApiResult<Json<VoiceSettings>> {
    Ok(Json(voice::save(&state, body(req)?).await?))
}

#[derive(Deserialize)]
pub struct TranscribeQuery {
    language: Option<String>,
    prompt: Option<String>,
}

pub async fn transcribe(
    State(state): State<AppState>,
    base: Option<Extension<VoiceBaseUrl>>,
    Query(q): Query<TranscribeQuery>,
    audio: Bytes,
) -> ApiResult<Json<TranscribeResponse>> {
    let base = base.map(|Extension(b)| b.0);
    Ok(Json(
        voice::transcribe(&state, base.as_deref(), &audio, q.language, q.prompt).await?,
    ))
}
