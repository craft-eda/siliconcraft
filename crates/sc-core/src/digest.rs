//! Stable hashes: the same bytes on every run, build and host.
//!
//! `Digest` builds a 32-byte content digest from length-prefixed fields under a context string
//! (blake3 in key derivation mode, so two uses of the same bytes never meet). `StableHasher`
//! is a `std::hash::Hasher` over the same hash, for code that hashes values with `Hash`.

use std::hash::Hasher;

/// A builder of a 32-byte digest. Every field is written with its length, so `("ab", "c")` and
/// `("a", "bc")` differ.
pub struct Digest(blake3::Hasher);

impl Digest {
    /// Starts a digest under `context`, a fixed string that names the use (for example
    /// `"sc.bit.module"`). Different contexts give different digests for the same fields.
    #[must_use]
    pub fn new(context: &'static str) -> Digest {
        Digest(blake3::Hasher::new_derive_key(context))
    }

    /// Adds a byte string, as its length (u64, little endian) and then its bytes.
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.update(&(b.len() as u64).to_le_bytes());
        self.0.update(b);
        self
    }

    /// Adds a `u32`, little endian.
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.update(&v.to_le_bytes());
        self
    }

    /// Adds a `u64`, little endian.
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.update(&v.to_le_bytes());
        self
    }

    /// The digest of the fields added so far. The builder can go on after it.
    #[must_use]
    pub fn finish(&self) -> [u8; 32] {
        *self.0.finalize().as_bytes()
    }
}

/// The lower-case hex text of a digest.
#[must_use]
pub fn hex(d: &[u8; 32]) -> String {
    use std::fmt::Write;
    d.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// True for the text of a 32-byte digest: 64 lower-case hex digits.
#[must_use]
pub fn is_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The digest of its text of 64 lower-case hex digits; `None` for any other text.
#[must_use]
pub fn parse_hex(s: &str) -> Option<[u8; 32]> {
    if !is_hex(s) {
        return None;
    }
    let digit = |b: u8| {
        if b.is_ascii_digit() {
            b - b'0'
        } else {
            b - b'a' + 10
        }
    };
    let mut out = [0u8; 32];
    let (pairs, _) = s.as_bytes().as_chunks::<2>();
    for (o, [hi, lo]) in out.iter_mut().zip(pairs) {
        *o = (digit(*hi) << 4) | digit(*lo);
    }
    Some(out)
}

/// The blake3 hash and the size of a file, read in blocks of 1 MiB: the memory is one block,
/// whatever the size of the file.
///
/// # Errors
///
/// The error of the operating system when the file cannot be read.
pub fn blake3_file(path: &std::path::Path) -> std::io::Result<([u8; 32], u64)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let k = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((*h.finalize().as_bytes(), n))
}

/// The text of a blake3 digest as outputs and messages format it: `blake3:<hex>`.
#[must_use]
pub fn blake3_text(d: &[u8; 32]) -> String {
    format!("blake3:{}", hex(d))
}

/// The `blake3:<hex>` digest of `bytes`.
#[must_use]
pub fn blake3_bytes(bytes: &[u8]) -> String {
    blake3_text(blake3::hash(bytes).as_bytes())
}

/// A `Hasher` that gives the same `u64` on every run, build and host, unlike
/// `std::hash::DefaultHasher`, which is not promised stable across Rust versions.
///
/// It feeds the written bytes to blake3 and returns the first 8 bytes of the digest, little
/// endian. The `Hash` impls of std write lengths and integers in native byte order: the value
/// is the same on all little-endian hosts, which are the only hosts we build for.
pub struct StableHasher(blake3::Hasher);

impl StableHasher {
    /// A hasher with no input yet.
    #[must_use]
    pub fn new() -> StableHasher {
        StableHasher(blake3::Hasher::new())
    }
}

impl Default for StableHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher for StableHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let d = self.0.finalize();
        let mut b = [0u8; 8];
        b.copy_from_slice(&d.as_bytes()[..8]);
        u64::from_le_bytes(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip_and_refusals() {
        let d = blake3::hash(b"x");
        let text = hex(d.as_bytes());
        assert!(is_hex(&text));
        assert_eq!(parse_hex(&text), Some(*d.as_bytes()));
        assert_eq!(parse_hex(&text.to_uppercase()), None);
        assert_eq!(parse_hex(&text[1..]), None);
        assert_eq!(parse_hex(&format!("{}g", &text[1..])), None);
        let zeros = "0".repeat(64);
        assert_eq!(parse_hex(&zeros), Some([0; 32]));
        let mut ab = "ab".repeat(32);
        assert_eq!(parse_hex(&ab), Some([0xab; 32]));
        ab.push('0');
        assert!(!is_hex(&ab));
    }

    #[test]
    fn blake3_file_hashes_in_blocks() {
        let dir = std::env::temp_dir().join(format!("sc-core-digest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("f.bin");
        // Two blocks and a bit, so the loop runs more than once.
        let bytes: Vec<u8> = (0..(2 << 20) + 7).map(|i: u32| (i % 251) as u8).collect();
        std::fs::write(&p, &bytes).unwrap();
        let (h, n) = blake3_file(&p).unwrap();
        assert_eq!(n, bytes.len() as u64);
        assert_eq!(h, *blake3::hash(&bytes).as_bytes());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(blake3_file(&p).is_err());
    }
}
