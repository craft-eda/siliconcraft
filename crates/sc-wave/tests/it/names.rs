use sc_wave::Wave;

use crate::common::{data, var};

#[test]
fn bits_have_file_and_normalised_names() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let mut rows = Vec::new();
    w.walk_bits(&(0..w.vars().len()).collect::<Vec<_>>(), |b| {
        rows.push((
            b.file.to_owned(),
            b.normalised.to_owned(),
            b.base.to_owned(),
            b.index,
            b.var,
            b.position,
        ));
    });
    let row = |f: &str, n: &str, b: &str, i: Option<i64>, v: usize, p: u32| {
        (f.to_owned(), n.to_owned(), b.to_owned(), i, v, p)
    };
    assert_eq!(
        rows,
        [
            row("top.clk", "top/clk", "top/clk", None, 0, 0),
            row("top.a", "top/a", "top/a", None, 1, 0),
            row("top.bus[0]", "top/bus[0]", "top/bus", Some(0), 2, 0),
            row("top.bus[1]", "top/bus[1]", "top/bus", Some(1), 2, 1),
            row("top.bus[2]", "top/bus[2]", "top/bus", Some(2), 2, 2),
            row("top.bus[3]", "top/bus[3]", "top/bus", Some(3), 2, 3),
            // The escaped identifier of the file: its backslash is gone in the normalised
            // form, its bit is a bus bit.
            row("top.\\esc[1]", "top/esc[1]", "top/esc", Some(1), 3, 0),
            row("top.sub.y", "top/sub/y", "top/sub/y", None, 4, 0),
        ]
    );
}

#[test]
fn descending_and_ascending_ranges_number_bits_from_the_range() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 3 ! d [5:3] $end\n\
               $var wire 3 \" u [3:5] $end\n$upscope $end\n$enddefinitions $end\n#0\nb000 !\nb000 \"\n";
    let f = crate::common::Temp::new("ranges.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let mut idx = Vec::new();
    w.walk_bits(&[0, 1], |b| idx.push((b.file.to_owned(), b.position)));
    // Position 0 is the least significant bit, which is the last bit of the range.
    assert_eq!(
        idx,
        [
            ("t.d[3]".to_owned(), 0),
            ("t.d[4]".to_owned(), 1),
            ("t.d[5]".to_owned(), 2),
            ("t.u[5]".to_owned(), 0),
            ("t.u[4]".to_owned(), 1),
            ("t.u[3]".to_owned(), 2),
        ]
    );
}

#[test]
fn slash_and_backslash_in_names_are_escaped_in_the_normalised_form() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! \\a/b $end\n\
               $upscope $end\n$enddefinitions $end\n#0\n0!\n";
    let f = crate::common::Temp::new("slash.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let mut rows = Vec::new();
    w.walk_bits(&[0], |b| {
        rows.push((b.file.to_owned(), b.normalised.to_owned()))
    });
    assert_eq!(rows, [("t.\\a/b".to_owned(), "t/a\\/b".to_owned())]);
}

#[test]
fn scopes_are_selected_with_their_children() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    assert_eq!(w.select_scope("").unwrap().len(), 8);
    assert_eq!(w.select_scope("top").unwrap().len(), 8);
    assert_eq!(w.select_scope("top/sub").unwrap().len(), 4);
    assert_eq!(w.select_scope("top/sub").unwrap()[0], var(&w, "top.sub.y"));
    let e = w.select_scope("top/nothing").unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0117");
    assert!(e.message.contains("top/nothing"));
    // A prefix of a name is not a scope.
    assert_eq!(w.select_scope("to").unwrap_err().code().as_str(), "WAV0117");
}
