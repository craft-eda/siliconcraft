//! Gzip-compressed input files: a file that starts with the gzip magic bytes is read as the text
//! it holds, whatever its name.

use std::io::{Read, Write};

use flate2::read::MultiGzDecoder;

/// The first two bytes of a gzip member (RFC 1952).
const MAGIC: [u8; 2] = [0x1f, 0x8b];

/// The longest text of a reader that keeps `u32` offsets (`craft_format::check_len`).
pub const LIMIT_U32: u64 = 0xffff_ffff;

/// The bytes of an input file: the file itself, or, when it starts with the gzip magic, all
/// members of the stream decompressed. The output grows by what the stream really yields; no
/// size read from the file (the length trailer) is used. At most `limit + 1` bytes of a stream
/// are kept, so a small file that expands without end cannot use up the memory: a reader with a
/// limit ([`LIMIT_U32`]) then refuses the text for its length (`IO0001`).
///
/// # Errors
///
/// The decoder's error for a damaged stream (bad header, checksum or length, bad data, or a
/// stream that ends early).
pub fn decoded(raw: Vec<u8>, limit: u64) -> Result<Vec<u8>, std::io::Error> {
    if !raw.starts_with(&MAGIC) {
        return Ok(raw);
    }
    let mut out = Vec::new();
    MultiGzDecoder::new(raw.as_slice())
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)?;
    Ok(out)
}

/// Where [`stream`] failed.
#[derive(Debug)]
pub enum StreamError {
    /// The input could not be read, or the output not written.
    Io(std::io::Error),
    /// The gzip stream is damaged (bad header, checksum or length, bad data, or a stream that
    /// ends early).
    Damaged(std::io::Error),
}

/// The bytes [`stream`] moves at a time.
const BLOCK: usize = 1 << 20;

/// Writes the text of the input `src` to `out` as [`decoded`] gives it with no limit, a block at
/// a time, so neither the file nor its text is held in memory: the input itself, or, when it
/// starts with the gzip magic, all members of the stream decompressed. A thread of its own
/// decompresses while `out` writes.
///
/// # Errors
///
/// See [`StreamError`].
#[expect(
    clippy::disallowed_methods,
    reason = "one thread decompresses and one writes, in order through a channel"
)]
pub fn stream(mut src: impl Read + Send, out: &mut dyn Write) -> Result<(), StreamError> {
    let mut head = Vec::with_capacity(MAGIC.len());
    (&mut src)
        .take(MAGIC.len() as u64)
        .read_to_end(&mut head)
        .map_err(StreamError::Io)?;
    let gz = head == MAGIC;
    let src = std::io::BufReader::with_capacity(BLOCK, head.as_slice().chain(src));
    if !gz {
        return copy(src, out, StreamError::Io);
    }
    let (to_out, blocks) = std::sync::mpsc::sync_channel::<std::io::Result<Vec<u8>>>(4);
    let (to_decoder, used) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::scope(|s| {
        s.spawn(move || {
            let mut input = MultiGzDecoder::new(src);
            loop {
                let mut buf = used.try_recv().unwrap_or_default();
                buf.resize(BLOCK, 0);
                let block = fill(&mut input, &mut buf).map(|n| {
                    buf.truncate(n);
                    buf
                });
                let last = !matches!(&block, Ok(b) if !b.is_empty());
                // The writer has given up when the channel is closed.
                if to_out.send(block).is_err() || last {
                    return;
                }
            }
        });
        for block in blocks {
            let block = block.map_err(StreamError::Damaged)?;
            if block.is_empty() {
                return Ok(());
            }
            out.write_all(&block).map_err(StreamError::Io)?;
            let _ = to_decoder.send(block);
        }
        Ok(())
    })
}

/// Reads `input` into `buf` until it is full or the input ends; the bytes read.
fn fill(input: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match input.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Writes `input` to `out`; a failure to read is `damaged`.
fn copy(
    mut input: impl Read,
    out: &mut dyn Write,
    damaged: fn(std::io::Error) -> StreamError,
) -> Result<(), StreamError> {
    let mut buf = vec![0_u8; BLOCK];
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(damaged(e)),
        };
        out.write_all(&buf[..n]).map_err(StreamError::Io)?;
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn plain_bytes_pass_through() {
        assert_eq!(
            decoded(b"library (x) {}".to_vec(), LIMIT_U32).unwrap(),
            b"library (x) {}"
        );
        assert_eq!(decoded(vec![0x1f], LIMIT_U32).unwrap(), [0x1f]);
        assert_eq!(decoded(Vec::new(), LIMIT_U32).unwrap().len(), 0);
    }

    #[test]
    fn members_are_joined() {
        let mut two = gz(b"abc");
        two.extend(gz(b"def"));
        assert_eq!(decoded(two, LIMIT_U32).unwrap(), b"abcdef");
    }

    #[test]
    fn the_output_stops_one_byte_past_the_limit() {
        let big = gz(&[b'a'; 4096]);
        assert_eq!(decoded(big.clone(), 100).unwrap().len(), 101);
        assert_eq!(decoded(big, 4096).unwrap().len(), 4096);
        // A plain file is not cut: its length is checked by the reader of the text.
        assert_eq!(decoded(vec![b'a'; 300], 100).unwrap().len(), 300);
    }

    #[test]
    fn a_stream_gives_what_the_whole_decode_gives() {
        // Some blocks of text, so the blocks are used again.
        let text: Vec<u8> = (0..900_000_u32).flat_map(u32::to_le_bytes).collect();
        let mut two = gz(&text);
        two.extend(gz(b"tail"));
        for input in [two, text.clone(), vec![0x1f], Vec::new()] {
            let mut out = Vec::new();
            stream(input.as_slice(), &mut out).unwrap();
            assert_eq!(out, decoded(input, u64::MAX).unwrap());
        }
    }

    #[test]
    fn a_damaged_stream_is_told_apart_from_a_failed_write() {
        let good = gz(b"some text that is long enough to compress, some text that is long enough");
        let mut out = Vec::new();
        let cut = stream(&good[..good.len() - 6], &mut out);
        assert!(matches!(cut, Err(StreamError::Damaged(_))), "{cut:?}");
        let mut full = [0_u8; 4];
        let short = stream(good.as_slice(), &mut full.as_mut_slice());
        assert!(matches!(short, Err(StreamError::Io(_))), "{short:?}");
    }

    #[test]
    fn damage_is_an_error() {
        let good = gz(b"some text that is long enough to compress, some text that is long enough");
        assert!(
            decoded(good[..good.len() - 6].to_vec(), LIMIT_U32).is_err(),
            "truncated"
        );
        let mut bad_crc = good.clone();
        let n = bad_crc.len();
        bad_crc[n - 8] ^= 0xff;
        assert!(decoded(bad_crc, LIMIT_U32).is_err(), "checksum");
        assert!(
            decoded(vec![0x1f, 0x8b, 0xff, 0xff], LIMIT_U32).is_err(),
            "header"
        );
    }
}
