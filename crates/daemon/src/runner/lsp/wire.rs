//! The base protocol of LSP: `Content-Length: N\r\n\r\n` and N bytes of JSON.

use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
};
use turnout_protocol::lsp::MAX_MESSAGE;

/// The next message of a server; `None` at the end of its output. Headers other than the length are ignored.
pub async fn read<R: AsyncBufRead + AsyncRead + Unpin>(
    r: &mut R,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if r.take(8192).read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        let l = line.trim_end();
        if l.is_empty() {
            if length.is_some() {
                break;
            }
            // Blank lines between messages are harmless.
            continue;
        }
        if let Some((name, value)) = l.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(
                value
                    .trim()
                    .parse()
                    .map_err(|_| std::io::Error::other("bad Content-Length"))?,
            );
        }
    }
    let n = length.unwrap_or_default();
    if n > MAX_MESSAGE {
        return Err(std::io::Error::other("language server message too large"));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

pub async fn write<W: AsyncWrite + Unpin>(w: &mut W, json: &[u8]) -> std::io::Result<()> {
    w.write_all(format!("Content-Length: {}\r\n\r\n", json.len()).as_bytes())
        .await?;
    w.write_all(json).await?;
    w.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn reads_what_it_writes_and_what_servers_add() {
        let mut buf = Vec::new();
        write(&mut buf, b"{\"a\":1}").await.unwrap();
        buf.extend_from_slice(b"content-length: 2\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}");
        let mut r = BufReader::new(&buf[..]);
        assert_eq!(read(&mut r).await.unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(read(&mut r).await.unwrap().unwrap(), b"{}");
        assert_eq!(read(&mut r).await.unwrap(), None);
    }

    #[tokio::test]
    async fn refuses_what_is_too_big_or_garbled() {
        let mut r = BufReader::new(&b"Content-Length: 999999999\r\n\r\n"[..]);
        assert!(read(&mut r).await.is_err());
        let mut r = BufReader::new(&b"Content-Length: x\r\n\r\n"[..]);
        assert!(read(&mut r).await.is_err());
        let mut r = BufReader::new(&b"Content-Length: 10\r\n\r\n{}"[..]);
        assert!(read(&mut r).await.is_err());
    }
}
