//! The definitions of the module `activity` on small files worked out by hand: toggles across
//! X and Z, excursions, the rule for changes at the begin and the end of the window, dumps that
//! stop, identifier codes that look like time stamps, and split bits.

use craft_wave::{ActivityOptions, Wave};

use crate::common::{Temp, act, act_ig, at, bits, codes};

/// A VCD with the one bit variables `vars` (`name`, one character code) and `body`.
fn file(vars: &[(&str, &str)], body: &str) -> String {
    let mut s = String::from("$timescale 1 ps $end\n$scope module t $end\n");
    for (n, c) in vars {
        s.push_str(&format!("$var wire 1 {c} {n} $end\n"));
    }
    s.push_str("$upscope $end\n$enddefinitions $end\n");
    s.push_str(body);
    s
}

fn open(name: &str, text: &str) -> (Temp, Wave) {
    let f = Temp::new(name, text.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    (f, w)
}

fn all(w: &Wave) -> Vec<usize> {
    (0..w.vars().len()).collect()
}

fn opts(begin: Option<u64>, end: Option<u64>) -> ActivityOptions {
    ActivityOptions {
        begin,
        end,
        ..ActivityOptions::default()
    }
}

/// Reads with the window and with every cut of the body into ranges, which must agree.
fn read(w: &Wave, o: &ActivityOptions) -> craft_wave::Activity {
    let base = w.activity(&all(w), o).unwrap();
    for range_bytes in [1usize, 3, 10, 25, 40, 60, 90, 150] {
        for threads in [2, 5] {
            let a = at(threads, || {
                w.activity(&all(w), &ActivityOptions { range_bytes, ..*o })
            })
            .unwrap();
            assert_eq!(a.bits, base.bits, "range {range_bytes} threads {threads}");
            assert_eq!(codes(&a.diagnostics), codes(&base.diagnostics));
        }
    }
    base
}

const TOGGLES: &[(&str, &str)] = &[
    ("a", "a"),
    ("b", "b"),
    ("c", "c"),
    ("d", "d"),
    ("e", "e"),
    ("f", "f"),
];

fn toggle_body() -> &'static str {
    // a: 0 x 1       b: 0 x 0       c: 0 x z 1      d: x 1       e: 1 z x 1 0     f: 0 1 0
    "#0\n0a\n0b\n0c\nxd\n1e\n0f\n#2\nxa\nxb\nxc\n#3\nzc\nze\n#4\n1a\n0b\n1c\n1d\nxe\n#5\n1f\n#6\n1e\n#7\n0e\n0f\n#10\n"
}

#[test]
fn a_change_between_known_values_across_x_or_z_is_one_toggle() {
    let (_f, w) = open("toggles.vcd", &file(TOGGLES, toggle_body()));
    let a = read(&w, &opts(None, None));
    // 0 x 1: one toggle, two changes with X.
    assert_eq!(bits(&a, &w, "t.a"), [act_ig(2, 6, 2, 0, 0, 1, 0, 2)]);
    // 0 x 0: no toggle, one excursion.
    assert_eq!(bits(&a, &w, "t.b"), [act_ig(2 + 6, 0, 2, 0, 0, 0, 1, 2)]);
    // 0 x z 1: one toggle, three changes with X or Z.
    assert_eq!(bits(&a, &w, "t.c"), [act_ig(2, 6, 1, 1, 0, 1, 0, 3)]);
    // x 1: nothing was known before the X, so no toggle and no excursion.
    assert_eq!(bits(&a, &w, "t.d"), [act_ig(0, 6, 4, 0, 0, 0, 0, 1)]);
    // 1 z x 1 0: 1->z->x->1 is an excursion (back to 1), then 1->0 is a toggle.
    assert_eq!(bits(&a, &w, "t.e"), [act_ig(3, 4, 2, 1, 0, 1, 1, 3)]);
    // 0 1 0: two plain toggles, no X.
    assert_eq!(bits(&a, &w, "t.f"), [act_ig(8, 2, 0, 0, 0, 2, 0, 0)]);
}

#[test]
fn a_toggle_that_began_before_the_window_counts_where_it_ends() {
    let (_f, w) = open("begin_in_x.vcd", &file(TOGGLES, toggle_body()));
    // The window begins at 3: a is X (it was 0), b is X (it was 0), c is Z, e is Z (it was 1).
    let a = read(&w, &opts(Some(3), None));
    assert_eq!(bits(&a, &w, "t.a"), [act_ig(0, 6, 1, 0, 0, 1, 0, 1)]);
    assert_eq!(bits(&a, &w, "t.b"), [act_ig(6, 0, 1, 0, 0, 0, 1, 1)]);
    assert_eq!(bits(&a, &w, "t.c"), [act_ig(0, 6, 0, 1, 0, 1, 0, 1)]);
    // d was X at 3 and has no known value before, so its change to 1 is no toggle.
    assert_eq!(bits(&a, &w, "t.d")[0].transitions, 0);
}

#[test]
fn changes_at_the_begin_and_the_end_of_the_window() {
    let (_f, w) = open(
        "edges.vcd",
        &file(&[("c", "c")], "#0\n0c\n#5\n1c\n#10\n0c\n#15\n"),
    );
    // [5, 10]: the change at 5 is the value at the begin (no toggle, no time before it); the
    // change at 10 is inside the window and a toggle with no time after it.
    let a = read(&w, &opts(Some(5), Some(10)));
    assert_eq!(bits(&a, &w, "t.c"), [act(0, 5, 0, 0, 0, 1, 0)]);
    // [0, 5]: the change at 5 counts.
    let a = read(&w, &opts(Some(0), Some(5)));
    assert_eq!(bits(&a, &w, "t.c"), [act(5, 0, 0, 0, 0, 1, 0)]);
    // [5, 5]: an empty window holds the value at 5 and counts nothing.
    let a = read(&w, &opts(Some(5), Some(5)));
    assert_eq!(bits(&a, &w, "t.c"), [act(0, 0, 0, 0, 0, 0, 0)]);
    // [4, 6]: 0 until 5, 1 after, one toggle.
    let a = read(&w, &opts(Some(4), Some(6)));
    assert_eq!(bits(&a, &w, "t.c"), [act(1, 1, 0, 0, 0, 1, 0)]);
}

#[test]
fn the_window_end_holds_when_the_end_of_the_file_is_not_known() {
    // The last time stamp is more than 16 MiB before the end of the file, so the end of the
    // trace is not known (WAV0119). Changes after the window end must not count.
    let mut text = file(&[("c", "c")], "#0\n0c\n#5\n1c\n#9\n0c\n");
    while text.len() < (17 << 20) {
        text.push_str("0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n0c\n");
    }
    let (_f, w) = open("no_end.vcd", &text);
    assert_eq!(w.end_time(), None);
    assert!(codes(w.diagnostics()).contains(&"WAV0119".to_owned()));
    for threads in [1, 4] {
        let a = at(threads, || w.activity(&all(&w), &opts(Some(0), Some(7)))).unwrap();
        assert_eq!(a.end, 7);
        // 0 until 5, 1 until 7: the change at 9 and the rest are dropped.
        assert_eq!(bits(&a, &w, "t.c"), [act(5, 2, 0, 0, 0, 1, 0)]);
    }
}

#[test]
fn dump_off_periods_are_unset_time_with_a_note() {
    let (_f, w) = open(
        "dumpoff.vcd",
        &file(
            &[("c", "c")],
            "#0\n$dumpvars\n1c\n$end\n#5\n$dumpoff\nxc\n$end\n#8\n$dumpon\n1c\n$end\n#12\n",
        ),
    );
    let a = read(&w, &opts(None, None));
    // 1 until 5, off for 3 ticks (the X of the command is not read), 1 until 12: no X time, no
    // change to or from X, no toggle.
    assert_eq!(bits(&a, &w, "t.c"), [act_ig(0, 9, 0, 0, 3, 0, 0, 0)]);
    let note = a
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "WAV0139")
        .expect("WAV0139");
    assert!(
        note.message
            .contains("1 periods of 3 ticks in the window have the dump off"),
        "{}",
        note.message
    );
    // The window cuts the period.
    let a = read(&w, &opts(Some(6), Some(12)));
    assert_eq!(bits(&a, &w, "t.c"), [act_ig(0, 4, 0, 0, 2, 0, 0, 0)]);
    let note = a
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "WAV0139")
        .expect("WAV0139");
    assert!(
        note.message.contains("1 periods of 2 ticks"),
        "{}",
        note.message
    );
    // A window that holds none has no note.
    let a = read(&w, &opts(Some(8), Some(12)));
    assert!(!codes(&a.diagnostics).contains(&"WAV0139".to_owned()));
    // A `$dumpoff` that is not closed lasts to the end of the window.
    let (_f2, w2) = open(
        "dumpoff_open.vcd",
        &file(&[("c", "c")], "#0\n1c\n#5\n$dumpoff\nxc\n$end\n#9\n"),
    );
    let a = read(&w2, &opts(None, None));
    assert_eq!(bits(&a, &w2, "t.c"), [act(0, 5, 0, 0, 4, 0, 0)]);
    assert!(
        a.diagnostics
            .iter()
            .any(|d| d.message.contains("1 periods of 4 ticks")),
        "{:?}",
        a.diagnostics
    );
}

#[test]
fn a_value_that_ends_a_dump_off_is_no_toggle_and_no_excursion() {
    // 1, off, 0: the change happened while nothing was dumped, so it is no toggle. 0, X, off,
    // 0 is no excursion of the X: the X is before the off. A dump off forgets the known value:
    // 1, off, X, 0 is no toggle (f), 1, off, 1, X, 1 is an excursion of the value after the off
    // (e).
    let (_f, w) = open(
        "dumpoff_toggle.vcd",
        &file(
            &[("a", "a"), ("b", "b"), ("e", "e"), ("f", "f")],
            "#0\n1a\n0b\n1e\n1f\n#4\nxb\n#5\n$dumpoff\nxa\nxb\nxe\nxf\n$end\n#8\n$dumpon\n0a\n0b\n1e\nxf\n$end\n#9\n0f\n#10\nxe\n#11\n1e\n#12\n",
        ),
    );
    let a = read(&w, &opts(None, None));
    // a: 1 until 5, unset to 8, 0 until 12; no toggle.
    assert_eq!(bits(&a, &w, "t.a"), [act(4, 5, 0, 0, 3, 0, 0)]);
    // b: 0 until 4, X until 5, off until 8, 0 until 12: the change to X counts, nothing else.
    assert_eq!(bits(&a, &w, "t.b"), [act(4 + 4, 0, 1, 0, 3, 0, 1)]);
    // e: 1 until 5, off, 1 from 8 to 10, X to 11, 1 to 12: the X is an excursion.
    assert_eq!(
        bits(&a, &w, "t.e"),
        [act_ig(0, 5 + 2 + 1, 1, 0, 3, 0, 1, 2)]
    );
    // f: 1 until 5, off to 8, X to 9, 0 to 12: the value before the off is not carried over
    // it, so there is no toggle and no excursion; the change to 0 is one with X.
    assert_eq!(bits(&a, &w, "t.f"), [act_ig(3, 5, 1, 0, 3, 0, 0, 1)]);
}

#[test]
fn an_identifier_code_like_a_time_stamp_is_no_time_stamp() {
    // Codes `#3` and `#12` on vectors. The last stamp is #10; a vector change after it must
    // not move the end of the trace to 3.
    let text = "$timescale 1 ps $end\n$scope module t $end\n$var wire 4 #3 v [3:0] $end\n\
                $var wire 2 #12 w [1:0] $end\n$upscope $end\n$enddefinitions $end\n\
                #0\nb0101 #3\nb01 #12\n#5\nb0111 #3\n#10\nb0001 #3\nb10 #12\n";
    let (_f, w) = open("hash_ids.vcd", text);
    assert_eq!(w.end_time(), Some(10));
    assert_eq!(codes(w.diagnostics()), Vec::<String>::new());
    let a = read(&w, &opts(None, None));
    assert_eq!(codes(&a.diagnostics), Vec::<String>::new());
    assert_eq!(a.end, 10);
    // v bit 1: 0 until 5, 1 until 10, 0 at 10: two toggles.
    assert_eq!(bits(&a, &w, "t.v")[1], act(5, 5, 0, 0, 0, 2, 0));
    // w bit 1: 0 until 10; the change at 10 is a toggle.
    assert_eq!(bits(&a, &w, "t.w")[1], act(10, 0, 0, 0, 0, 1, 0));
}

#[test]
fn split_bits_stay_one_variable_each() {
    // `q[0]` and `q[1]` are two variables of one bit with codes of their own. Both glitch in
    // a time step, and q[1] has no value before 4.
    let text = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! \\q[0]  $end\n\
                $var wire 1 \" \\q[1]  $end\n$upscope $end\n$enddefinitions $end\n\
                #0\n0!\n#4\n1!\n0!\n1!\n1\"\n#8\n";
    let (_f, w) = open("split.vcd", text);
    assert_eq!(w.vars().len(), 2);
    let a = read(&w, &opts(None, None));
    // q[0]: 0 to 4, then 0 -> 1 -> 0 -> 1 at one time: three toggles, 1 for 4.
    assert_eq!(bits(&a, &w, "t.\\q[0]"), [act(4, 4, 0, 0, 0, 3, 0)]);
    // q[1]: no value before 4, then 1; its first value is no toggle.
    assert_eq!(bits(&a, &w, "t.\\q[1]"), [act(0, 4, 0, 0, 4, 0, 0)]);
    assert_eq!(codes(&a.diagnostics), ["WAV0116"]);
}

#[test]
fn values_before_the_first_time_stamp_are_at_time_zero() {
    let (_f, w) = open(
        "before.vcd",
        &file(&[("c", "c")], "$dumpvars\n1c\n$end\n#5\n0c\n#9\n"),
    );
    let a = read(&w, &opts(None, None));
    assert_eq!(bits(&a, &w, "t.c"), [act(4, 5, 0, 0, 0, 1, 0)]);
}

#[test]
fn values_after_enddefinitions_on_its_line_are_read() {
    let text = "$timescale 1 ps $end $scope module t $end $var wire 1 ! c $end $upscope $end \
                $enddefinitions $end #0 0! #4 1! #8\n";
    let (_f, w) = open("one_line.vcd", text);
    let a = read(&w, &opts(None, None));
    assert_eq!(bits(&a, &w, "t.c"), [act(4, 4, 0, 0, 0, 1, 0)]);
}

#[test]
fn later_standard_type_words_are_read_with_a_note() {
    let text = "$timescale 1 ps $end\n$scope module t $end\n$scope struct s $end\n$var logic 1 ! l $end\n\
                $var int 4 \" i [3:0] $end\n$var string 1 # str $end\n$upscope $end\n$upscope $end\n\
                $enddefinitions $end\n#0\n0!\nb0001 \"\nsfoo #\n#3\n1!\n#4\n";
    let (_f, w) = open("later.vcd", text);
    let d = w
        .diagnostics()
        .iter()
        .find(|d| d.code().as_str() == "WAV0131")
        .expect("WAV0131");
    assert!(
        d.message.contains("4 type words") && d.message.contains("first: struct, logic, int"),
        "{}",
        d.message
    );
    let a = read(&w, &opts(None, None));
    assert_eq!(bits(&a, &w, "t.s.l"), [act(3, 1, 0, 0, 0, 1, 0)]);
}

#[test]
fn timescale_faults_keep_ticks_and_say_so() {
    let mk = |ts: &str| {
        format!(
            "{ts}\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n"
        )
    };
    let (_f, w) = open("ts_factor.vcd", &mk("$timescale 7 ns $end"));
    assert_eq!(w.timescale(), None);
    assert_eq!(codes(w.diagnostics()), ["WAV0130"]);
    assert!(w.diagnostics()[0].message.contains("`7 ns`"));
    let (_f, w) = open("ts_unit.vcd", &mk("$timescale 1 lightyear $end"));
    assert_eq!(w.timescale(), None);
    assert_eq!(codes(w.diagnostics()), ["WAV0107"]);
    let (_f, w) = open(
        "ts_twice.vcd",
        &mk("$timescale 1 ns $end\n$timescale 1 ps $end"),
    );
    assert_eq!(w.timescale().unwrap().exponent, -9);
    assert_eq!(codes(w.diagnostics()), ["WAV0129"]);
    assert!(w.diagnostics()[0].message.contains("1 more"));
    let (_f, w) = open("ts_one_word.vcd", &mk("$timescale 10ps $end"));
    assert_eq!(
        (
            w.timescale().unwrap().factor,
            w.timescale().unwrap().exponent
        ),
        (10, -12)
    );
}

#[test]
fn a_cut_between_a_vector_value_and_its_code_on_the_next_line_gives_the_serial_result() {
    // `b1` and its code `#7` are on two lines. A range that starts at the line `#7` reads it as
    // a time stamp, unless the range before it ends inside the value and the read is repeated
    // as one range. In the serial read the code `#7` is no variable: the change is counted as
    // undeclared and the bit keeps its value.
    let body = "#0\n0a\n#1\nb1\n#7\n1a\n#9\n";
    let (_f, w) = open("split_value.vcd", &file(&[("a", "a")], body));
    let serial = w.activity(&all(&w), &opts(None, None)).unwrap();
    assert_eq!(bits(&serial, &w, "t.a"), [act(1, 8, 0, 0, 0, 1, 0)]);
    assert_eq!(codes(&serial.diagnostics), ["WAV0138"]);
    for range_bytes in [1usize, 2, 5, 9] {
        let a = at(4, || {
            w.activity(
                &all(&w),
                &ActivityOptions {
                    range_bytes,
                    ..opts(None, None)
                },
            )
        })
        .unwrap();
        assert_eq!(a.bits, serial.bits, "range {range_bytes}");
        assert_eq!(codes(&a.diagnostics), ["WAV0138"]);
    }
}
