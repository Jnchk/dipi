//! Shared transport frame limits and bounded line reading.

use std::io;

/// Maximum logical wire frame size shared by the local IPC transport and the
/// WebSocket transport (including JSON protocol frames and responses).
pub const MAX_WIRE_FRAME_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub enum BoundedLineError {
    Io(io::Error),
    TooLarge { limit: usize },
}

impl std::fmt::Display for BoundedLineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BoundedLineError::Io(e) => write!(f, "{e}"),
            BoundedLineError::TooLarge { limit } => {
                write!(f, "frame exceeds maximum size of {limit} bytes")
            }
        }
    }
}

impl From<io::Error> for BoundedLineError {
    fn from(value: io::Error) -> Self {
        BoundedLineError::Io(value)
    }
}

/// Read one newline-terminated frame into `buf` without ever buffering more
/// than `limit` bytes. Returns number of bytes read (including newline);
/// `0` means clean EOF. On overflow the reader is left at the offending point,
/// callers should report the error and close the connection.
pub async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: usize,
) -> Result<usize, BoundedLineError> {
    use tokio::io::AsyncBufReadExt;
    buf.clear();
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline = available.iter().position(|b| *b == b'\n');
        let take = newline.map(|idx| idx + 1).unwrap_or(available.len());
        // The sending side caps the JSON line payload at `limit` and appends a
        // newline delimiter; exclude that delimiter from the size check.
        let payload_take = if newline.is_some() {
            take.saturating_sub(1)
        } else {
            take
        };
        if total.saturating_add(payload_take) > limit {
            return Err(BoundedLineError::TooLarge { limit });
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[test]
    fn bounded_line_reader_enforces_limit() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let data = b"hello\nworld\n";
            let mut reader = BufReader::new(&data[..]);
            let mut buf = Vec::new();
            assert_eq!(
                read_bounded_line(&mut reader, &mut buf, 64).await.unwrap(),
                6
            );
            assert_eq!(buf, b"hello\n");
            assert_eq!(
                read_bounded_line(&mut reader, &mut buf, 64).await.unwrap(),
                6
            );
            assert_eq!(buf, b"world\n");
            assert_eq!(
                read_bounded_line(&mut reader, &mut buf, 64).await.unwrap(),
                0
            );

            let mut reader = BufReader::new(&b"0123456789\n"[..]);
            let err = read_bounded_line(&mut reader, &mut buf, 5)
                .await
                .unwrap_err();
            assert!(matches!(err, BoundedLineError::TooLarge { limit: 5 }));
            assert!(buf.len() <= 5);

            let mut reader = BufReader::new(&b"abcde\n"[..]);
            let mut buf = Vec::new();
            assert_eq!(
                read_bounded_line(&mut reader, &mut buf, 5).await.unwrap(),
                6
            );
            assert_eq!(buf, b"abcde\n");
            let mut reader = BufReader::new(&b"abcdef\n"[..]);
            let mut buf = Vec::new();
            assert!(matches!(
                read_bounded_line(&mut reader, &mut buf, 5)
                    .await
                    .unwrap_err(),
                BoundedLineError::TooLarge { limit: 5 }
            ));
        });
    }
}
