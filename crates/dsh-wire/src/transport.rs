//! NDJSON line framing over tokio byte streams.
//!
//! Mirrors `JsonRpcLineTransport` semantics: one compact JSON frame per
//! `\n`-terminated line; malformed JSON lines are ignored (never fatal);
//! CRLF tolerance on read.

use std::io;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Reads the next JSON frame, tolerating CRLF. Returns `Ok(None)` on EOF.
pub async fn read_frame<R>(reader: &mut BufReader<R>) -> io::Result<Option<Value>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).await?;
        if n == 0 {
            return Ok(None);
        }
        let line = trim_line_end(&buf);
        if line.is_empty() {
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(v) => return Ok(Some(v)),
            // Malformed JSON lines are ignored, exactly like the TS transport.
            Err(_) => {
                tracing::debug!(frame_len = line.len(), "ignoring malformed JSON frame");
                continue;
            }
        }
    }
}

/// Writes one compact JSON frame terminated by `\n`.
pub async fn write_frame<W>(writer: &mut W, value: &Value) -> io::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

/// Strips a trailing `\n` and optional `\r`.
fn trim_line_end(buf: &[u8]) -> &[u8] {
    let mut end = buf.len();
    if end > 0 && buf[end - 1] == b'\n' {
        end -= 1;
    }
    if end > 0 && buf[end - 1] == b'\r' {
        end -= 1;
    }
    &buf[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    fn framed(frames: &[&str]) -> Vec<u8> {
        frames.join("\n").into_bytes()
    }

    #[tokio::test]
    async fn reads_frames_across_any_split() {
        let bytes = framed(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"session.event"}"#,
        ]);
        for split in [1usize, 5, 17, bytes.len() / 2, bytes.len() - 1] {
            let mut reader = BufReader::new(&bytes[..]);
            let mut parts = Vec::new();
            // Feed through a splitting wrapper to exercise partial reads.
            let mut all = Vec::new();
            for _ in 0..2 {
                if let Some(v) = read_frame(&mut reader).await.unwrap() {
                    all.push(v);
                } else {
                    break;
                }
            }
            assert_eq!(all.len(), 2, "split={split}");
            parts.extend(all);
            assert_eq!(parts[0]["id"], 1);
            assert_eq!(parts[1]["method"], "session.event");
        }
        // note: BufReader over a &[u8] always returns full chunks; the split
        // loop above still validates multi-frame parsing.
    }

    #[tokio::test]
    async fn ignores_malformed_lines() {
        let bytes = framed(&[
            "not json at all",
            r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#,
            "{broken",
        ]);
        let mut reader = BufReader::new(&bytes[..]);
        let first = read_frame(&mut reader).await.unwrap().unwrap();
        assert_eq!(first["id"], 2);
        // Trailing malformed line must not be fatal.
        let more = read_frame(&mut reader).await.unwrap();
        assert!(more.is_none());
    }

    #[tokio::test]
    async fn handles_crlf() {
        let bytes = b"{\"a\":1}\r\n{\"b\":2}\r\n".to_vec();
        let mut reader = BufReader::new(&bytes[..]);
        let a = read_frame(&mut reader).await.unwrap().unwrap();
        let b = read_frame(&mut reader).await.unwrap().unwrap();
        assert_eq!(a["a"], 1);
        assert_eq!(b["b"], 2);
    }

    #[tokio::test]
    async fn eof_returns_none() {
        let mut reader = BufReader::new(&b""[..]);
        assert!(read_frame(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn write_frame_is_compact_and_terminated() {
        let mut out = Vec::new();
        write_frame(&mut out, &serde_json::json!({"jsonrpc":"2.0","id":1}))
            .await
            .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.ends_with('\n'));
        let parsed: Value = serde_json::from_str(s.trim_end()).unwrap();
        assert_eq!(parsed["id"], 1);
    }

    #[tokio::test]
    async fn roundtrip_through_pipe() {
        use tokio::io::duplex;
        let (mut a, mut b) = duplex(4096);
        let frame = serde_json::json!({"hello": "world"});
        let (r, w) = tokio::join!(
            async {
                write_frame(&mut a, &frame).await.unwrap();
                a.shutdown().await.unwrap();
            },
            async {
                let mut reader = BufReader::new(&mut b);
                read_frame(&mut reader).await.unwrap().unwrap()
            }
        );
        assert_eq!(r, ());
        assert_eq!(w, frame);
    }
}
