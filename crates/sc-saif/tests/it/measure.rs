//! Cost of the reader on a generated large backward SAIF. Ignored: run with
//! `cargo nextest run -p sc-saif --run-ignored only --no-capture measure` (or `cargo test -- --ignored --nocapture`).
//! `SC_SAIF_NETS` sets the number of nets (default 2 000 000).

#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::fmt::Write as _;
use std::time::Instant;

use sc_saif::read;

/// The kilobytes of a `/proc/self/status` field, or 0 where there is none.
fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        })
        .unwrap_or(0)
}

/// A backward file with `nets` nets, 1000 per instance, in a tree 4 levels deep.
fn generate(nets: usize) -> String {
    let mut s = String::with_capacity(nets * 90);
    s.push_str(
        "(SAIFILE (SAIFVERSION \"2.0\") (DIRECTION \"backward\") (DESIGN \"big\") (DATE \"d\") \
         (VENDOR \"v\") (PROGRAM_NAME \"p\") (PROGRAM_VERSION \"1\") (DIVIDER /) (TIMESCALE 1 ps) \
         (DURATION 1000000)\n(INSTANCE top\n",
    );
    let per = 1000;
    let instances = nets.div_ceil(per);
    let mut made = 0usize;
    for i in 0..instances {
        let _ = writeln!(s, "(INSTANCE u{i} (NET");
        for j in 0..per.min(nets - made) {
            let n = made + j;
            let _ = writeln!(
                s,
                "(n\\[{j}\\]_{n} (T0 {}) (T1 {}) (TX 0) (TC {}) (IG {}))",
                n % 997,
                1000 - n % 997,
                n % 313,
                n % 5
            );
        }
        made += per.min(nets - made);
        s.push_str("))\n");
    }
    s.push_str("))\n");
    s
}

#[test]
#[ignore = "measure: wall time and peak memory on a large generated file"]
fn measure_large_backward_file() {
    let nets: usize = std::env::var("SC_SAIF_NETS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000_000);
    let text = generate(nets);
    let before = status_kb("VmRSS:");
    let t = Instant::now();
    let (saif, notes) = read(text.as_bytes(), "big.saif").unwrap();
    let read_time = t.elapsed();
    let peak = status_kb("VmHWM:");
    let t = Instant::now();
    let mut entries = 0u64;
    let mut bytes = 0usize;
    saif.walk_entries(|e| {
        entries += 1;
        bytes += e.normalised.len();
    });
    let walk_time = t.elapsed();
    let t = Instant::now();
    let stats = saif.stats();
    let stats_time = t.elapsed();
    assert_eq!(entries, nets as u64);
    assert_eq!(stats.nets, nets as u64);
    println!(
        "nets {nets}: text {} MB; read {:.3} s ({:.1} MB/s, {:.0} ns/net); walk {:.3} s; stats {:.3} s; \
         RSS before read {} MB, peak {} MB, model about {} bytes/net; notes {}",
        text.len() / 1_000_000,
        read_time.as_secs_f64(),
        text.len() as f64 / 1e6 / read_time.as_secs_f64(),
        read_time.as_nanos() as f64 / nets as f64,
        walk_time.as_secs_f64(),
        stats_time.as_secs_f64(),
        before / 1000,
        peak / 1000,
        (peak.saturating_sub(before)) * 1000 / nets as u64,
        notes.len(),
    );
    let _ = bytes;
}
