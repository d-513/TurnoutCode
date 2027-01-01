//! Images and other files that agents show the user ([`turnout_protocol::media`]).
//!
//! [`super::stream`] finds them in what an agent sends: image, audio and resource blocks of its
//! message or of a tool's result (Claude's `Read` of a picture, a browser's screenshot), and
//! resource links. Bytes become an [`Out::Blob`], which goes to the Hub's vault, and a `Media`
//! event refers to it; base64 never stays in a session event. Also Turnout's `show` tool, which
//! any agent can call with a path.

use super::{Runner, stream::Out};
use crate::hub_client::HubLink;
use base64::Engine;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use turnout_cas::BlobStore;
use turnout_protocol::{
    artifacts::mime_type,
    cas::BlobHash,
    ids::{BlockId, SessionEventId},
    media::{MAX_BYTES, MediaSource, extension, shown_inline},
    model::SessionPayload,
    rpc::{DaemonRequest, HubResponse},
};

/// The folders that paths are seen against, as the agent sees them (no symlinks), each with a
/// trailing slash.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub cwd: String,
    pub artifacts: Option<String>,
}

impl Places {
    pub fn new(cwd: &Path, artifacts: Option<&Path>) -> Self {
        Self {
            cwd: dir_string(cwd),
            artifacts: artifacts.map(dir_string),
        }
    }

    /// What a link or a path leads to.
    pub fn source(&self, uri: &str) -> MediaSource {
        let path = match uri.strip_prefix("file://") {
            Some(p) => Some(percent_decode(p)),
            None => uri.starts_with('/').then(|| uri.to_owned()),
        };
        let Some(path) = path else {
            return MediaSource::Link {
                uri: uri.to_owned(),
            };
        };
        if let Some(a) = &self.artifacts
            && let Some(rel) = path.strip_prefix(a.as_str())
        {
            return MediaSource::Artifact {
                path: rel.to_owned(),
            };
        }
        if let Some(rel) = path.strip_prefix(self.cwd.as_str()) {
            return MediaSource::File {
                path: rel.to_owned(),
            };
        }
        MediaSource::Link {
            uri: uri.to_owned(),
        }
    }
}

fn dir_string(p: &Path) -> String {
    let p = p.canonicalize().unwrap_or_else(|_| p.into());
    format!("{}/", p.display().to_string().trim_end_matches('/'))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode(data: &str) -> Option<Vec<u8>> {
    if data.len() as u64 / 4 * 3 > MAX_BYTES {
        return None;
    }
    let clean: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean)
        .ok()
        .filter(|b| !b.is_empty())
}

/// The last part of a path or link, without a query.
fn file_name(uri: &str) -> Option<&str> {
    let uri = uri.split(['?', '#']).next().unwrap_or(uri);
    uri.rsplit('/').next().filter(|n| !n.is_empty())
}

/// What a block of an agent's message, or of a tool's result, shows. Text shows nothing here.
pub fn of_block(c: &Value, places: &Places, tool: Option<&str>) -> Vec<Out> {
    let s = |v: &Value, k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let shown = |hash, mime: String, name, bytes, source, caption| Media {
        hash,
        mime,
        name,
        bytes,
        source,
        caption,
        tool_call_id: tool.map(str::to_owned),
    };
    match c["type"].as_str() {
        Some(kind @ ("image" | "audio")) => {
            let mime = s(c, "mimeType").unwrap_or_else(|| format!("{kind}/png"));
            let uri = s(c, "uri");
            let name = uri
                .as_deref()
                .and_then(file_name)
                .map_or_else(|| format!("{kind}.{}", extension(&mime)), str::to_owned);
            let source = uri.map_or(MediaSource::Sent, |u| places.source(&u));
            let bytes = s(c, "data").and_then(|d| decode(&d));
            shown(None, mime, name, None, source, None).with(bytes)
        }
        Some("resource") => {
            let r = &c["resource"];
            let uri = s(r, "uri").unwrap_or_default();
            let mime = s(r, "mimeType").unwrap_or_else(|| mime_type(&uri).to_owned());
            let name =
                file_name(&uri).map_or_else(|| format!("file.{}", extension(&mime)), str::to_owned);
            let bytes = match (s(r, "blob"), r["text"].as_str()) {
                (Some(b), _) => decode(&b),
                (None, Some(t)) if !t.is_empty() && t.len() as u64 <= MAX_BYTES => {
                    Some(t.as_bytes().to_vec())
                }
                _ => None,
            };
            let source = match uri.is_empty() {
                true => MediaSource::Sent,
                false => places.source(&uri),
            };
            shown(None, mime, name, None, source, None).with(bytes)
        }
        Some("resource_link") => {
            let Some(uri) = s(c, "uri") else {
                return Vec::new();
            };
            let mime = s(c, "mimeType").unwrap_or_else(|| mime_type(&uri).to_owned());
            let name = s(c, "title")
                .or_else(|| s(c, "name"))
                .or_else(|| file_name(&uri).map(str::to_owned))
                .unwrap_or_else(|| uri.clone());
            let size = c["size"].as_i64();
            let m = shown(
                None,
                mime,
                name,
                size,
                places.source(&uri),
                s(c, "description"),
            );
            vec![m.event()]
        }
        _ => Vec::new(),
    }
}

/// A `Media` event before it is one.
pub struct Media {
    pub hash: Option<BlobHash>,
    pub mime: String,
    pub name: String,
    pub bytes: Option<i64>,
    pub source: MediaSource,
    pub caption: Option<String>,
    pub tool_call_id: Option<String>,
}

impl Media {
    fn event(self) -> Out {
        Out::Event(
            SessionEventId::new(),
            SessionPayload::Media {
                hash: self.hash,
                mime: self.mime,
                name: self.name,
                bytes: self.bytes,
                source: self.source,
                caption: self.caption,
                tool_call_id: self.tool_call_id,
            },
        )
    }

    /// With the bytes, if there are any: they are stored first. Without, only a reference to
    /// somewhere else is left to show.
    fn with(mut self, bytes: Option<Vec<u8>>) -> Vec<Out> {
        match bytes {
            Some(b) => {
                let hash = turnout_cas::hash_bytes(&b);
                self.hash = Some(hash.clone());
                self.bytes = Some(b.len() as i64);
                vec![Out::Blob { hash, bytes: b }, self.event()]
            }
            None if self.source != MediaSource::Sent => vec![self.event()],
            None => Vec::new(),
        }
    }
}

/// Takes the files out of a tool call's `content` (ACP `ToolCallContent[]`): they are shown on
/// their own, and the call keeps only their hash. `shown`: what this call showed already, since
/// agents repeat the content in every update.
pub fn take_from_tool(
    content: &mut Value,
    places: &Places,
    tool: &str,
    shown: &mut HashSet<BlobHash>,
) -> Vec<Out> {
    let mut out = Vec::new();
    for item in content.as_array_mut().into_iter().flatten() {
        let c = &mut item["content"];
        if !matches!(c["type"].as_str(), Some("image" | "audio" | "resource")) {
            continue;
        }
        let found = of_block(c, places, Some(tool));
        let hash = found.iter().find_map(|o| match o {
            Out::Blob { hash, .. } => Some(hash.clone()),
            _ => None,
        });
        if let Some(h) = &hash {
            c["hash"] = h.as_str().into();
            if let Some(o) = c.as_object_mut() {
                o.remove("data");
            }
            if let Some(o) = c["resource"].as_object_mut() {
                o.remove("blob");
            }
        }
        if hash.as_ref().is_none_or(|h| shown.insert(h.clone())) {
            out.extend(found);
        }
    }
    strip(content);
    out
}

/// Bytes are left out of what is stored about a tool call: any long base64 string (`data`,
/// `blob`, a screenshot in `rawOutput`).
pub fn strip(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > 4096 && looks_base64(s) => {
            *s = format!("(left out: {} bytes of base64)", s.len());
        }
        Value::Array(a) => a.iter_mut().for_each(strip),
        Value::Object(o) => o.values_mut().for_each(strip),
        _ => {}
    }
}

fn looks_base64(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
}

/// Into the local store, then the Hub's vault, unless it is there already.
pub async fn keep(
    link: &HubLink,
    store: &BlobStore,
    hash: &BlobHash,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let stored = store.put_bytes(bytes).await?;
    anyhow::ensure!(&stored == hash, "the bytes changed on the way");
    let missing = match link
        .request(DaemonRequest::MissingBlobs {
            hashes: vec![hash.clone()],
        })
        .await?
    {
        HubResponse::MissingBlobs(m) => m,
        other => anyhow::bail!("unexpected MissingBlobs response: {other:?}"),
    };
    if !missing.is_empty() {
        super::cas_sync::upload_blob(link, store, hash).await?;
    }
    Ok(())
}

/// Longest side of a picture handed to a model: bigger ones are scaled down by the model's own
/// service anyway, after costing the upload and, for some agents, the context.
pub const MODEL_EDGE: u32 = 1568;
/// Pictures up to this size and `MODEL_EDGE` go to the model as they are.
const MODEL_KEEP: usize = 512 * 1024;
/// Never decode more pixels than this.
const MODEL_PIXELS: u64 = 64_000_000;

/// A picture as a model should get it (png, jpeg, gif or webp only: the formats every agent's
/// model takes): longest side at most [`MODEL_EDGE`], re-encoded (JPEG, PNG if it has
/// transparency) only when that makes it smaller. `None`: not a picture of those formats, or
/// unreadable; send no bytes then. Blocking: run it off the async threads.
pub fn for_model(bytes: &[u8], mime: &str) -> Option<(Vec<u8>, &'static str)> {
    use image::{ImageFormat as F, ImageReader};
    let (format, same) = match mime.split(';').next()?.trim().to_ascii_lowercase().as_str() {
        "image/png" => (F::Png, "image/png"),
        "image/jpeg" => (F::Jpeg, "image/jpeg"),
        "image/gif" => (F::Gif, "image/gif"),
        "image/webp" => (F::WebP, "image/webp"),
        _ => return None,
    };
    let reader = || ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let (w, h) = reader().into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > MODEL_PIXELS {
        return None;
    }
    let big = w.max(h) > MODEL_EDGE;
    if !big && bytes.len() <= MODEL_KEEP {
        return Some((bytes.to_vec(), same));
    }
    let mut img = reader().decode().ok()?;
    if big {
        img = img.resize(
            MODEL_EDGE,
            MODEL_EDGE,
            image::imageops::FilterType::Triangle,
        );
    }
    let mut out = std::io::Cursor::new(Vec::new());
    let made = if img.color().has_alpha() {
        img.write_to(&mut out, F::Png).map(|()| "image/png")
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode_image(&img.to_rgb8())
            .map(|()| "image/jpeg")
    }
    .ok()?;
    let out = out.into_inner();
    // Re-encoding a small, already-fine picture can grow it.
    if !big && out.len() >= bytes.len() {
        return Some((bytes.to_vec(), same));
    }
    Some((out, made))
}

/// Meta keys of blobs a Media event refers to that the Hub's vault doesn't have yet.
const UNSENT: &str = "unsent_blob:";

/// Like [`keep`], but a Hub that can't be reached is no failure: the blob stays in the local
/// store, is written down, and [`send_unsent`] uploads it when the Hub is back.
pub async fn keep_or_later(
    link: &HubLink,
    store: &BlobStore,
    hash: &BlobHash,
    bytes: &[u8],
) -> anyhow::Result<()> {
    if let Err(e) = keep(link, store, hash, bytes).await {
        tracing::debug!(%hash, error = %e, "the blob stays on this node for now");
        store.put_bytes(bytes).await?;
        link.cache()
            .meta_set(&format!("{UNSENT}{hash}"), "1")
            .await?;
    }
    Ok(())
}

/// Upload what [`keep_or_later`] left here. A blob that is gone from the store is forgotten; one
/// that can't be sent now stays listed.
pub async fn send_unsent(link: &HubLink, store: &BlobStore) -> anyhow::Result<()> {
    for (key, _) in link.cache().meta_like(UNSENT).await? {
        let Ok(hash) = key[UNSENT.len()..].parse::<BlobHash>() else {
            link.cache().meta_delete(&key).await?;
            continue;
        };
        if !store.contains(&hash).await {
            link.cache().meta_delete(&key).await?;
            continue;
        }
        match super::cas_sync::upload_blob(link, store, &hash).await {
            Ok(()) => link.cache().meta_delete(&key).await?,
            Err(e) => {
                tracing::debug!(%hash, error = %e, "uploading a kept blob failed; later");
                break;
            }
        }
    }
    Ok(())
}

pub const SHOW_DESCRIPTION: &str = "Show the user a file in this chat: an image (a screenshot, a chart, a rendered page), audio or video, an HTML page or document of the artifacts, or any other file. Images and media are shown inline, other files as a line that opens them. Use it whenever seeing something says more than describing it. Paths are absolute or relative to your folder.";

impl Runner {
    /// Turnout's `show` tool.
    pub async fn show(&self, id: BlockId, args: &Value) -> anyhow::Result<String> {
        let b = self.working(id)?;
        let path = args["path"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| anyhow::anyhow!("path is missing"))?;
        let caption = args["caption"]
            .as_str()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        let cwd = b.acp.cwd.clone();
        let places = Places::new(&cwd, b.acp.artifacts.as_deref());
        let file = resolve(&cwd, b.acp.artifacts.as_deref(), path)
            .ok_or_else(|| anyhow::anyhow!("there is no file {path:?}"))?;
        let meta = tokio::fs::metadata(&file).await?;
        anyhow::ensure!(meta.is_file(), "{path:?} is not a file");
        let shown_path = file.display().to_string();
        let source = places.source(&shown_path);
        let mime = mime_type(&shown_path).to_owned();
        let name = file_name(&shown_path).unwrap_or(path).to_owned();
        // Media as they are now. Pages and documents open where they are; files that are nowhere
        // else are kept.
        let elsewhere = matches!(
            source,
            MediaSource::Artifact { .. } | MediaSource::File { .. }
        );
        let store = (shown_inline(&mime) || !elsewhere) && meta.len() <= MAX_BYTES;
        let source = if elsewhere { source } else { MediaSource::Sent };
        anyhow::ensure!(
            store || elsewhere,
            "{path:?} is too big to show ({} MB at most)",
            MAX_BYTES >> 20
        );
        let mut hash = None;
        if store {
            let bytes = tokio::fs::read(&file).await?;
            let h = turnout_cas::hash_bytes(&bytes);
            keep_or_later(&self.link, &self.cas.store, &h, &bytes).await?;
            hash = Some(h);
        }
        let payload = SessionPayload::Media {
            hash,
            mime,
            name,
            bytes: Some(meta.len() as i64),
            source,
            caption,
            tool_call_id: None,
        };
        self.acp.emit(id, payload).await?;
        Ok("Shown to the user.".into())
    }
}

/// A path as the agent gave it: must resolve inside the chat workspace (`cwd`) or project
/// `artifacts` directory so prompt-injected agents cannot exfiltrate arbitrary host files
/// (such as `~/.ssh/*`, `node.key`, or `$TURNOUT_CREDENTIALS`).
fn resolve(cwd: &Path, artifacts: Option<&Path>, path: &str) -> Option<PathBuf> {
    let path = path.strip_prefix("file://").unwrap_or(path);
    let p = Path::new(path);
    let found = if p.is_absolute() {
        Some(p.to_owned())
    } else {
        [Some(cwd), artifacts]
            .into_iter()
            .flatten()
            .map(|d| d.join(p))
            .find(|f| f.exists())
    };
    let canon = found.and_then(|f| f.canonicalize().ok())?;
    let allowed = [Some(cwd), artifacts]
        .into_iter()
        .flatten()
        .filter_map(|d| d.canonicalize().ok())
        .any(|root| canon.starts_with(&root));
    allowed.then_some(canon)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_blob_made_offline_is_remembered_until_it_can_go_up() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let link = HubLink::new(crate::local_cache::LocalCache::in_memory().await.unwrap());
        let bytes = b"a screenshot".to_vec();
        let hash = turnout_cas::hash_bytes(&bytes);
        keep_or_later(&link, &store, &hash, &bytes).await.unwrap();
        assert!(store.contains(&hash).await);
        let key = format!("{UNSENT}{hash}");
        assert!(link.cache().meta_get(&key).await.unwrap().is_some());
        // Still offline: it stays listed.
        send_unsent(&link, &store).await.unwrap();
        assert!(link.cache().meta_get(&key).await.unwrap().is_some());
    }

    use super::*;
    use serde_json::json;

    fn places() -> Places {
        Places {
            cwd: "/w/repo/".into(),
            artifacts: Some("/w/.artifacts/".into()),
        }
    }

    #[test]
    fn links_lead_to_artifacts_files_or_elsewhere() {
        let p = places();
        assert_eq!(
            p.source("file:///w/.artifacts/plans/a%20b.png"),
            MediaSource::Artifact {
                path: "plans/a b.png".into()
            }
        );
        assert_eq!(
            p.source("/w/repo/src/x.ts"),
            MediaSource::File {
                path: "src/x.ts".into()
            }
        );
        assert_eq!(
            p.source("https://example.com/x.png"),
            MediaSource::Link {
                uri: "https://example.com/x.png".into()
            }
        );
    }

    fn picture(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([((x * 7) ^ (y * 3)) as u8, (x ^ y) as u8, (x * y) as u8])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn pictures_for_a_model_are_shrunk_but_small_ones_stay() {
        let small = picture(64, 48);
        assert_eq!(
            for_model(&small, "image/png"),
            Some((small.clone(), "image/png"))
        );
        let big = picture(1600, 200);
        let (out, mime) = for_model(&big, "image/png").unwrap();
        assert_eq!(mime, "image/jpeg");
        assert!(out.len() < big.len());
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (MODEL_EDGE, 196));
        // Not a picture a model takes, or not a picture at all.
        assert_eq!(for_model(&small, "image/bmp"), None);
        assert_eq!(for_model(b"nope", "image/png"), None);
    }

    #[test]
    fn long_base64_is_left_out() {
        let mut v = json!({"rawOutput": [{"type": "image", "source": {"data": "QUJD".repeat(2000)}}], "x": "short text"});
        strip(&mut v);
        let data = v["rawOutput"][0]["source"]["data"].as_str().unwrap();
        assert!(data.starts_with("(left out"), "{data}");
        assert_eq!(v["x"], "short text");
    }
}
