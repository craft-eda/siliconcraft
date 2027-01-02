//! The digest builder and the stable hasher.

use std::hash::{Hash, Hasher};

use craft_core::digest::{Digest, StableHasher, hex};

#[test]
fn fields_are_length_prefixed() {
    let a = Digest::new("sc.test").bytes(b"ab").bytes(b"c").finish();
    let b = Digest::new("sc.test").bytes(b"a").bytes(b"bc").finish();
    assert_ne!(a, b);
}

#[test]
fn contexts_separate() {
    let a = Digest::new("sc.test.one").u32(7).u64(9).finish();
    let b = Digest::new("sc.test.two").u32(7).u64(9).finish();
    assert_ne!(a, b);
}

#[test]
fn golden_digest() {
    let d = Digest::new("sc.test.golden")
        .bytes(b"module")
        .u32(3)
        .u64(1 << 40)
        .finish();
    assert_eq!(
        hex(&d),
        "a04ac8bf11281d1ce194196da7caf7e65fab0f3806b76cfa437c5c69449604ac"
    );
}

#[test]
fn stable_hasher_is_stable() {
    let mut h = StableHasher::new();
    (7u32, "net").hash(&mut h);
    assert_eq!(h.finish(), 12_490_962_840_857_529_590);
}
