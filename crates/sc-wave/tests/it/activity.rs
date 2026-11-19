use sc_wave::{ActivityOptions, Wave};

use crate::common::{act, bits, codes, data, var};

fn opts(begin: Option<u64>, end: Option<u64>) -> ActivityOptions {
    ActivityOptions {
        begin,
        end,
        threads: 1,
    }
}

fn all(w: &Wave) -> Vec<usize> {
    (0..w.vars().len()).collect()
}

#[test]
fn whole_file_counts_every_bit() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let a = w.activity(&all(&w), &opts(None, None)).unwrap();
    assert_eq!((a.begin, a.end), (0, 20));
    assert_eq!(bits(&a, &w, "top.clk"), [act(10, 10, 0, 0, 0, 3, 0)]);
    assert_eq!(bits(&a, &w, "top.a"), [act(10, 10, 0, 0, 0, 3, 0)]);
    // bus: 0000, 0101, 0111, x10x at 0, 5, 10, 15
    assert_eq!(
        bits(&a, &w, "top.bus"),
        [
            act(5, 10, 5, 0, 0, 1, 1),
            act(15, 5, 0, 0, 0, 2, 0),
            act(5, 15, 0, 0, 0, 1, 0),
            act(15, 0, 5, 0, 0, 0, 1),
        ]
    );
    assert_eq!(bits(&a, &w, "top.\\esc"), [act(10, 10, 0, 0, 0, 1, 0)]);
    // x at 0, 1 at 5, z at 10, 0 at 15
    assert_eq!(bits(&a, &w, "top.sub.y"), [act(5, 5, 5, 5, 0, 0, 3)]);
    // Every bit adds up to the window.
    for b in &a.bits {
        assert_eq!(b.zero + b.one + b.x + b.z + b.unset, 20);
    }
}

#[test]
fn uncounted_variables_are_named_with_their_codes() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    assert_eq!(codes(w.diagnostics()), ["WAV0108", "WAV0109", "WAV0110"]);
    let msg = |c: &str| {
        w.diagnostics()
            .iter()
            .find(|d| d.code().as_str() == c)
            .unwrap()
            .message
            .clone()
    };
    assert!(msg("WAV0108").contains("top.sub.r"), "{}", msg("WAV0108"));
    assert!(msg("WAV0109").contains("top.sub.s"));
    assert!(msg("WAV0110").contains("top.sub.ev"));
    let a = w.activity(&all(&w), &opts(None, None)).unwrap();
    assert_eq!(codes(&a.diagnostics), ["WAV0108", "WAV0109", "WAV0110"]);
    // The uncounted variables have no result.
    assert_eq!(a.vars.len(), 5);
    // A selection without them has no diagnostics about them.
    let a = w
        .activity(&[var(&w, "top.clk")], &opts(None, None))
        .unwrap();
    assert_eq!(codes(&a.diagnostics), Vec::<String>::new());
}

#[test]
fn window_inside_the_file() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let a = w.activity(&all(&w), &opts(Some(5), Some(15))).unwrap();
    assert_eq!((a.begin, a.end), (5, 15));
    // 1 at 5, 0 at 10, 1 at 15 (a change at the end counts, with no time after it)
    assert_eq!(bits(&a, &w, "top.clk"), [act(5, 5, 0, 0, 0, 2, 0)]);
    // bus bit 0: 1 at 5, 1 at 10, x at 15
    assert_eq!(bits(&a, &w, "top.bus")[0], act(0, 10, 0, 0, 0, 0, 1));
    // y: 1 at 5, z at 10, 0 at 15
    assert_eq!(bits(&a, &w, "top.sub.y"), [act(0, 5, 0, 5, 0, 0, 2)]);
}

#[test]
fn window_cutting_between_changes() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let a = w.activity(&all(&w), &opts(Some(3), Some(12))).unwrap();
    // 0 at 3, 1 at 5, 0 at 10
    assert_eq!(bits(&a, &w, "top.clk"), [act(4, 5, 0, 0, 0, 2, 0)]);
    // x at 3 (from 0), 1 at 5, z at 10
    assert_eq!(bits(&a, &w, "top.sub.y"), [act(0, 5, 2, 2, 0, 0, 2)]);
    for b in &a.bits {
        assert_eq!(b.zero + b.one + b.x + b.z + b.unset, 9);
    }
}

#[test]
fn window_end_defaults_and_clamps() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let a = w.activity(&all(&w), &opts(Some(10), None)).unwrap();
    assert_eq!(a.end, 20);
    let a = w.activity(&all(&w), &opts(Some(10), Some(99))).unwrap();
    assert_eq!(a.end, 20);
    let d = a
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "WAV0114")
        .expect("WAV0114");
    assert!(
        d.message.contains("99") && d.message.contains("20"),
        "{}",
        d.message
    );
}

#[test]
fn window_errors_and_empty_windows() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let e = w.activity(&all(&w), &opts(Some(9), Some(8))).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0113");
    let a = w.activity(&all(&w), &opts(Some(25), None)).unwrap();
    assert!(codes(&a.diagnostics).contains(&"WAV0115".to_owned()));
    assert_eq!(a.end, 25);
    // The window is empty: no time, no transitions.
    assert!(
        a.bits
            .iter()
            .all(|b| b.zero + b.one + b.x + b.z + b.unset == 0)
    );
    assert!(a.bits.iter().all(|b| b.transitions + b.xz_transitions == 0));
    let e = w.activity(&[99], &opts(None, None)).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0118");
}

#[test]
fn time_before_the_first_value_is_unset() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$var wire 1 \" b $end\n\
               $upscope $end\n$enddefinitions $end\n#0\n0!\n#4\n1\"\n#10\n0\"\n#12\n";
    let f = crate::common::Temp::new("unset.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&all(&w), &opts(None, None)).unwrap();
    // b has no value until 4: that is not 0, X or Z; its first value is no transition.
    assert_eq!(bits(&a, &w, "t.b"), [act(2, 6, 0, 0, 4, 1, 0)]);
    assert_eq!(bits(&a, &w, "t.a"), [act(12, 0, 0, 0, 0, 0, 0)]);
    assert_eq!(codes(&a.diagnostics), ["WAV0116"]);
    assert!(a.diagnostics[0].message.contains("t.b"));
}

#[test]
fn values_outside_zero_one_x_z_are_counted_and_reported() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n\
               $enddefinitions $end\n#0\n0!\n#5\nh!\n#8\n1!\n#10\n";
    let f = crate::common::Temp::new("nine.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&all(&w), &opts(None, None)).unwrap();
    // `h` is counted as X: 0 -> X -> 1 is two transitions through X.
    assert_eq!(bits(&a, &w, "t.a"), [act(5, 2, 3, 0, 0, 0, 2)]);
    assert_eq!(codes(&a.diagnostics), ["WAV0111"]);
    assert!(a.diagnostics[0].message.contains("t.a"));
}

#[test]
fn repeated_values_and_glitches() {
    // 1 again at 3 is no transition; 0 and 1 at 6 are two transitions in no time.
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n\
               $enddefinitions $end\n#0\n0!\n#2\n1!\n#3\n1!\n#6\n0!\n1!\n#10\n";
    let f = crate::common::Temp::new("glitch.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&all(&w), &opts(None, None)).unwrap();
    assert_eq!(bits(&a, &w, "t.a"), [act(2, 8, 0, 0, 0, 3, 0)]);
}

#[test]
fn aliases_share_one_signal_and_both_get_the_counts() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$var wire 1 ! b $end\n\
               $var wire 2 \" v [1:0] $end\n$var wire 2 \" w [1:0] $end\n$upscope $end\n\
               $enddefinitions $end\n#0\n0!\nb01 \"\n#5\n1!\nb10 \"\n#10\n";
    let f = crate::common::Temp::new("alias.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let a = w.activity(&all(&w), &opts(None, None)).unwrap();
    assert_eq!(bits(&a, &w, "t.a"), [act(5, 5, 0, 0, 0, 1, 0)]);
    assert_eq!(bits(&a, &w, "t.b"), bits(&a, &w, "t.a"));
    assert_eq!(
        bits(&a, &w, "t.v"),
        [act(5, 5, 0, 0, 0, 1, 0), act(5, 5, 0, 0, 0, 1, 0)]
    );
    assert_eq!(bits(&a, &w, "t.w"), bits(&a, &w, "t.v"));
}

#[test]
fn timescale_is_resolved() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let t = w.timescale().unwrap();
    assert_eq!((t.factor, t.exponent), (1, -9));
    assert!((t.seconds_per_tick() - 1e-9).abs() < 1e-18);
    let vcd = "$timescale 10 us $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n\
               $enddefinitions $end\n#0\n0!\n";
    let f = crate::common::Temp::new("ts.vcd", vcd.as_bytes());
    let t = Wave::open(&f.0).unwrap().timescale().unwrap();
    assert_eq!((t.factor, t.exponent), (10, -6));
}

#[test]
fn missing_timescale_is_reported_not_defaulted() {
    let vcd = "$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n#4\n";
    let f = crate::common::Temp::new("nots.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(w.timescale(), None);
    assert_eq!(codes(w.diagnostics()), ["WAV0106"]);
}

#[test]
fn a_vector_without_range_is_numbered_from_zero_with_a_note() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 2 ! v $end\n$upscope $end\n\
               $enddefinitions $end\n#0\nb01 !\n#4\n";
    let f = crate::common::Temp::new("norange.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(codes(w.diagnostics()), ["WAV0112"]);
    let mut names = Vec::new();
    w.walk_bits(&[0], |b| names.push(b.file.to_owned()));
    assert_eq!(names, ["t.v[0]", "t.v[1]"]);
}

#[test]
fn the_end_of_the_file_without_a_final_time_stamp_is_reported() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n\
               $enddefinitions $end\n#0\n0!\n#4\n1!\n";
    let f = crate::common::Temp::new("notail.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    // The last time stamp is found, it is the time of the last change.
    assert_eq!(w.end_time(), Some(4));
    // A file whose end holds no time stamp has no known end.
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n\
               $enddefinitions $end\n";
    let f = crate::common::Temp::new("nostamp.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(w.end_time(), None);
    assert!(codes(w.diagnostics()).contains(&"WAV0119".to_owned()));
}
