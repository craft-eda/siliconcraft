//! Gzip-compressed input files: a Liberty or LEF file that starts with the gzip magic bytes is
//! read as the text it holds, whatever its name.

use std::io::Read as _;

use flate2::read::MultiGzDecoder;

/// The first two bytes of a gzip member (RFC 1952).
const MAGIC: [u8; 2] = [0x1f, 0x8b];

/// The longest text a reader takes: spans are `u32` offsets (`sc_format::check_len`).
const LIMIT: u64 = 0xffff_ffff;

/// The bytes of an input file: the file itself, or, when it starts with the gzip magic, all
/// members of the stream decompressed. The output grows by what the stream really yields; no
/// size read from the file (the length trailer) is used. The output stops one byte past
/// [`LIMIT`], so a small file that expands without end cannot use up the memory: the reader of
/// the text then refuses it for its length (`IO0001`).
///
/// # Errors
///
/// The decoder's error for a damaged stream (bad header, checksum or length, bad data, or a
/// stream that ends early).
pub(crate) fn decoded(raw: Vec<u8>) -> Result<Vec<u8>, std::io::Error> {
    decoded_up_to(raw, LIMIT)
}

/// [`decoded`] with the limit given: at most `limit + 1` bytes of a gzip stream are kept.
fn decoded_up_to(raw: Vec<u8>, limit: u64) -> Result<Vec<u8>, std::io::Error> {
    if !raw.starts_with(&MAGIC) {
        return Ok(raw);
    }
    let mut out = Vec::new();
    MultiGzDecoder::new(raw.as_slice())
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    pub(crate) fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn plain_bytes_pass_through() {
        assert_eq!(
            decoded(b"library (x) {}".to_vec()).unwrap(),
            b"library (x) {}"
        );
        assert_eq!(decoded(vec![0x1f]).unwrap(), [0x1f]);
        assert_eq!(decoded(Vec::new()).unwrap().len(), 0);
    }

    #[test]
    fn members_are_joined() {
        let mut two = gz(b"abc");
        two.extend(gz(b"def"));
        assert_eq!(decoded(two).unwrap(), b"abcdef");
    }

    #[test]
    fn the_output_stops_one_byte_past_the_limit() {
        let big = gz(&[b'a'; 4096]);
        assert_eq!(decoded_up_to(big.clone(), 100).unwrap().len(), 101);
        assert_eq!(decoded_up_to(big.clone(), 4096).unwrap().len(), 4096);
        assert_eq!(decoded(big).unwrap().len(), 4096);
        // A plain file is not cut: its length is checked by the reader of the text.
        assert_eq!(decoded_up_to(vec![b'a'; 300], 100).unwrap().len(), 300);
    }

    #[test]
    fn damage_is_an_error() {
        let good = gz(b"some text that is long enough to compress, some text that is long enough");
        assert!(
            decoded(good[..good.len() - 6].to_vec()).is_err(),
            "truncated"
        );
        let mut bad_crc = good.clone();
        let n = bad_crc.len();
        bad_crc[n - 8] ^= 0xff;
        assert!(decoded(bad_crc).is_err(), "checksum");
        assert!(decoded(vec![0x1f, 0x8b, 0xff, 0xff]).is_err(), "header");
    }
}
