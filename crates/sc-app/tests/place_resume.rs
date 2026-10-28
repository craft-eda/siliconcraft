//! A placement flow run straight equals the same flow stopped after `place.global` and resumed.
#![allow(
    clippy::unwrap_used,
    clippy::manual_assert_eq,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_app::flow::Flow;
use sc_app::prepare::RunOptions;
use sc_app::run::{Invocation, execute};
use sc_app::session::RunReport;
use sc_app::{BuildId, Registry};

fn build() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false)
}

fn opts() -> RunOptions {
    RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build(),
        workers: sc_worker::Workers::default(),
    }
}

/// Reads the tiny Bookshelf design, places it globally, legalises and checks it.
fn flow(sclib: &Path) -> String {
    let f = |ext: &str| {
        sc_io::testdata::bookshelf_tiny()
            .join(format!("tiny.{ext}"))
            .display()
            .to_string()
    };
    format!(
        r#"
[[step]]
path = "read"
command = "io.read_bookshelf"
params = {{ nodes = "{}", nets = "{}", pl = "{}", scl = "{}", wts = "{}", sclib = "{}" }}

[[step]]
path = "global"
command = "place.global"
params = {{ init = "center" }}

[[step]]
path = "legalize"
command = "place.legalize"
params = {{ scope = "all" }}

[[step]]
path = "check"
command = "place.check"
params = {{ require = "legal" }}
"#,
        f("nodes"),
        f("nets"),
        f("pl"),
        f("scl"),
        f("wts"),
        sclib.display()
    )
}

fn go(
    reg: &Arc<Registry>,
    text: &str,
    run_dir: PathBuf,
    input: Option<PathBuf>,
    change: impl FnOnce(&mut RunOptions),
) -> RunReport {
    let mut o = opts();
    change(&mut o);
    let r = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(text, "flow.toml", reg).unwrap(),
            opts: o,
            run_dir: Some(run_dir),
            input_run: input,
            sarif: None,
            terminal: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    assert!(r.ok, "{r:?}");
    r
}

fn checkpoint(run: &Path, step: &str) -> Vec<u8> {
    std::fs::read(run.join("checkpoints").join(format!("{step}.sckpt"))).unwrap()
}

#[test]
fn resume_equals_continuous() {
    let reg = Arc::new(Registry::standard(&build()).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let text = flow(&dir.path().join("tiny.sclib"));
    let (a, b, c) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("c"),
    );
    let straight = go(&reg, &text, a.clone(), None, |_| {});
    assert_eq!(straight.steps.len(), 4);
    let first = go(&reg, &text, b.clone(), None, |o| {
        o.to = Some("global".into());
    });
    let ran: Vec<&str> = first.steps.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(ran, ["read", "global"]);
    let rest = go(&reg, &text, c.clone(), Some(b.clone()), |o| {
        o.from = Some("legalize".into());
    });
    let ran: Vec<&str> = rest.steps.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(ran, ["legalize", "check"]);
    // The global placement and everything after it are the same bytes.
    assert!(checkpoint(&a, "global") == checkpoint(&b, "global"));
    assert!(checkpoint(&a, "legalize") == checkpoint(&c, "legalize"));
    // A run resumed into `place.global` itself, from the read step of run b, places the same.
    let d = dir.path().join("d");
    let again = go(&reg, &text, d.clone(), Some(b.clone()), |o| {
        o.from = Some("global".into());
    });
    let ran: Vec<&str> = again.steps.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(ran, ["global", "legalize", "check"]);
    assert!(checkpoint(&a, "global") == checkpoint(&d, "global"));
    assert!(checkpoint(&a, "legalize") == checkpoint(&d, "legalize"));
    // And the global placement moved the cells: its checkpoint differs from the read one.
    assert!(checkpoint(&a, "global") != checkpoint(&a, "read"));
}
