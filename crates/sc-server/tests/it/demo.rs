//! Writes a demonstration checkpoint for the viewers: `SC_DEMO_OUT=<dir> [SC_DEMO_ROWS=600]
//! [SC_DEMO_WIDTH=60000] cargo nextest run -p sc-server --run-ignored only demo --no-capture`.

use std::path::PathBuf;

#[test]
#[ignore = "writes a file; needs SC_DEMO_OUT"]
fn demo_checkpoint() {
    let Ok(out) = std::env::var("SC_DEMO_OUT") else {
        return;
    };
    let num = |k: &str, d: i32| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    std::fs::create_dir_all(&out).unwrap();
    let path = sc_server::testing::write_demo_checkpoint(
        &PathBuf::from(out),
        num("SC_DEMO_ROWS", 600),
        num("SC_DEMO_WIDTH", 60_000),
    );
    println!("wrote {}", path.display());
}
