//! Files that are not valid: every one gives a diagnostic with a code, and none panics.

use sc_wave::{ActivityOptions, Wave};

use crate::common::{Temp, codes, data};

const HEAD: &str = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n\
                    $var wire 4 \" v [3:0] $end\n$upscope $end\n$enddefinitions $end\n";

/// Opens and reads everything. `Err` is the code and the message of the first failure, `Ok`
/// the codes of the diagnostics of the read.
fn outcome(name: &str, bytes: &[u8]) -> Result<Vec<String>, (String, String)> {
    let f = Temp::new(name, bytes);
    let w = Wave::open(&f.0).map_err(|d| (d.code().as_str().to_owned(), d.message))?;
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let a = w
        .activity(&all, &ActivityOptions::default())
        .map_err(|d| (d.code().as_str().to_owned(), d.message))?;
    let mut c = codes(w.diagnostics());
    c.extend(codes(&a.diagnostics));
    Ok(c)
}

fn fails(name: &str, bytes: &[u8], code: &str, text: &str) {
    match outcome(name, bytes) {
        Err((c, m)) => {
            assert_eq!(c, code, "{name}: {m}");
            assert!(m.contains(text), "{name}: `{m}` lacks `{text}`");
        }
        Ok(c) => panic!("{name}: expected {code}, got {c:?}"),
    }
}

#[test]
fn a_missing_file_or_a_directory_is_wav0101() {
    let e = Wave::open("/nonexistent/sc-wave/none.vcd").unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0101");
    assert!(e.message.contains("none.vcd"));
    let e = Wave::open(std::env::temp_dir()).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0101");
}

#[test]
fn other_formats_are_wav0102() {
    fails("empty", b"", "WAV0102", "neither VCD nor FST");
    fails(
        "garbage",
        &[0xde, 0xad, 0xbe, 0xef, 0, 1, 2, 3, 255, 254],
        "WAV0102",
        "neither",
    );
    // A FST with its first block destroyed is not a FST any more.
    let mut v = std::fs::read(data("sim.fst")).unwrap();
    for b in v.iter_mut().skip(60) {
        *b = 0;
    }
    fails("fst_zero", &v, "WAV0102", "neither");
}

#[test]
fn a_cut_header_is_wav0103() {
    fails(
        "cut_var",
        b"$timescale 1 ps $end\n$scope module t $end\n$var wire 1 !",
        "WAV0103",
        "I/O",
    );
    fails(
        "header_only",
        b"$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n",
        "WAV0103",
        "I/O",
    );
    let v = std::fs::read(data("sim.fst")).unwrap();
    fails("fst_cut", &v[..400], "WAV0103", "I/O");
}

#[test]
fn bad_values_are_wav0104_with_the_reason_and_the_signals() {
    fails(
        "bad_value",
        format!("{HEAD}#0\nq!\n").as_bytes(),
        "WAV0104",
        "unexpected token in VCD body: q!",
    );
    fails(
        "cut_vec_id",
        format!("{HEAD}#0\n0!\n#5\nb01 ").as_bytes(),
        "WAV0104",
        "expected an id",
    );
    fails(
        "bad_time",
        format!("{HEAD}#abc\n0!\n").as_bytes(),
        "WAV0104",
        "failed to parse an integer",
    );
    fails(
        "nul_bytes",
        format!("{HEAD}#0\n0!\n\0\0\0\n#4\n").as_bytes(),
        "WAV0104",
        "unexpected token",
    );
    // The message names the file and the first signal of the pass.
    let (_, m) = outcome("named", format!("{HEAD}#0\nq!\n").as_bytes()).unwrap_err();
    assert!(m.contains("named") && m.contains("t.a"), "{m}");
}

#[test]
fn a_failure_of_the_reader_library_is_wav0105_not_a_panic() {
    // A vector of another width than its declaration makes the library panic.
    fails(
        "width_mismatch",
        format!("{HEAD}#0\n0!\n#5\nb010101 \"\n").as_bytes(),
        "WAV0105",
        "Failed to parse four state value",
    );
}

#[test]
fn a_file_cut_inside_a_value_is_wav0124() {
    let c = outcome("cut_vec", format!("{HEAD}#0\n0!\n#5\nb01").as_bytes()).unwrap();
    assert!(c.contains(&"WAV0124".to_owned()), "{c:?}");
    // A scalar value at the end without a newline is complete.
    let c = outcome("last_scalar", format!("{HEAD}#0\n0!\n#5\n1!").as_bytes()).unwrap();
    assert!(!c.contains(&"WAV0124".to_owned()), "{c:?}");
    // A vector value with its identifier is complete.
    let c = outcome("last_vec", format!("{HEAD}#0\n0!\n#5\nb01 \"").as_bytes()).unwrap();
    assert!(!c.contains(&"WAV0124".to_owned()), "{c:?}");
}

#[test]
fn the_selection_of_a_bad_file_never_panics_in_sampling_either() {
    let f = Temp::new(
        "sample_bad",
        format!("{HEAD}#0\n0!\n#5\nb010101 \"\n").as_bytes(),
    );
    let w = Wave::open(&f.0).unwrap();
    let o = sc_wave::SampleOptions {
        clock: 0,
        edge: sc_wave::Edge::Rising,
        words: 1,
        begin: None,
        end: None,
    };
    let e = w.sample(&[1], &o, |_| {}).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0105");
}

#[test]
fn time_stamps_that_go_back_are_wav0125() {
    let c = outcome("back", format!("{HEAD}#10\n0!\n#5\n1!\n#20\n").as_bytes()).unwrap();
    assert!(c.contains(&"WAV0125".to_owned()), "{c:?}");
    let f = Temp::new(
        "back2",
        format!("{HEAD}#10\n0!\n#5\n1!\n#4\n0!\n#20\n").as_bytes(),
    );
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&[0], &ActivityOptions::default()).unwrap();
    let d = a
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "WAV0125")
        .unwrap();
    assert!(
        d.message.contains("2 time stamps") && d.message.contains("#5 after #10"),
        "{}",
        d.message
    );
    // Equal stamps are fine, and so is a stamp in a comment.
    let c = outcome(
        "equal",
        format!("{HEAD}#10\n0!\n#10\n1!\n$comment #3 goes back $end\n#20\n").as_bytes(),
    )
    .unwrap();
    assert!(!c.contains(&"WAV0125".to_owned()), "{c:?}");
    // The sampling reports it too.
    let o = sc_wave::SampleOptions {
        clock: 0,
        edge: sc_wave::Edge::Rising,
        words: 1,
        begin: None,
        end: None,
    };
    let r = w.sample(&[1], &o, |_| {}).unwrap();
    assert!(r.diagnostics.iter().any(|d| d.code().as_str() == "WAV0125"));
}
