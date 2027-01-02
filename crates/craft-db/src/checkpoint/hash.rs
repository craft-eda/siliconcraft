//! Checkpoint hashes: the root hash and the per-step input hash.

use std::fmt;

use super::format::SCHEMA_VERSION;

const ROOT_CONTEXT: &str = "siliconcraft checkpoint root v1";
const STEP_CONTEXT: &str = "siliconcraft checkpoint step v1";

/// A 256-bit blake3 digest.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Digest(pub [u8; 32]);

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// The text of a digest as the outputs and the messages give it: `blake3:<hex>`.
#[must_use]
pub fn blake3_text(d: [u8; 32]) -> String {
    craft_core::digest::blake3_text(&d)
}

/// The input hash of a checkpoint. It does not cover the tool version.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct CheckpointHash(pub Digest);

impl fmt::Display for CheckpointHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What the hash of a step covers.
#[derive(Copy, Clone, Debug)]
pub struct StepKey<'a> {
    /// The hash of the input checkpoint.
    pub input: CheckpointHash,
    /// The step's command name.
    pub command: &'a str,
    /// The step's path in the flow.
    pub step_path: &'a str,
    /// The caller's canonical encoding of the step's resolved semantic knobs.
    /// This crate does not read it.
    pub knobs: &'a [u8],
}

impl CheckpointHash {
    /// The hash of a root checkpoint, over the caller's encoding of its inputs.
    #[must_use]
    pub fn root(inputs: &[u8]) -> CheckpointHash {
        let mut h = blake3::Hasher::new_derive_key(ROOT_CONTEXT);
        h.update(inputs);
        CheckpointHash(Digest(*h.finalize().as_bytes()))
    }

    /// The hash of the checkpoint a step produces.
    ///
    /// It covers the input hash, the schema version, the command, the step path and the
    /// knobs. Each variable-length part has a `u64` length prefix, so moving a byte between
    /// parts changes the hash. The tool version is not hashed.
    #[must_use]
    pub fn step(key: &StepKey<'_>) -> CheckpointHash {
        let mut h = blake3::Hasher::new_derive_key(STEP_CONTEXT);
        h.update(&key.input.0.0);
        h.update(&SCHEMA_VERSION.to_le_bytes());
        for part in [key.command.as_bytes(), key.step_path.as_bytes(), key.knobs] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part);
        }
        CheckpointHash(Digest(*h.finalize().as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key<'a>(i: u8, c: &'a str, p: &'a str, k: &'a [u8]) -> StepKey<'a> {
        StepKey {
            input: CheckpointHash::root(&[i]),
            command: c,
            step_path: p,
            knobs: k,
        }
    }

    #[test]
    fn step_hash_is_deterministic_and_sensitive() {
        let base = CheckpointHash::step(&key(1, "cmd", "a/b", b"k"));
        assert_eq!(base, CheckpointHash::step(&key(1, "cmd", "a/b", b"k")));
        assert_ne!(base, CheckpointHash::step(&key(2, "cmd", "a/b", b"k")));
        assert_ne!(base, CheckpointHash::step(&key(1, "cmx", "a/b", b"k")));
        assert_ne!(base, CheckpointHash::step(&key(1, "cmd", "a/c", b"k")));
        assert_ne!(base, CheckpointHash::step(&key(1, "cmd", "a/b", b"j")));
        assert_ne!(
            CheckpointHash::step(&key(1, "cmdx", "y", b"")),
            CheckpointHash::step(&key(1, "cmd", "xy", b""))
        );
        assert_ne!(CheckpointHash::root(b"x"), CheckpointHash::root(b"y"));
    }

    #[test]
    fn root_hash_golden() {
        assert_eq!(CheckpointHash::root(b"").to_string(), GOLDEN);
    }

    const GOLDEN: &str = "5913c7346cbb8bac280221e0905f9cb96a398abc47d1b2a06e90b8a89ec6a76a";

    #[test]
    fn step_hash_golden() {
        let k = key(1, "cmd", "a/b", b"k");
        assert_eq!(CheckpointHash::step(&k).to_string(), STEP_GOLDEN);
    }

    const STEP_GOLDEN: &str = "31afcf816e57ca604c3e6abcc7577025f7f592c3d0a1a23031ed25b01ea87cad";

    #[test]
    fn digest_display_is_lower_hex() {
        let s = Digest([0xAB; 32]).to_string();
        assert_eq!(s.len(), 64);
        assert!(s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }
}
