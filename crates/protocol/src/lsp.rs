//! Language servers on nodes (AGENTS.md §5.17). The Code page's editor speaks LSP to a server that
//! runs in the branch's folder on the node holding the branch: browser ↔ Hub (WebSocket) ↔ node
//! ([`StreamHeader::Lsp`](crate::rpc::StreamHeader::Lsp)).
//!
//! The stream is a sequence of messages, each `u32` big-endian length + UTF-8 JSON, both ways
//! ([`write_message`], [`read_message`]); the Hub turns each into one WebSocket text message and back
//! and never looks inside. Client to node: JSON-RPC as LSP defines it. Node to client: the server's
//! own JSON-RPC (ids of requests the client made are the client's own) and, between them,
//! [`LspNote`]s: objects with a `turnout` key, which no JSON-RPC message has.
//!
//! The node rewrites nothing in the server's messages, so the paths in them are the node's:
//! [`LspNote::Ready::root`] says where the folder is, and the client builds its `file://` URIs from it.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The longest message either side accepts.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// Which language server. One runs per (folder, kind); the browser picks the kind from the file's name
/// (`apps/web/src/features/code/lsp/servers.ts`), the node from the table of commands it may start
/// (`crates/daemon/src/runner/lsp/table.rs`), never from anything the browser sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum LspServer {
    Rust,
    Typescript,
    Go,
    Python,
    Clang,
    Nix,
    Zig,
    Lua,
    Bash,
    Json,
    Css,
    Html,
    Yaml,
    Toml,
    Markdown,
}

impl LspServer {
    pub const ALL: [LspServer; 15] = [
        Self::Rust,
        Self::Typescript,
        Self::Go,
        Self::Python,
        Self::Clang,
        Self::Nix,
        Self::Zig,
        Self::Lua,
        Self::Bash,
        Self::Json,
        Self::Css,
        Self::Html,
        Self::Yaml,
        Self::Toml,
        Self::Markdown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Typescript => "typescript",
            Self::Go => "go",
            Self::Python => "python",
            Self::Clang => "clang",
            Self::Nix => "nix",
            Self::Zig => "zig",
            Self::Lua => "lua",
            Self::Bash => "bash",
            Self::Json => "json",
            Self::Css => "css",
            Self::Html => "html",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Markdown => "markdown",
        }
    }

    /// What the status bar calls the language this server is for.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Typescript => "TypeScript and JavaScript",
            Self::Go => "Go",
            Self::Python => "Python",
            Self::Clang => "C and C++",
            Self::Nix => "Nix",
            Self::Zig => "Zig",
            Self::Lua => "Lua",
            Self::Bash => "Shell",
            Self::Json => "JSON",
            Self::Css => "CSS",
            Self::Html => "HTML",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Markdown => "Markdown",
        }
    }
}

impl std::str::FromStr for LspServer {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| format!("unknown language server {s:?}"))
    }
}

/// What the node says between the server's own messages: how far the server is, and why not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "turnout", rename_all = "snake_case")]
pub enum LspNote {
    /// Being found or made ready (the folder's Nix environment can take a while); `detail` is the latest line.
    Starting {
        server: LspServer,
        detail: Option<String>,
    },
    /// The server runs; the client may send `initialize`. `root` is the folder on the node, `command` what runs,
    /// `environment` where its tools came from (`None`: the node's own `PATH`).
    Ready {
        server: LspServer,
        command: String,
        root: String,
        environment: Option<String>,
    },
    /// None of the commands that serve this language is installed (in the folder's environment, nor on `PATH`).
    Missing {
        server: LspServer,
        tried: Vec<String>,
    },
    /// The server could not start, or stopped. The stream ends after this.
    Failed { server: LspServer, detail: String },
    /// Another window had this file open and closed it; the server forgot it. If this client still has
    /// it open, it sends `textDocument/didOpen` again (with its own text).
    Reopen { uri: String },
}

/// Is this message a note (and not JSON-RPC)? Cheap: looks for the key, not for a whole parse.
pub fn parse_note(message: &[u8]) -> Option<LspNote> {
    if !message.windows(10).any(|w| w == b"\"turnout\":") {
        return None;
    }
    serde_json::from_slice(message).ok()
}

pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, json: &[u8]) -> std::io::Result<()> {
    if json.len() > MAX_MESSAGE {
        return Err(std::io::Error::other("language server message too large"));
    }
    w.write_all(&(json.len() as u32).to_be_bytes()).await?;
    w.write_all(json).await?;
    w.flush().await
}

/// The next message; `None` at the end of the stream.
pub async fn read_message<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(std::io::Error::other("language server message too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for k in LspServer::ALL {
            assert_eq!(k.as_str().parse::<LspServer>().unwrap(), k);
            assert_eq!(
                serde_json::to_string(&k).unwrap(),
                format!("\"{}\"", k.as_str())
            );
        }
        assert!("cobol".parse::<LspServer>().is_err());
    }

    #[test]
    fn notes_are_told_from_json_rpc() {
        let note = LspNote::Missing {
            server: LspServer::Go,
            tried: vec!["gopls".into()],
        };
        let json = serde_json::to_vec(&note).unwrap();
        assert_eq!(parse_note(&json), Some(note));
        let rpc = br#"{"jsonrpc":"2.0","id":1,"result":{"turnout":"not a note"}}"#;
        assert_eq!(parse_note(rpc), None);
        assert_eq!(
            parse_note(br#"{"jsonrpc":"2.0","method":"initialized"}"#),
            None
        );
    }

    #[tokio::test]
    async fn messages_are_framed() {
        let (mut a, mut b) = tokio::io::duplex(64);
        write_message(&mut a, b"{\"a\":1}").await.unwrap();
        write_message(&mut a, b"{}").await.unwrap();
        drop(a);
        assert_eq!(read_message(&mut b).await.unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(read_message(&mut b).await.unwrap().unwrap(), b"{}");
        assert_eq!(read_message(&mut b).await.unwrap(), None);
    }
}
