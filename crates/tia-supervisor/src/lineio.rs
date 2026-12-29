//! Bounded line reading: a line longer than the limit is consumed and reported, never buffered.

use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// One line read from a stream (without the trailing `\n`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// A complete line within the limit (a final unterminated line at EOF counts too).
    Ok(Vec<u8>),
    /// The line exceeded `max` bytes; its content was discarded. Carries the total length.
    TooLong(usize),
    Eof,
}

/// Read the next line of at most `max` bytes (excluding `\n`).
pub(crate) async fn read_line_bounded<R: AsyncBufRead + Unpin>(r: &mut R, max: usize) -> io::Result<Line> {
    let mut buf = Vec::new();
    let mut len = 0usize;
    let mut saw_any = false;
    loop {
        let chunk = r.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(if !saw_any {
                Line::Eof
            } else if len > max {
                Line::TooLong(len)
            } else {
                Line::Ok(buf)
            });
        }
        saw_any = true;
        let (part, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (&chunk[..i], Some(i + 1)),
            None => (chunk, None),
        };
        len += part.len();
        if len <= max {
            buf.extend_from_slice(part);
        } else if !buf.is_empty() {
            buf = Vec::new();
        }
        let consumed = done.unwrap_or(chunk.len());
        r.consume(consumed);
        if done.is_some() {
            return Ok(if len > max {
                Line::TooLong(len)
            } else {
                Line::Ok(buf)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn splits_and_bounds_lines() {
        let data: &[u8] = b"abc\n0123456789\n\nxy";
        let mut r = BufReader::with_capacity(4, data);
        assert_eq!(
            read_line_bounded(&mut r, 5).await.unwrap(),
            Line::Ok(b"abc".to_vec())
        );
        assert_eq!(read_line_bounded(&mut r, 5).await.unwrap(), Line::TooLong(10));
        assert_eq!(read_line_bounded(&mut r, 5).await.unwrap(), Line::Ok(Vec::new()));
        assert_eq!(
            read_line_bounded(&mut r, 5).await.unwrap(),
            Line::Ok(b"xy".to_vec())
        );
        assert_eq!(read_line_bounded(&mut r, 5).await.unwrap(), Line::Eof);
    }

    #[tokio::test]
    async fn exactly_at_limit_is_ok() {
        let data: &[u8] = b"12345\r\n";
        let mut r = BufReader::new(data);
        assert_eq!(
            read_line_bounded(&mut r, 6).await.unwrap(),
            Line::Ok(b"12345\r".to_vec())
        );
    }
}
