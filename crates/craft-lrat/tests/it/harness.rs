//! Builds a suite of tests around a changed copy of `src/proved.rs` with `rustc` and runs it.
//! `craft-blast` uses this file too.

use std::process::{self, Command};
use std::{env, fs};

/// One test for each mutant: its name, the piece of text, which occurs once in the source, and what
/// stands in its place. `passes` and `SOURCE` are those of the module that uses it.
macro_rules! mutants {
    ($($name:ident: $from:literal => $to:literal;)*) => {
        $(
            #[test]
            fn $name() {
                assert_eq!(SOURCE.matches($from).count(), 1);
                assert!(!passes(stringify!($name), &SOURCE.replace($from, $to)));
            }
        )*
    };
}

/// Builds the files, `main.rs` with the modules `modules` of them, and runs it: whether every test of
/// `suite::ALL` passes.
pub(crate) fn passes(name: &str, modules: &[(&str, &str)]) -> bool {
    let dir = env::temp_dir().join(format!(
        "{}-{}-{name}",
        env!("CARGO_PKG_NAME"),
        process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let mut main = "#![allow(warnings)]\n".to_owned();
    for (module, text) in modules {
        main.extend(["mod ", *module, ";\n"]);
        fs::write(dir.join(format!("{module}.rs")), text).unwrap();
    }
    fs::write(dir.join("main.rs"), main + MAIN).unwrap();
    let out = dir.join("mutant");
    let built = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2024", "-Copt-level=1"])
        .args(["-Cdebug-assertions=on", "-o"])
        .arg(&out)
        .arg(dir.join("main.rs"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{name}: {text}");
    let code = Command::new(out).status().unwrap().code();
    fs::remove_dir_all(dir).unwrap();
    match code {
        Some(0) => true,
        Some(7) => false,
        other => panic!("{name}: exit {other:?}"),
    }
}

/// A test that fails or panics gives the exit code 7.
const MAIN: &str = "
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    for (_, test) in suite::ALL {
        if !matches!(std::panic::catch_unwind(test), Ok(Ok(()))) {
            std::process::exit(7);
        }
    }
}
";
