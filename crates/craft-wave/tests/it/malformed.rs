//! Files that are not valid: every one gives a diagnostic with a code and a message that names
//! the place, and none panics or allocates by a number of the file.

use craft_wave::{ActivityOptions, Wave};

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
    let e = Wave::open("/nonexistent/craft-wave/none.vcd").unwrap_err();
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
    let o = craft_wave::SampleOptions {
        clock: 0,
        edge: craft_wave::Edge::Rising,
        words: 1,
        begin: None,
        end: None,
        chunk_bits: 0,
        group_bytes: 0,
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
    let o = craft_wave::SampleOptions {
        clock: 0,
        edge: craft_wave::Edge::Rising,
        words: 1,
        begin: None,
        end: None,
        chunk_bits: 0,
        group_bytes: 0,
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

#[test]
fn aliases_count_toward_the_bit_limit_in_both_formats() {
    // 300 variables of 2^20 bits with one code: one signal, but a read gives their bits for
    // each of them: 2^28 bits is reached by the 257th.
    let mut text = String::from("$timescale 1 ps $end\n$scope module t $end\n");
    for i in 0..300 {
        text.push_str(&format!("$var wire 1048576 ! a{i} $end\n"));
    }
    text.push_str("$upscope $end\n$enddefinitions $end\n#0\n");
    fails(
        "aliases.vcd",
        text.as_bytes(),
        "WAV0141",
        "have more than 268435456 bits in all, aliases included",
    );
    // 256 of them are at the limit and are read.
    let ok = text.replacen("$var wire 1048576 ! a256 $end\n", "", 1);
    let ok: String = ok
        .lines()
        .filter(|l| {
            !l.starts_with("$var wire 1048576 ! a")
                || l[..]
                    .split_whitespace()
                    .nth(4)
                    .is_some_and(|n| n[1..].parse::<u32>().is_ok_and(|i| i < 256))
        })
        .map(|l| format!("{l}\n"))
        .collect();
    let f = Temp::new("aliases_ok.vcd", ok.as_bytes());
    assert_eq!(Wave::open(&f.0).unwrap().vars().len(), 256);
}

/// The peak resident memory of this process in kilobytes, or 0 where it is not known.
fn peak_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

#[test]
fn many_scopes_below_a_scope_with_a_long_name_cost_their_names_and_not_their_paths() {
    // A parent with a name of 900 KiB and 5000 children: a path of every child would be 1.8 MB
    // (the file and the normalised form), 9 GB in all. The scopes hold names and parents.
    let long = "n".repeat(900 << 10);
    let mut text = format!("$timescale 1 ps $end\n$scope module {long} $end\n");
    for _ in 0..5000 {
        text.push_str("$scope module c $end\n$upscope $end\n");
    }
    text.push_str("$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n1!\n#3\n");
    let f = Temp::new("wide.vcd", text.as_bytes());
    let before = peak_kb();
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&[0], &ActivityOptions::default()).unwrap();
    assert_eq!(a.bits[0].one, 3);
    let used = peak_kb().saturating_sub(before);
    assert!(used < 200_000, "{used} kB");
    // The path of a variable is built when it is asked for.
    assert_eq!(w.scope_file_path(0).len(), long.len());
    assert_eq!(w.scope_name(5000), Some("c"));
    assert_eq!(w.scope_name(5001), None);
}

#[test]
fn deeply_nested_scopes_with_long_names_cost_their_names_and_not_their_paths() {
    // 256 nested scopes of 100 KB names: the path of the deepest is 25 MB, and every scope
    // holding its path would be 6 GB in all.
    let name = "m".repeat(100 << 10);
    let mut text = String::from("$timescale 1 ps $end\n");
    for _ in 0..256 {
        text.push_str(&format!("$scope module {name} $end\n"));
    }
    text.push_str("$var wire 1 ! a $end\n");
    for _ in 0..256 {
        text.push_str("$upscope $end\n");
    }
    text.push_str("$enddefinitions $end\n#0\n1!\n#2\n");
    let f = Temp::new("deep.vcd", text.as_bytes());
    let before = peak_kb();
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(w.scope_file_path(0).len(), 256 * name.len() + 255);
    let used = peak_kb().saturating_sub(before);
    assert!(used < 300_000, "{used} kB");
}

#[test]
fn a_file_that_is_shortened_while_it_is_read_is_an_error_that_names_it() {
    let text = format!("{HEAD}#0\n1!\n#5\n0!\n#10\n1!\n#15\n");
    let f = Temp::new("shortened.vcd", text.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    // The file loses its last bytes after it was opened.
    let file = std::fs::OpenOptions::new().write(true).open(&f.0).unwrap();
    file.set_len(text.len() as u64 - 10).unwrap();
    let e = w
        .activity(&[0], &ActivityOptions::default())
        .expect_err("the file is shorter than its length at open");
    assert_eq!(e.code().as_str(), "WAV0101");
    assert!(
        e.message.contains("shorter than when it was opened"),
        "{}",
        e.message
    );
}

#[test]
fn the_scan_of_the_end_skips_a_start_inside_a_comment() {
    // More than 1 MiB of comment whose lines look like time stamps and values: a scan of the
    // tail that starts in it fails, and the end is the last stamp of the file, not a stamp of
    // the comment.
    let mut text = format!("{HEAD}#0\n1!\n#5\n0!\n$comment\n");
    for _ in 0..120_000 {
        text.push_str("#7\nnot a value\n");
    }
    text.push_str("$end\n#9\n1!\n");
    let f = Temp::new("tailcomment.vcd", text.as_bytes());
    assert!(text.len() > 1 << 20);
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(w.end_time(), Some(9));
    assert!(codes(w.diagnostics()).iter().all(|c| c != "WAV0119"));
}

#[test]
fn the_end_of_a_window_stop_gives_the_same_notes_at_any_thread_count() {
    // 200 time stamps, then 17 MiB of changes at the last one: no stamp in the last 16 MiB, so
    // the end of the trace is not known (WAV0119) and is the last stamp the read saw. A
    // window that ends at 20 stops at #21, whatever the ranges after it saw.
    let mut text = String::from(HEAD);
    for t in 0..200 {
        text.push_str(&format!("#{t}\n{}!\n", t % 2));
    }
    for _ in 0..(17 << 20) / 4 {
        text.push_str("1!\n0!\n");
    }
    let f = Temp::new("windowstop.vcd", text.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(w.end_time(), None);
    let o = ActivityOptions {
        end: Some(20),
        range_bytes: 200,
        ..ActivityOptions::default()
    };
    let one = at(1, || w.activity(&[0], &o)).unwrap();
    let msg = |a: &craft_wave::Activity| {
        a.diagnostics
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>()
    };
    assert!(
        msg(&one)
            .iter()
            .any(|m| m.contains("last time stamp at 21")),
        "{:?}",
        msg(&one)
    );
    for threads in [2, 8] {
        let many = at(threads, || w.activity(&[0], &o)).unwrap();
        assert_eq!(msg(&many), msg(&one), "threads {threads}");
        assert_eq!(many.bits, one.bits);
    }
}
