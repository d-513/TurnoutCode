//! Minimal HTTP/1.1 client over a Unix domain socket (handles `Content-Length`, chunked, and
//! read-to-EOF bodies), for the Firecracker API socket.
//!
//! The response ends where HTTP framing says it ends, **not** at EOF: some socket proxies keep
//! the connection open even when asked to close it.

use anyhow::{Context, anyhow, bail};
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Serialize a request (exposed for tests).
pub fn encode_request(method: &str, path: &str, body: Option<&serde_json::Value>) -> Vec<u8> {
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nUser-Agent: turnoutd\r\n\
         Accept: application/json\r\nConnection: close\r\n"
    );
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    req.into_bytes()
}

#[cfg(unix)]
pub async fn request(
    socket: &Path,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
) -> anyhow::Result<Response> {
    let mut s = tokio::net::UnixStream::connect(socket)
        .await
        .with_context(|| format!("connect {}", socket.display()))?;
    s.write_all(&encode_request(method, path, body)).await?;
    read_response(&mut s).await
}

#[cfg(unix)]
async fn read_response(s: &mut tokio::net::UnixStream) -> anyhow::Result<Response> {
    let mut raw = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = s.read(&mut buf).await?;
        if n == 0 {
            return parse_response(&raw);
        }
        raw.extend_from_slice(&buf[..n]);
        if is_complete(&raw) {
            return parse_response(&raw);
        }
    }
}

/// Does `raw` hold a whole response according to its own framing? Responses with
/// neither `Content-Length` nor chunked encoding only end at EOF.
pub fn is_complete(raw: &[u8]) -> bool {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    let framed = head.split("\r\n").skip(1).any(|l| {
        l.starts_with("content-length:")
            || (l.starts_with("transfer-encoding:") && l.contains("chunked"))
    });
    framed && parse_response(raw).is_ok()
}

#[cfg(not(unix))]
pub async fn request(
    _socket: &Path,
    _method: &str,
    _path: &str,
    _body: Option<&serde_json::Value>,
) -> anyhow::Result<Response> {
    bail!("unix sockets are not supported on this platform")
}

pub fn parse_response(raw: &[u8]) -> anyhow::Result<Response> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("truncated HTTP response"))?;
    let head = std::str::from_utf8(&raw[..end])?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("bad status line {status_line:?}"))?;
    let mut content_length = None;
    let mut chunked = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            if k == "content-length" {
                content_length = v.parse::<usize>().ok();
            } else if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                chunked = true;
            }
        }
    }
    let rest = &raw[end + 4..];
    let body = if chunked {
        decode_chunked(rest)?
    } else if let Some(n) = content_length {
        if rest.len() < n {
            bail!("short body: {} < {n}", rest.len());
        }
        rest[..n].to_vec()
    } else {
        rest.to_vec()
    };
    Ok(Response { status, body })
}

fn decode_chunked(mut b: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let nl = b
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| anyhow!("bad chunk header"))?;
        let size_s = std::str::from_utf8(&b[..nl])?;
        let size = usize::from_str_radix(size_s.split(';').next().unwrap_or("").trim(), 16)
            .with_context(|| format!("bad chunk size {size_s:?}"))?;
        b = &b[nl + 2..];
        if size == 0 {
            return Ok(out);
        }
        if b.len() < size + 2 {
            bail!("truncated chunk");
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn http_codec() {
        let req = encode_request("PUT", "/x", Some(&json!({"a":1})));
        let s = String::from_utf8(req).unwrap();
        assert!(s.starts_with("PUT /x HTTP/1.1\r\n"));
        assert!(s.contains("Content-Length: 7\r\n"));
        assert!(s.ends_with("\r\n\r\n{\"a\":1}"));

        let r = parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"{}"[..]));
        let r = parse_response(
            b"HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!((r.status, r.body.as_slice()), (202, &b"abcde"[..]));
        assert!(parse_response(b"garbage").is_err());
    }

    /// A server that answers but never closes the connection must not look like a hang.
    #[cfg(unix)]
    #[tokio::test]
    async fn answers_without_waiting_for_eof() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("api.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut tmp = [0u8; 4096];
            let _ = s.read(&mut tmp).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nf\r\n{\"type\":")
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            s.write_all(b"\"sync\"}\r\n0\r\n\r\n").await.unwrap();
            std::future::pending::<()>().await;
        });
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            request(&sock, "GET", "/", None),
        )
        .await
        .expect("must not wait for EOF")
        .unwrap();
        assert_eq!(r.body, b"{\"type\":\"sync\"}");
    }
}
