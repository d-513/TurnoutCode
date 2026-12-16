//! Artifacts: one shared folder per project for work that isn't code (plans, notes, reports,
//! diagrams, HTML pages, images, files the user attaches). Not part of the repository.
//!
//! * The Hub keeps the current state: path → blob in the vault, plus who changed it last. No history.
//! * Every node that works on the project has the folder (`$TURNOUT_ARTIFACTS`, next to the branch
//!   folders, never inside one), watches it and sends changes ([`crate::rpc::DaemonRequest::ArtifactsChanged`]).
//!   The Hub accepts per file and sends the new state to every node that follows the project
//!   ([`crate::rpc::HubRequest::ArtifactsUpdated`]).
//! * A change made from an older version than the Hub's (`base` differs) never overwrites: the Hub
//!   keeps its version and stores the other one next to it, see [`conflict_path`].
//! * Paths are relative, `/`-separated, normalized ([`normalize_path`]).

use crate::{
    cas::BlobHash,
    ids::{BlockId, NodeId},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Largest file the folder takes.
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// All files of one project together.
pub const MAX_PROJECT_BYTES: u64 = 1024 * 1024 * 1024;
/// Where files the user attaches from their computer go.
pub const UPLOADS_DIR: &str = "uploads";
/// Markdown files in here are plans ([`ArtifactKind::Plan`]).
pub const PLANS_DIR: &str = "plans";
/// Name of the variable that holds the folder's absolute path for agents, terminals and setup.
pub const ENV_VAR: &str = "TURNOUT_ARTIFACTS";

/// What the Turnout UI shows a file as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// Markdown in `plans/`, or with front matter `kind: plan`.
    Plan,
    Markdown,
    /// Shown in a sandboxed frame.
    Html,
    /// `.excalidraw`, also skeleton elements written by agents.
    Whiteboard,
    /// `.mmd`, `.mermaid`
    Mermaid,
    Image,
    Pdf,
    Video,
    Audio,
    /// `.csv`, `.tsv`
    Table,
    /// Any other text file, shown in the code editor.
    Text,
    Other,
}

impl ArtifactKind {
    /// `head`: the first bytes of the file, if known (front matter of a plan).
    pub fn of(path: &str, head: Option<&[u8]>) -> Self {
        let lower = path.to_ascii_lowercase();
        let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        if lower.ends_with(".excalidraw") || lower.ends_with(".excalidraw.json") {
            return Self::Whiteboard;
        }
        match ext {
            "md" | "markdown" | "mdx" => {
                let in_plans = lower.starts_with(&format!("{PLANS_DIR}/"));
                if in_plans || head.is_some_and(front_matter_says_plan) {
                    Self::Plan
                } else {
                    Self::Markdown
                }
            }
            "html" | "htm" => Self::Html,
            "mmd" | "mermaid" => Self::Mermaid,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "bmp" | "ico" => Self::Image,
            "pdf" => Self::Pdf,
            "mp4" | "webm" | "mov" | "m4v" => Self::Video,
            "mp3" | "wav" | "ogg" | "m4a" | "flac" => Self::Audio,
            "csv" | "tsv" => Self::Table,
            _ if head.is_some_and(|h| !h.contains(&0) && std::str::from_utf8(h).is_ok()) => {
                Self::Text
            }
            "txt" | "json" | "yaml" | "yml" | "toml" | "log" | "xml" | "ini" | "sh" | "py"
            | "rs" | "ts" | "tsx" | "js" | "jsx" | "css" | "sql" | "go" | "java" | "c" | "h"
            | "cpp" | "rb" | "ipynb" => Self::Text,
            _ => Self::Other,
        }
    }
}

fn front_matter_says_plan(head: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(head.get(..head.len().min(2048)).unwrap_or(head)) else {
        return false;
    };
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return false;
    };
    rest.lines().take_while(|l| l.trim_end() != "---").any(|l| {
        l.split_once(':')
            .is_some_and(|(k, v)| k.trim() == "kind" && v.trim() == "plan")
    })
}

/// One file of the folder, as the Hub knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct Artifact {
    pub path: String,
    pub hash: BlobHash,
    #[specta(type = specta_typescript::Number)]
    pub size: i64,
    pub kind: ArtifactKind,
    /// First heading of Markdown, `<title>` of HTML, `title:` of front matter.
    pub title: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
    /// Who changed it last: a chat (and the branch it was on), or the user (`None`).
    pub block_id: Option<BlockId>,
    pub branch: Option<String>,
    pub node_id: Option<NodeId>,
}

/// `GET /projects/{id}/artifacts`
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ArtifactList {
    /// Goes up with every accepted change.
    #[specta(type = specta_typescript::Number)]
    pub version: i64,
    /// Sorted by path.
    pub files: Vec<Artifact>,
    #[specta(type = specta_typescript::Number)]
    pub bytes: i64,
}

/// `POST /projects/{id}/artifacts/move`: a file, or a folder with everything in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct MoveArtifactRequest {
    pub from: String,
    pub to: String,
}

/// `POST /projects/{id}/artifacts/view` → where the UI opens files whose content runs (HTML):
/// `{url}/{path}`. Works without a login for a while, from a sandboxed origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ArtifactViewUrl {
    pub url: String,
    #[specta(type = specta_typescript::Number)]
    pub expires_at: i64,
}

/// A node's change of one file. Blobs are uploaded before it is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactChange {
    pub path: String,
    /// `None`: deleted.
    pub hash: Option<BlobHash>,
    /// What the node had last from the Hub (`None`: nothing). Differs from the Hub's current
    /// one: somebody else changed it meanwhile.
    pub base: Option<BlobHash>,
}

/// The whole folder: path → blob.
pub type ArtifactFiles = BTreeMap<String, BlobHash>;

/// `a/b/c.md`; `None` for absolute paths, `..`, empty parts, `.git` or anything that isn't UTF-8 text a
/// file system can hold everywhere.
pub fn normalize_path(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => continue,
            ".." | ".git" => return None,
            p if p.chars().any(|c| {
                c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')
            }) =>
            {
                return None;
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() || path.starts_with('/') {
        return None;
    }
    Some(parts.join("/"))
}

/// Where a change that lost goes: `plans/x (from Fix login).md`, `notes (from node-b)`.
pub fn conflict_path(path: &str, from: &str) -> String {
    let from: String = from
        .chars()
        .map(|c| {
            if c == '/'
                || c.is_control()
                || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\\')
            {
                '-'
            } else {
                c
            }
        })
        .take(40)
        .collect();
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let file = format!("{stem} (from {from}){ext}");
    if dir.is_empty() {
        file
    } else {
        format!("{dir}/{file}")
    }
}

/// `Content-Type` of a file, from its name. Text is UTF-8.
pub fn mime_type(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "excalidraw" | "ipynb" => "application/json",
        "md" | "markdown" | "mdx" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "zip" => "application/zip",
        _ => match ArtifactKind::of(path, None) {
            ArtifactKind::Text | ArtifactKind::Mermaid => "text/plain; charset=utf-8",
            _ => "application/octet-stream",
        },
    }
}

/// Told to every agent at the start of a session, with `{dir}` replaced by the folder.
pub const AGENT_NOTE: &str = r#"## Artifacts
This project has a shared folder for work that isn't code: `{dir}` (also `$TURNOUT_ARTIFACTS`). Every chat of the project sees it, on every computer, and the user sees it in Turnout's Artifacts tab, where Markdown, HTML pages, images, PDFs and diagrams are shown properly. It is not part of the repository; nothing in it is committed. Use it when it helps the user: you decide when.
- Plans: `plans/<name>.md`. `- [ ]` and `- [x]` lines are shown as progress.
- Diagrams the user can open and edit: `<name>.excalidraw`: `{"type":"excalidraw","version":2,"elements":[…]}`. Elements may be short: `{"type":"rectangle","id":"hub","x":0,"y":0,"width":180,"height":70,"label":{"text":"Hub"}}`, `{"type":"arrow","x":180,"y":35,"start":{"id":"hub"},"end":{"id":"node"},"label":{"text":"iroh"}}`; also `ellipse`, `diamond`, `text` (`"text":"…"`), `frame`. Or Mermaid: `<name>.mmd`, or a ```mermaid block in Markdown.
- HTML pages open in a sandboxed frame; put scripts, styles and images next to them, relative links work.
- Files the user attaches to a message are here too.
- To show the user an image, a screenshot or a page in the chat, call Turnout's `show` tool with its path (also for files outside this folder). Markdown images with an absolute path into this folder are shown in your message."#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(ArtifactKind::of("plans/x.md", None), ArtifactKind::Plan);
        assert_eq!(ArtifactKind::of("notes/x.md", None), ArtifactKind::Markdown);
        assert_eq!(
            ArtifactKind::of("x.md", Some(b"---\ntitle: X\nkind: plan\n---\n# X")),
            ArtifactKind::Plan
        );
        assert_eq!(
            ArtifactKind::of("a/b.excalidraw", None),
            ArtifactKind::Whiteboard
        );
        assert_eq!(ArtifactKind::of("r.HTML", None), ArtifactKind::Html);
        assert_eq!(
            ArtifactKind::of("data.bin", Some(&[0, 1, 2])),
            ArtifactKind::Other
        );
        assert_eq!(
            ArtifactKind::of("Makefile", Some(b"all:\n")),
            ArtifactKind::Text
        );
    }

    #[test]
    fn paths() {
        assert_eq!(normalize_path("./a//b/c.md").as_deref(), Some("a/b/c.md"));
        assert_eq!(normalize_path("a\\b.md").as_deref(), Some("a/b.md"));
        for bad in ["/etc/passwd", "a/../b", "", ".git/config", "a:b"] {
            assert_eq!(normalize_path(bad), None, "{bad}");
        }
        assert_eq!(
            conflict_path("plans/x.md", "Fix: login"),
            "plans/x (from Fix- login).md"
        );
        assert_eq!(conflict_path("notes", "node-b"), "notes (from node-b)");
        assert_eq!(conflict_path(".env", "a"), ".env (from a)");
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_type("a/B.PNG"), "image/png");
        assert_eq!(mime_type("x.rs"), "text/plain; charset=utf-8");
        assert_eq!(mime_type("x.mmd"), "text/plain; charset=utf-8");
        assert_eq!(mime_type("x.bin"), "application/octet-stream");
    }
}
