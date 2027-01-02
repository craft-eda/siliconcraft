//! An exchange above the size limit is refused by its size, before it is read: the runner
//! takes the size of the file first, so the job allocates far less than the file holds.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use craft_alloc_probe::Counting;
use craft_frontend::exchange::MAX_EXCHANGE_BYTES;
use craft_frontend::exchange::bundle::CompilationUnit;
use craft_frontend::exchange::bundle::SlangOptions;
use craft_frontend::rtl::{Rtl, RtlInput};
use craft_frontend::slang::elaborate;
use craft_kernel::Job;
use craft_worker::{Limits, WorkerEnv, Workers};

#[global_allocator]
static ALLOC: Counting = Counting::new();

const BIN: &str = env!("CARGO_BIN_EXE_sc-fake-slang");

fn workers(dir: &Path) -> Workers {
    let digest = blake3::hash(&std::fs::read(BIN).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.join("workers.json");
    let text = serde_json::json!({
        "format": 1,
        "workers": {"slang": {"path": BIN, "version": "fake", "blake3": digest}}
    })
    .to_string();
    std::fs::write(&manifest, text).unwrap();
    Workers::from_manifest(&manifest).unwrap()
}

/// One test function, so that no other thread allocates while the job is measured.
#[test]
fn oversized_exchange_is_rtl0107_without_reading_it() {
    let size = MAX_EXCHANGE_BYTES + 1;
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let rtl = Rtl::new(RtlInput {
        sources: vec![("a.sv".to_owned(), "module m; endmodule\n".to_owned())],
        headers: vec![("sc-fake/mode".to_owned(), format!("oversize {size}"))],
        include_dirs: Vec::new(),
        defines: Vec::new(),
        unit: CompilationUnit::Single,
    })
    .unwrap();
    let job = Job::default();
    let env = WorkerEnv {
        workers: &w,
        job: &job,
        scratch: &scratch,
        limits: Limits {
            hang_guard: Duration::from_secs(20),
        },
    };
    ALLOC.reset();
    let d = elaborate(&env, &rtl, &["m".to_owned()], &[], &SlangOptions::default()).unwrap_err();
    let largest = ALLOC.largest();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "RTL0107");
    assert_eq!(
        d[0].message,
        format!("exchange is {size} bytes, above the limit of {MAX_EXCHANGE_BYTES}")
    );
    // The job holds the bundle and the streams of a small worker, a few MiB at most.
    assert!(largest < 16 << 20, "largest allocation {largest}");
}
