//! `array names` gives the same order in two processes (each with its own hash seed).

use std::process::Command;

use molt_forked::{CommandSet, InterpBuilder, StandardLibrary};

const OUT: &str = "SC_TCL_ARRAY_ORDER_OUT";

const SCRIPT: &str = "\
for {set i 0} {$i < 200} {incr i} {
    set a(k[expr {($i * 7919) % 200}]) $i
    set b(k[expr {($i * 7919) % 200}]) $i
}
unset b(k3)
set b(k3) again
list [array names a] [array names b] [array get b]
";

/// Writes the order of one process to the file `SC_TCL_ARRAY_ORDER_OUT`; run by the test
/// below in a child process.
#[test]
#[ignore = "run by array_names_has_the_same_order_in_two_processes"]
fn array_order_child() {
    let Ok(out) = std::env::var(OUT) else { return };
    let mut interp = InterpBuilder::new((), CommandSet::<()>::standard())
        .standard_library(StandardLibrary::Full)
        .build();
    let v = interp.eval(SCRIPT).unwrap();
    std::fs::write(out, v.as_str()).unwrap();
}

#[test]
fn array_names_has_the_same_order_in_two_processes() {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut texts = Vec::new();
    for n in 0..2 {
        let out = dir.path().join(format!("{n}.txt"));
        let st = Command::new(&exe)
            .args(["order::array_order_child", "--exact", "--ignored"])
            .env(OUT, &out)
            .status()
            .unwrap();
        assert!(st.success());
        texts.push(std::fs::read_to_string(&out).unwrap());
    }
    assert_eq!(texts[0], texts[1]);
    // The order is the order of creation (an  moves the last element into the hole).
    let names: Vec<String> = texts[0]
        .split('}')
        .next()
        .unwrap()
        .trim_start_matches('{')
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let want: Vec<String> = (0..200).map(|i| format!("k{}", (i * 7919) % 200)).collect();
    assert_eq!(names, want);
}
