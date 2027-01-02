//! `siliconcraft lib build` on the sky130 high-density library (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::manual_assert_eq,
    reason = "test code; `assert_eq!` on library bytes would print megabytes"
)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use craft_cmd_base::BuildId;
use craft_db::library::format::decode;

/// A writer whose bytes the test can read afterwards.
#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buf {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// Runs `siliconcraft lib build` on sky130 into `out` and returns the printed result.
fn build(out: &Path, id: &BuildId) -> (serde_json::Value, String) {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let mut args: Vec<String> = vec![
        "siliconcraft".into(),
        "lib".into(),
        "build".into(),
        "--liberty".into(),
        dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")
            .display()
            .to_string(),
        "--tech-lef".into(),
        dir.join("sky130_fd_sc_hd__nom.tlef").display().to_string(),
        "--cell-lefs".into(),
    ];
    args.extend(cells);
    args.extend(["--out".into(), out.display().to_string()]);
    let (stdout, stderr) = (Buf::default(), Buf::default());
    let code = craft_cli::main_with(
        id.clone(),
        Ok(craft_worker::Workers::default()),
        args.into_iter().map(Into::into).collect(),
        Box::new(stdout.clone()),
        Box::new(stderr.clone()),
    );
    assert_eq!(code, 0, "{}", stderr.text());
    (serde_json::from_str(&stdout.text()).unwrap(), stderr.text())
}

#[test]
fn lib_build_sky130() {
    let id = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("hd.sclib");
    let (printed, stderr) = build(&out, &id);
    assert_eq!(printed["out"], out.display().to_string());
    let (lib, _, meta) = decode(&std::fs::read(&out).unwrap()).unwrap();
    let digest = format!(
        "blake3:{}",
        blake3::Hash::from_bytes(lib.digest().unwrap()).to_hex()
    );
    assert_eq!(printed["digest"], digest);
    assert_eq!(meta.tool_version, id.text);
    // The diagnostics of a successful build reach the events: the fit summary note.
    assert!(stderr.contains("LB0043"), "{stderr}");
    // The same inputs give the same file identity.
    let again = dir.path().join("again.sclib");
    assert_eq!(build(&again, &id).0["digest"], printed["digest"]);
    assert!(std::fs::read(&again).unwrap() == std::fs::read(&out).unwrap());
    // Another tool version gives another input hash and the same identity.
    let other = BuildId::from_parts("0.0.0", Some("fedcba9876543210"), false);
    let (second, _) = build(&dir.path().join("other.sclib"), &other);
    assert_ne!(second["input_hash"], printed["input_hash"]);
    assert_eq!(second["digest"], printed["digest"]);
}
