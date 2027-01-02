//! Helpers of the tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use craft_wave::{Activity, BitActivity, SampleBlock, Wave};

/// A file of `tests/data`.
pub fn data(name: &str) -> PathBuf {
    // Read at run time: a test binary cloned from another worktree has the folder of that
    // worktree compiled in.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    Path::new(&manifest).join("tests/data").join(name)
}

/// Runs `f` in a pool of `threads` threads: the reads use the pool they run in.
pub fn at<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> R {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("thread pool")
        .install(f)
}

/// A file in a folder of its own in the temp directory, removed with it at the end of the test.
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str, contents: &[u8]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sc-wave-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(name);
        std::fs::write(&path, contents).expect("write temp file");
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// The index of the variable with the file name `name`.
pub fn var(w: &Wave, name: &str) -> usize {
    (0..w.vars().len())
        .find(|&v| w.full_file_name(v) == name)
        .unwrap_or_else(|| panic!("no variable {name}"))
}

/// The bits of the variable `name` in `a`.
pub fn bits<'a>(a: &'a Activity, w: &Wave, name: &str) -> &'a [BitActivity] {
    let v = var(w, name);
    let span = a
        .vars
        .iter()
        .find(|s| s.var == v)
        .expect("variable not in result");
    a.of(span)
}

/// A bit activity from its parts: zero, one, x, z, unset, transitions, xz transitions.
pub fn act(z: u64, o: u64, x: u64, zz: u64, u: u64, tr: u64, xz: u64) -> BitActivity {
    BitActivity {
        zero: z,
        one: o,
        x,
        z: zz,
        unset: u,
        transitions: tr,
        excursions: 0,
        xz_transitions: xz,
    }
}

/// Like [`act`], with the excursions.
pub fn act_ig(z: u64, o: u64, x: u64, zz: u64, u: u64, tr: u64, ig: u64, xz: u64) -> BitActivity {
    BitActivity {
        excursions: ig,
        ..act(z, o, x, zz, u, tr, xz)
    }
}

/// The codes of the diagnostics, in order.
pub fn codes(ds: &[craft_api::diag::Diagnostic]) -> Vec<String> {
    ds.iter().map(|d| d.code().as_str().to_owned()).collect()
}

/// The cycles of the blocks: for every cycle the (value, unknown) of every bit.
pub fn decode(blocks: &[SampleBlock], bits: usize) -> Vec<Vec<(bool, bool)>> {
    let mut by_chunk: std::collections::BTreeMap<usize, Vec<&SampleBlock>> =
        std::collections::BTreeMap::default();
    for b in blocks {
        by_chunk.entry(b.first_bit).or_default().push(b);
    }
    let mut cycles: Vec<Vec<(bool, bool)>> = Vec::new();
    for (first, list) in by_chunk {
        let mut cycle = 0usize;
        for b in list {
            assert_eq!(
                b.first_cycle as usize, cycle,
                "blocks of a chunk are in order"
            );
            for c in 0..b.cycles {
                if cycles.len() <= cycle {
                    cycles.push(vec![(false, false); bits]);
                }
                for k in 0..b.bits {
                    let at = k * b.words + c / 64;
                    cycles[cycle][first + k] = (
                        (b.value[at] >> (c % 64)) & 1 == 1,
                        (b.unknown[at] >> (c % 64)) & 1 == 1,
                    );
                }
                cycle += 1;
            }
        }
    }
    cycles
}
