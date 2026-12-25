//! Voice input through the Hub (`turnout_protocol::voice`): one cloud provider for every device,
//! its key sealed with `TURNOUT_SECRET_KEY`. Devices send a recording to `POST /voice/transcribe`
//! and get text back; the key never leaves the Hub.

use crate::{
    credentials::key,
    db::{self, voice::VoiceRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use turnout_protocol::{
    ids::UserId,
    now_ms,
    voice::{
        MAX_PROMPT_CHARS, SaveVoiceSettingsRequest, TranscribeResponse, VoiceProvider,
        VoiceProviderInfo, VoiceSettings, valid_language,
    },
};

/// Where requests go instead of the provider's own address. Tests only: they put a fake
/// provider behind it (`Extension<VoiceBaseUrl>` on the router).
#[derive(Clone, Debug)]
pub struct VoiceBaseUrl(pub String);

/// Recordings may be long; providers answer within this.
const TIMEOUT_SECS: u64 = 120;

fn aad(user_id: UserId, p: VoiceProvider) -> Vec<u8> {
    format!("turnout/voice/v2/{user_id}/{}", p.as_str()).into_bytes()
}

fn provider_of(row: &VoiceRow) -> ApiResult<VoiceProvider> {
    row.provider
        .parse()
        .map_err(|e: String| ApiErr::Internal(anyhow::anyhow!(e)))
}

pub async fn settings(state: &AppState, user_id: UserId) -> ApiResult<VoiceSettings> {
    let row = db::voice::get(&state.db, user_id).await?;
    let providers = VoiceProvider::ALL
        .into_iter()
        .map(VoiceProviderInfo::from)
        .collect();
    Ok(match row {
        Some(r) => {
            let provider = provider_of(&r)?;
            let key_set = r.sealed_key.is_some();
            VoiceSettings {
                provider: Some(provider),
                model: r.model,
                language: r.language,
                key_set,
                ready: key_set,
                providers,
            }
        }
        None => VoiceSettings {
            provider: None,
            model: String::new(),
            language: None,
            key_set: false,
            ready: false,
            providers,
        },
    })
}

pub async fn save(
    state: &AppState,
    user_id: UserId,
    req: SaveVoiceSettingsRequest,
) -> ApiResult<VoiceSettings> {
    let Some(provider) = req.provider else {
        db::voice::clear(&state.db, user_id).await?;
        return settings(state, user_id).await;
    };
    let language = req
        .language
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty());
    if let Some(l) = &language
        && !valid_language(l)
    {
        return Err(ApiErr::BadRequest(format!(
            "{l:?} is not a language code like \"en\" or \"pt-br\""
        )));
    }
    let model = match req.model.trim() {
        "" => provider.default_model().to_owned(),
        m if m.len() > 200 || m.chars().any(char::is_control) => {
            return Err(ApiErr::BadRequest("invalid model name".into()));
        }
        m => m.to_owned(),
    };
    let old = db::voice::get(&state.db, user_id).await?;
    let sealed_key = match req.key.as_deref().map(str::trim) {
        Some("") => None,
        Some(k) => Some(
            key(state)?
                .seal(&aad(user_id, provider), k.as_bytes())
                .map_err(|e| ApiErr::Internal(anyhow::anyhow!("{e}")))?,
        ),
        // A key belongs to its provider.
        None => old
            .filter(|o| o.provider == provider.as_str())
            .and_then(|o| o.sealed_key),
    };
    db::voice::set(
        &state.db,
        user_id,
        &VoiceRow {
            provider: provider.as_str().into(),
            model,
            language,
            sealed_key,
        },
        now_ms(),
    )
    .await?;
    settings(state, user_id).await
}

/// File name and type the providers recognise, from the first bytes.
fn sniff(audio: &[u8]) -> (&'static str, &'static str) {
    match audio {
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'A',
            b'V',
            b'E',
            ..,
        ] => ("audio.wav", "audio/wav"),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => ("audio.webm", "audio/webm"),
        [b'O', b'g', b'g', b'S', ..] => ("audio.ogg", "audio/ogg"),
        [b'f', b'L', b'a', b'C', ..] => ("audio.flac", "audio/flac"),
        [b'I', b'D', b'3', ..] | [0xff, 0xf3 | 0xfb | 0xf2, ..] => ("audio.mp3", "audio/mpeg"),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => ("audio.m4a", "audio/mp4"),
        _ => ("audio.wav", "audio/wav"),
    }
}

/// `multipart/form-data`: text fields first (xAI wants the file last).
fn multipart(fields: &[(&str, &str)], audio: &[u8]) -> (String, Vec<u8>) {
    let boundary = format!("turnout-{}", hex::encode(rand::random::<[u8; 12]>()));
    let mut body = Vec::with_capacity(audio.len() + 512);
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    let (file, mime) = sniff(audio);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// The end of a prompt, at most [`MAX_PROMPT_CHARS`] characters, starting at a word; None when nothing is left.
fn tail_prompt(prompt: &str) -> Option<String> {
    let p = prompt.trim();
    let n = p.chars().count();
    let tail: &str = if n > MAX_PROMPT_CHARS {
        let at = p
            .char_indices()
            .nth(n - MAX_PROMPT_CHARS)
            .map_or(0, |(i, _)| i);
        let t = &p[at..];
        // Don't start in the middle of a word.
        match (
            p[..at].ends_with(char::is_whitespace),
            t.find(char::is_whitespace),
        ) {
            (false, Some(i)) => &t[i..],
            _ => t,
        }
    } else {
        p
    };
    let tail = tail.trim();
    (!tail.is_empty()).then(|| {
        tail.chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect()
    })
}

/// The provider's own words about what went wrong, short.
fn reason(body: &str) -> String {
    let v: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let msg = v
        .as_ref()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("error"))
                .or_else(|| v.get("message"))
        })
        .and_then(|m| m.as_str())
        .unwrap_or(body)
        .trim();
    msg.chars().take(300).collect()
}

pub async fn transcribe(
    state: &AppState,
    user_id: UserId,
    base: Option<&str>,
    audio: &[u8],
    language: Option<String>,
    prompt: Option<String>,
) -> ApiResult<TranscribeResponse> {
    if audio.is_empty() {
        return Err(ApiErr::BadRequest("the recording is empty".into()));
    }
    let row = db::voice::get(&state.db, user_id).await?.ok_or_else(|| {
        ApiErr::Conflict(
            "No cloud provider for voice is set up on the Hub (Settings → Voice)".into(),
        )
    })?;
    let provider = provider_of(&row)?;
    let sealed = row.sealed_key.as_ref().ok_or_else(|| {
        ApiErr::Conflict(format!(
            "{} has no key yet (Settings → Voice)",
            provider.label()
        ))
    })?;
    let api_key = key(state)?.open(&aad(user_id, provider), sealed).map_err(|e| {
        ApiErr::Conflict(format!(
            "The {} key can't be decrypted ({e}). Was TURNOUT_SECRET_KEY changed? Enter it again.",
            provider.label()
        ))
    })?;
    let api_key = String::from_utf8(api_key).map_err(|e| ApiErr::Internal(e.into()))?;
    let language = language
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .or(row.language);
    if let Some(l) = &language
        && !valid_language(l)
    {
        return Err(ApiErr::BadRequest(format!("invalid language {l:?}")));
    }

    let prompt = prompt.as_deref().and_then(tail_prompt);
    let mut fields = vec![("model", row.model.as_str())];
    if let Some(l) = &language {
        fields.push(("language", l.as_str()));
    }
    if provider.takes_prompt()
        && let Some(p) = &prompt
    {
        fields.push(("prompt", p.as_str()));
    }
    let (content_type, body) = multipart(&fields, audio);
    let url = format!(
        "{}{}",
        base.unwrap_or(provider.base_url()).trim_end_matches('/'),
        provider.path()
    );
    let http = crate::tls::http()
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .build()
        .map_err(|e| ApiErr::Internal(e.into()))?;
    let res = http
        .post(&url)
        .bearer_auth(api_key)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .header(reqwest::header::ACCEPT, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| ApiErr::Conflict(format!("{} can't be reached: {e}", provider.label())))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        let why = reason(&text);
        return Err(ApiErr::Conflict(
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                format!("{} refused the key: {why}", provider.label())
            } else {
                format!("{} answered {status}: {why}", provider.label())
            },
        ));
    }
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
        ApiErr::Conflict(format!(
            "{} answered something that isn't JSON",
            provider.label()
        ))
    })?;
    let text = v
        .get("text")
        .and_then(|t| t.as_str())
        .ok_or_else(|| ApiErr::Conflict(format!("{} sent no text", provider.label())))?;
    Ok(TranscribeResponse {
        text: text.trim().to_owned(),
        provider,
        model: row.model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_containers() {
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVEfmt ").0, "audio.wav");
        assert_eq!(sniff(&[0x1a, 0x45, 0xdf, 0xa3, 1]).0, "audio.webm");
        assert_eq!(sniff(b"OggS\0").0, "audio.ogg");
        assert_eq!(sniff(b"\0\0\0\x20ftypM4A ").0, "audio.m4a");
        assert_eq!(sniff(b"??").0, "audio.wav");
    }

    #[test]
    fn multipart_puts_the_file_last() {
        let (ct, body) = multipart(&[("model", "m"), ("language", "en")], b"RIFFxxxxWAVE");
        let b = String::from_utf8_lossy(&body);
        let boundary = ct.split("boundary=").nth(1).unwrap();
        assert!(b.starts_with(&format!("--{boundary}\r\n")));
        assert!(b.ends_with(&format!("--{boundary}--\r\n")));
        assert!(b.find("name=\"model\"").unwrap() < b.find("name=\"file\"").unwrap());
        assert!(b.contains("filename=\"audio.wav\""));
    }

    #[test]
    fn prompts_keep_their_end() {
        assert_eq!(
            tail_prompt("  hello there \n").as_deref(),
            Some("hello there")
        );
        assert_eq!(tail_prompt("   "), None);
        let long = "word ".repeat(400);
        let t = tail_prompt(&long).unwrap();
        assert!(t.chars().count() <= MAX_PROMPT_CHARS);
        assert!(t.starts_with("word") && t.ends_with("word"));
        // Not in the middle of a character either.
        let long = "é".repeat(MAX_PROMPT_CHARS + 5);
        assert_eq!(
            tail_prompt(&long).unwrap().chars().count(),
            MAX_PROMPT_CHARS
        );
    }

    #[test]
    fn reasons() {
        assert_eq!(
            reason(r#"{"error":{"message":"Incorrect API key"}}"#),
            "Incorrect API key"
        );
        assert_eq!(reason(r#"{"error":"bad"}"#), "bad");
        assert_eq!(reason("plain"), "plain");
    }
}
