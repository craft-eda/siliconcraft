//! Measurement of the own checker on a certificate given by the environment (ignored).
//!
//! `SC_CERT_MODEL`, `SC_CERT_WITNESS`: the pair; `SC_CERT_THREADS` (default 1), `SC_CERT_CHUNK`
//! (default 64), `SC_CERT_STRUCTURAL` (`0` turns the shortcut off). Needs `SC_EQUIV_TOOLS`
//! (`nix develop .#synth`). Run one configuration per process, so the peak resident set
//! (`VmHWM`) is the one of that run:
//! `nix develop .#synth -c cargo nextest run -p sc-equiv-cert measure --run-ignored only --no-capture`.

use std::path::PathBuf;

use sc_equiv_cert::check::{Options, check_files};
use sc_equiv_cert::solver::ProcessSolver;

fn env_num(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn peak_rss_kib() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(0)
}

#[test]
#[ignore = "measurement; needs SC_CERT_MODEL, SC_CERT_WITNESS and SC_EQUIV_TOOLS"]
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn measure_own_checker() {
    let model = PathBuf::from(std::env::var("SC_CERT_MODEL").unwrap());
    let witness = PathBuf::from(std::env::var("SC_CERT_WITNESS").unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let solver = ProcessSolver::beside(&super::agree::check_script(), tmp.path().to_owned());
    let o = Options {
        threads: env_num("SC_CERT_THREADS", 1),
        chunk: env_num("SC_CERT_CHUNK", 64),
        structural: env_num("SC_CERT_STRUCTURAL", 1) != 0,
        cancel: None,
    };
    let t = std::time::Instant::now();
    let r = check_files(&model, &witness, &solver, &o);
    let wall = t.elapsed();
    let bytes =
        std::fs::metadata(&model).unwrap().len() + std::fs::metadata(&witness).unwrap().len();
    match r {
        Ok(r) => {
            let failed: Vec<&str> = r.failed_kinds().iter().map(|k| k.name()).collect();
            println!(
                "measure: verdict {} failed {failed:?} threads {} chunk {} wall {:.2} s peak_rss {} MiB files {} MiB held {} MiB stats {:?}",
                if r.accepted() { "accepted" } else { "rejected" },
                o.threads,
                o.chunk,
                wall.as_secs_f64(),
                peak_rss_kib() / 1024,
                bytes >> 20,
                r.stats.model_bytes >> 20,
                r.stats
            );
        }
        Err(e) => println!("measure: error {e} wall {:.2} s", wall.as_secs_f64()),
    }
}
