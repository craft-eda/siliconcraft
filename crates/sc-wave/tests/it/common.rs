//! Helpers of the tests.

use std::path::{Path, PathBuf};

use sc_wave::{Activity, BitActivity, Wave};

/// A file of `tests/data`.
pub fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

/// A file in the temp directory that is removed at the end of the test.
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str, contents: &[u8]) -> Self {
        let dir = std::env::temp_dir().join(format!("sc-wave-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(name);
        std::fs::write(&path, contents).expect("write temp file");
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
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
        xz_transitions: xz,
    }
}

/// The codes of the diagnostics, in order.
pub fn codes(ds: &[sc_api::diag::Diagnostic]) -> Vec<String> {
    ds.iter().map(|d| d.code().as_str().to_owned()).collect()
}
