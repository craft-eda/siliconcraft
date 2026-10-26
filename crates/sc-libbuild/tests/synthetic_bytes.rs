//! The synthetic library of a generated ISPD-like design has fixed bytes.
//!
//! The design comes from a fixed-seed generator, so the `.sclib` bytes and the body digest are
//! the same on every run. The hashes pin them: a speed-up of the build must not change them.

#![allow(clippy::unwrap_used, reason = "tests")]

use sc_db::library::PinDirection;
use sc_libbuild::{
    SourceFile, SyntheticKind, SyntheticKnobs, SyntheticMaster, SyntheticPin, SyntheticSource,
    build_synthetic,
};

/// `SplitMix64`, so the design does not depend on a crate version.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 3000 cells: mostly small gates, some wide ones, and a few terminals.
fn design() -> SyntheticSource {
    let mut rng = Rng(144);
    let mut masters = Vec::new();
    for i in 0..3000_u32 {
        let kind = match i % 500 {
            0 => SyntheticKind::Terminal,
            1 => SyntheticKind::TerminalNi,
            _ => SyntheticKind::Movable,
        };
        let w = 2 * (1 + rng.below(20));
        let n_pins = if i % 97 == 0 {
            40 + rng.below(40)
        } else {
            1 + rng.below(6)
        };
        let pins = (0..n_pins)
            .map(|p| {
                let direction = match rng.below(8) {
                    0 => PinDirection::Output,
                    1 => PinDirection::Inout,
                    _ => PinDirection::Input,
                };
                let dx = i32::try_from(rng.below(w + 1)).unwrap() - i32::try_from(w / 2).unwrap();
                let dy = i32::try_from(rng.below(13)).unwrap() - 6;
                SyntheticPin {
                    name: format!("p{p}"),
                    offset: (f64::from(dx), f64::from(dy)),
                    direction,
                }
            })
            .collect();
        masters.push(SyntheticMaster {
            name: format!("o{i}"),
            size: (f64::from(u32::try_from(w).unwrap()), 12.0),
            kind,
            pins,
        });
    }
    SyntheticSource {
        name: "gen".to_owned(),
        site: (1.0, 12.0),
        masters,
    }
}

#[test]
fn generated_design_has_fixed_sclib_bytes() {
    let files = [SourceFile {
        path: "gen.nodes".to_owned(),
        bytes: b"generated".to_vec(),
    }];
    let b = build_synthetic(&design(), &files, &SyntheticKnobs::default(), "t").unwrap();
    assert_eq!(b.library.masters.len(), 3000);
    assert_eq!(b.digest, b.library.digest().unwrap());
    let bytes = blake3::hash(&b.bytes).to_hex().to_string();
    let digest = blake3::Hash::from(b.digest).to_hex().to_string();
    assert_eq!(
        (bytes.as_str(), digest.as_str(), b.bytes.len()),
        (
            "4a845c1e4d7660f2c40e9b0a8defc10044f8ced9d412f43d8c03628b52263716",
            "ef9828bd31749d89a2bcc658aac0edf41b5c07da2d80dc00d7806a1524c43f35",
            2_971_609
        )
    );
}
