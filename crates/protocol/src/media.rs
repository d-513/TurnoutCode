//! What agents show the user in a chat: images and other files ([`crate::model::SessionPayload::Media`]).
//!
//! Bytes an agent sends (an image in its message or in a tool's result, a file it `show`s) go to
//! the Hub's vault and are served at `GET /blocks/{id}/media/{hash}`; session events only refer to
//! them. References (a resource link, an artifact, a file of the branch) are shown as a line that
//! opens them.

use serde::{Deserialize, Serialize};

/// Bigger files are only referred to, never stored.
pub const MAX_BYTES: u64 = 25 * 1024 * 1024;

/// Where what the agent showed comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaSource {
    /// The agent sent the bytes itself, in its message or with a tool's result.
    Sent,
    /// A file of the project's artifacts ([`crate::artifacts`]), as it was then if `hash` is set.
    Artifact { path: String },
    /// A file in the chat's branch, relative to its folder.
    File { path: String },
    /// Anywhere else (`https:` …). Linked, never loaded.
    Link { uri: String },
}

fn base(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Images a browser shows in an `<img>`.
pub fn is_image(mime: &str) -> bool {
    matches!(
        base(mime).as_str(),
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "image/bmp"
            | "image/svg+xml"
            | "image/x-icon"
    )
}

/// Served for the browser to show (images, audio, video), always sandboxed. Anything else is only
/// downloaded: an agent could call any file `text/html`.
pub fn shown_inline(mime: &str) -> bool {
    let m = base(mime);
    is_image(&m)
        || matches!(
            m.as_str(),
            "audio/mpeg"
                | "audio/wav"
                | "audio/ogg"
                | "audio/mp4"
                | "audio/flac"
                | "audio/webm"
                | "video/mp4"
                | "video/webm"
                | "video/quicktime"
        )
}

/// File extension for a name the agent didn't give.
pub fn extension(mime: &str) -> &'static str {
    match base(mime).as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/svg+xml" => "svg",
        "audio/mpeg" => "mp3",
        "audio/wav" => "wav",
        "audio/ogg" => "ogg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "application/pdf" => "pdf",
        "application/json" => "json",
        m if m.starts_with("text/") => "txt",
        _ => "bin",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_shown() {
        assert!(is_image("image/PNG"));
        assert!(shown_inline("video/mp4"));
        assert!(!shown_inline("text/html; charset=utf-8"));
        assert!(!shown_inline("application/pdf"));
        assert_eq!(extension("image/jpeg"), "jpg");
    }
}
