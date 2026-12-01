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
