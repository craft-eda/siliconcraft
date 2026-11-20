//! Files that are not valid: every one gives a diagnostic with a code and a message that names
//! the place, and none panics or allocates by a number of the file.

use sc_wave::{ActivityOptions, Wave};

use crate::common::{Temp, at, codes, data};

const HEAD: &str = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n\
                    $var wire 4 \" v [3:0] $end\n$upscope $end\n$enddefinitions $end\n";

/// Opens and reads everything. `Err` is the code, the message and the related messages of the
/// first failure, `Ok` the codes of the diagnostics of the read.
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

fn body(text: &str) -> Vec<u8> {
    format!("{HEAD}{text}").into_bytes()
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
    fails("empty", b"", "WAV0102", "is neither VCD");
    fails(
        "garbage",
        &[0xde, 0xad, 0xbe, 0xef, 0, 1, 2, 3, 255, 254],
        "WAV0102",
        "neither",
    );
    // Text that does not start with a `$` word is no VCD.
    fails("text", b"hello world\n", "WAV0102", "neither");
    // A file that starts as an FST (a header block) and has the rest zeroed is a header fault.
    let mut v = std::fs::read(data("sim.fst")).unwrap();
    for b in v.iter_mut().skip(60) {
        *b = 0;
    }
    fails(
        "fst_zero",
        &v,
        "WAV0103",
        "the block at byte 330 has the length 0, shorter than its own length field",
    );
}

#[test]
fn a_cut_header_is_wav0133_and_a_cut_fst_wav0103() {
    fails(
        "cut_var",
        b"$timescale 1 ps $end\n$scope module t $end\n$var wire 1 !",
        "WAV0133",
        "ends before the `$end` of `$var` (byte 42)",
    );
    fails(
        "header_only",
        b"$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n",
        "WAV0133",
        "ends before the `$end` of `$enddefinitions`",
    );
    let v = std::fs::read(data("sim.fst")).unwrap();
    fails(
        "fst_cut",
        &v[..400],
        "WAV0103",
        "the block at byte 330 has the length 217 and the file 400 bytes: the file is cut",
    );
}

#[test]
fn declaration_faults_have_their_codes_and_places() {
    let var = |v: &str| format!("$scope module t $end\n{v}\n$upscope $end\n$enddefinitions $end\n");
    fails(
        "var_few",
        var("$var wire 1 ! $end").as_bytes(),
        "WAV0126",
        "`$var` at byte 21",
    );
    fails(
        "var_many",
        var("$var wire 1 ! a [0] b $end").as_bytes(),
        "WAV0126",
        "has 6 fields",
    );
    fails(
        "var_size",
        var("$var wire x ! a $end").as_bytes(),
        "WAV0126",
        "size `x`",
    );
    fails(
        "var_zero",
        var("$var wire 0 ! a $end").as_bytes(),
        "WAV0126",
        "size 0",
    );
    fails(
        "var_index",
        var("$var wire 1 ! a [x] $end").as_bytes(),
        "WAV0126",
        "index `[x]`",
    );
    fails(
        "var_code",
        "$scope module t $end\n$var wire 1 \u{e9} a $end\n".as_bytes(),
        "WAV0126",
        "outside `!` to `~`",
    );
    fails(
        "var_type",
        var("$var logicc 1 ! a $end").as_bytes(),
        "WAV0127",
        "`logicc`",
    );
    fails(
        "scope_type",
        b"$scope what t $end\n",
        "WAV0128",
        "type `what`",
    );
    fails(
        "scope_fields",
        b"$scope module $end\n",
        "WAV0128",
        "has 1 fields",
    );
    fails("upscope", b"$upscope $end\n", "WAV0128", "no open scope");
    fails(
        "alias_width",
        var("$var wire 1 ! a $end\n$var wire 2 ! b $end").as_bytes(),
        "WAV0143",
        "code `!`",
    );
    fails(
        "alias_kind",
        var("$var wire 1 ! a $end\n$var real 1 ! b $end").as_bytes(),
        "WAV0143",
        "Real",
    );
}

#[test]
fn misplaced_words_are_wav0132() {
    fails(
        "text_in_header",
        b"$timescale 1 ps $end\nhello\n$enddefinitions $end\n",
        "WAV0132",
        "`hello` is text outside a command",
    );
    fails(
        "unknown_command",
        b"$frob 1 $end\n$enddefinitions $end\n",
        "WAV0132",
        "`$frob`",
    );
    fails(
        "end_alone",
        b"$end\n$enddefinitions $end\n",
        "WAV0132",
        "`$end` without a command",
    );
    fails(
        "dump_in_header",
        b"$dumpvars $end\n$enddefinitions $end\n",
        "WAV0132",
        "simulation command `$dumpvars` before",
    );
    fails(
        "decl_in_body",
        &body("#0\n$var wire 1 # b $end\n"),
        "WAV0132",
        "declaration `$var` after `$enddefinitions`",
    );
    fails("body_unknown", &body("#0\n$frob\n"), "WAV0132", "`$frob`");
    fails(
        "body_end",
        &body("#0\n$end\n"),
        "WAV0132",
        "`$end` without a command",
    );
}

#[test]
fn bad_time_stamps_are_wav0134() {
    for (name, stamp) in [
        ("t_word", "#abc"),
        ("t_real", "#1.5e3"),
        ("t_neg", "#-5"),
        ("t_empty", "#"),
        ("t_big", "#99999999999999999999999"),
    ] {
        fails(
            name,
            &body(&format!("{stamp}\n0!\n")),
            "WAV0134",
            &format!("`{stamp}`"),
        );
    }
}

#[test]
fn bad_values_are_wav0135_with_the_word_and_the_byte() {
    fails(
        "bad_value",
        &body("#0\nq!\n"),
        "WAV0135",
        "`q!` is no value change",
    );
    fails(
        "nul_bytes",
        &body("#0\n0!\n\0\0\0\n#4\n"),
        "WAV0135",
        "is no value change",
    );
    fails("nine_state", &body("#0\nh!\n"), "WAV0135", "`h!`");
    fails(
        "scalar_alone",
        &body("#0\n1\n"),
        "WAV0135",
        "has no identifier code",
    );
    fails(
        "vec_digit",
        &body("#0\nb01q0 \"\n"),
        "WAV0135",
        "digit that is not 0, 1, x, X, z or Z",
    );
    fails(
        "vec_empty",
        &body("#0\nb \"\n"),
        "WAV0135",
        "without digits",
    );
    fails(
        "real_for_bits",
        &body("#0\nr0.5 !\n"),
        "WAV0135",
        "another kind",
    );
    fails("vec_for_real", "$scope module t $end\n$var real 64 ! r $end\n$upscope $end\n$enddefinitions $end\n#0\nb01 !\n".as_bytes(), "WAV0135", "not one");
    // The byte is where the word starts.
    let (_, m) = outcome("named", &body("#0\nq!\n")).unwrap_err();
    assert!(
        m.contains("named") && m.contains(&format!("at byte {}", HEAD.len() + 3)),
        "{m}"
    );
}

#[test]
fn a_value_wider_than_its_variable_is_wav0136_and_a_shorter_one_is_extended() {
    fails(
        "width_mismatch",
        &body("#0\n0!\n#5\nb010101 \"\n"),
        "WAV0136",
        "the value has 6 digits, the variable 4 bits",
    );
    // A shorter value is extended on the left: 0 or 1 with 0, x with x, z with z.
    let f = Temp::new("ext", &body("#0\nb1 \"\n#5\nbx \"\n#6\nbz1 \"\n#8\n"));
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&[1], &ActivityOptions::default()).unwrap();
    // Bit 3 (the most significant): 0 until 5, x until 6, z from 6.
    assert_eq!((a.bits[3].zero, a.bits[3].x, a.bits[3].z), (5, 1, 2));
    // Bit 1 holds z in `bz1`.
    assert_eq!((a.bits[1].zero, a.bits[1].x, a.bits[1].z), (5, 1, 2));
}

#[test]
fn a_file_cut_inside_a_value_is_wav0124() {
    let c = outcome("cut_vec", &body("#0\n0!\n#5\nb01")).unwrap();
    assert!(c.contains(&"WAV0124".to_owned()), "{c:?}");
    // A scalar value at the end without a newline is complete.
    let c = outcome("last_scalar", &body("#0\n0!\n#5\n1!")).unwrap();
    assert!(!c.contains(&"WAV0124".to_owned()), "{c:?}");
    // A vector value with its identifier is complete.
    let c = outcome("last_vec", &body("#0\n0!\n#5\nb01 \"")).unwrap();
    assert!(!c.contains(&"WAV0124".to_owned()), "{c:?}");
}

#[test]
fn a_command_that_is_not_closed_in_the_body_is_wav0133() {
    fails(
        "open_comment",
        &body("#0\n$comment never closed\n"),
        "WAV0133",
        "`$comment`",
    );
    fails(
        "open_dump",
        &body("#0\n$dumpvars\n0!\n"),
        "WAV0133",
        "`$dumpvars`",
    );
}

#[test]
fn extended_vcd_is_wav0140() {
    fails(
        "ports",
        &body("#0\n$dumpports t $end\n"),
        "WAV0140",
        "`$dumpports`",
    );
    fails(
        "close",
        &body("#0\n$vcdclose 5 $end\n"),
        "WAV0140",
        "`$vcdclose`",
    );
    fails(
        "port_value",
        &body("#0\npU 0 6 !\n"),
        "WAV0140",
        "port value `pU`",
    );
    fails(
        "ports_in_header",
        b"$dumpportsoff $end\n$enddefinitions $end\n",
        "WAV0140",
        "extended VCD command `$dumpportsoff`",
    );
}

#[test]
fn time_stamps_that_go_back_are_wav0137() {
    fails(
        "back",
        &body("#10\n0!\n#5\n1!\n#20\n"),
        "WAV0137",
        "time stamp #5 comes after #10",
    );
    // Equal stamps are fine, and so is a stamp in a comment.
    let c = outcome(
        "equal",
        &body("#10\n0!\n#10\n1!\n$comment #3 goes back $end\n#20\n"),
    )
    .unwrap();
    assert!(!c.contains(&"WAV0137".to_owned()), "{c:?}");
    // Sampling gives the same error.
    let f = Temp::new("back2", &body("#10\n0!\n#5\n1!\n#4\n0!\n#20\n"));
    let w = Wave::open(&f.0).unwrap();
    let o = sc_wave::SampleOptions {
        clock: 0,
        edge: sc_wave::Edge::Rising,
        words: 1,
        begin: None,
        end: None,
        chunk_bits: 0,
    };
    let mut e = w.sample(&[1], &o, |_| {}).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0137");
    // Both faults are listed: the first with the second related.
    assert!(e.message.contains("#5 comes after #10"), "{}", e.message);
    let rel = e.take_related();
    assert_eq!(rel.len(), 1);
    assert!(
        rel[0].message.contains("#4 comes after #10"),
        "{}",
        rel[0].message
    );
}

#[test]
fn the_selection_of_a_bad_file_never_panics_in_sampling_either() {
    let f = Temp::new("sample_bad", &body("#0\n0!\n#5\nb010101 \"\n"));
    let w = Wave::open(&f.0).unwrap();
    let o = sc_wave::SampleOptions {
        clock: 0,
        edge: sc_wave::Edge::Rising,
        words: 1,
        begin: None,
        end: None,
        chunk_bits: 0,
    };
    let e = w.sample(&[1], &o, |_| {}).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0136");
}

#[test]
fn limits_give_wav0141_and_allocate_nothing() {
    // A declared size of 4 billion bits is a limit error at the header, not an allocation.
    fails(
        "huge_width",
        b"$scope module t $end\n$var wire 4000000000 ! a $end\n$upscope $end\n$enddefinitions $end\n",
        "WAV0141",
        "the limit is 1048576 bits",
    );
    fails(
        "huge_number",
        b"$scope module t $end\n$var wire 99999999999999999999999999 ! a $end\n",
        "WAV0141",
        "the limit is 1048576 bits",
    );
    // Scopes nest to 256.
    let mut deep = String::new();
    for i in 0..257 {
        deep.push_str(&format!("$scope module s{i} $end\n"));
    }
    fails(
        "deep",
        deep.as_bytes(),
        "WAV0141",
        "scopes nest deeper than 256",
    );
    let mut ok = String::new();
    for i in 0..256 {
        ok.push_str(&format!("$scope module s{i} $end\n"));
    }
    ok.push_str("$enddefinitions $end\n");
    assert!(Wave::open(&Temp::new("deep_ok", ok.as_bytes()).0).is_ok());
    // A word longer than the read window of 1 MiB.
    let mut long = body("#0\n").clone();
    long.extend(std::iter::repeat_n(b'0', (1 << 20) + 5));
    long.push(b'\n');
    fails(
        "long_word",
        &long,
        "WAV0141",
        "longer than the read window of 1048576 bytes",
    );
    // A width at the limit is read; a vector value wider than it is not asked for.
    let f = Temp::new(
        "wide",
        b"$scope module t $end\n$var wire 1048576 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\nb1 !\n#9\n",
    );
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&[0], &ActivityOptions::default()).unwrap();
    assert_eq!(a.bits.len(), 1 << 20);
    assert_eq!(a.bits[0].one, 9);
    assert_eq!(a.bits[1].zero, 9);
}

#[test]
fn the_error_list_stops_after_sixteen_with_wav0144() {
    let mut text = String::from("#0\n");
    for _ in 0..40 {
        text.push_str("q!\n");
    }
    let f = Temp::new("many", &body(&text));
    let w = Wave::open(&f.0).unwrap();
    let mut e = w.activity(&[0], &ActivityOptions::default()).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0135");
    let related = e.take_related();
    assert_eq!(related.len(), 16, "15 more and the stop note: {related:#?}");
    assert_eq!(related.last().unwrap().code().as_str(), "WAV0144");
    assert!(related.last().unwrap().message.contains("stops at 16"));
}

#[test]
fn undeclared_identifier_codes_are_counted_and_named_wav0138() {
    let f = Temp::new(
        "undeclared",
        &body("#0\n0!\n1?\nb01 ?\n0@@\nb1 ?\n#5\n1!\n#9\n"),
    );
    let w = Wave::open(&f.0).unwrap();
    // `?` is declared by nothing, `@@` neither; changes of the declared signal still count.
    for threads in [1, 3] {
        let a = at(threads, || {
            w.activity(
                &[0, 1],
                &ActivityOptions {
                    range_bytes: 4,
                    ..ActivityOptions::default()
                },
            )
        })
        .unwrap();
        let d = a
            .diagnostics
            .iter()
            .find(|d| d.code().as_str() == "WAV0138")
            .expect("WAV0138");
        assert!(
            d.message.contains("4 value changes") && d.message.contains("`?`, `@@`"),
            "{}",
            d.message
        );
        assert_eq!(a.bits[0].transitions, 1);
    }
}

#[test]
fn a_stamp_that_goes_back_is_found_when_the_ranges_split_it_from_the_stamp_before() {
    // The stamps are on different lines; with ranges of one byte each stamp starts a range, and
    // all ranges of one wave run together. The error is the one of the serial read.
    let f = Temp::new("back_ranges", &body("#10\n0!\n#20\n1!\n#15\n0!\n#30\n"));
    let w = Wave::open(&f.0).unwrap();
    for threads in [2, 3, 8] {
        let e = at(threads, || {
            w.activity(
                &[0],
                &ActivityOptions {
                    range_bytes: 1,
                    ..ActivityOptions::default()
                },
            )
        })
        .unwrap_err();
        assert_eq!(e.code().as_str(), "WAV0137", "threads {threads}");
        assert!(e.message.contains("#15 comes after #20"), "{}", e.message);
    }
}
