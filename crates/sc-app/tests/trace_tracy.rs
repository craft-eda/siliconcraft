//! `--trace` in a build with the Tracy layer: `init_tracy` installs the global registry at
//! start and a later text layer must still work (issue 682).
//!
//! The subscriber is global, so this file is its own test binary with one test.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

use std::io::Write;
use std::sync::{Arc, Mutex};

/// A writer whose bytes the test can read (the trace pane of the terminal UI).
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn trace_works_after_init_tracy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.log");
    sc_app::trace::init_tracy();
    // A bad filter is APP0415, creates no file and does not use up the text layer.
    let e = sc_app::trace::init_subscriber(Some("a=nope"), Some(&path), false).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0415");
    assert!(!path.exists());
    let pane = Shared::default();
    sc_app::trace::init_subscriber_with(
        Some("tracetest=debug"),
        Some(&path),
        false,
        Some(Box::new(pane.clone())),
    )
    .unwrap();
    tracing::debug!(target: "tracetest", "seen {}", 9);
    tracing::debug!(target: "othertarget", "hidden");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("seen 9"), "{text}");
    assert!(!text.contains("hidden"), "{text}");
    let pane = String::from_utf8(pane.0.lock().unwrap().clone()).unwrap();
    assert!(
        pane.contains("seen 9") && !pane.contains("hidden"),
        "{pane}"
    );
    // A second text layer is refused and leaves its file alone.
    let other = dir.path().join("other.log");
    let e = sc_app::trace::init_subscriber(Some("debug"), Some(&other), false).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0416");
    assert!(!other.exists());
    // Without a trace filter the registry is kept.
    sc_app::trace::init_subscriber(None, None, false).unwrap();
}
