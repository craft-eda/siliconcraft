//! One small file for every row of the construct table: a supported row reads and shows its
//! effect, an ignored row reads with its note, an error row is rejected with its code. The list
//! is checked against `CONSTRUCTS`, so a new row needs a case.

use std::collections::BTreeSet;

use craft_api::coverage::Support;
use craft_wave::{Activity, ActivityOptions, CONSTRUCTS, Wave};

use crate::common::{Temp, codes};

const HEAD: &str = "$timescale 1 ps $end\n$scope module t $end\n";
const TAIL: &str = "$upscope $end\n$enddefinitions $end\n";

enum Expect {
    /// Reads, and the check holds for the activity of all variables.
    Reads(fn(&Activity, &Wave) -> bool),
    /// Reads, with a diagnostic of this code at open or in the activity.
    Note(&'static str),
    /// Rejected with this code.
    Err(&'static str),
}

/// A file with the variables `vars` in a scope and `body`.
fn f(vars: &str, body: &str) -> String {
    let vars: String = vars.lines().map(|l| format!("{l} $end\n")).collect();
    format!("{HEAD}{vars}{TAIL}{body}")
}

fn one(body: &str) -> String {
    f("$var wire 1 ! a", body)
}

fn run(text: &str) -> Result<(Activity, Wave, Vec<String>), String> {
    let t = Temp::new("construct.vcd", text.as_bytes());
    let w = Wave::open(&t.0).map_err(|d| d.code().as_str().to_owned())?;
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let a = w
        .activity(&all, &ActivityOptions::default())
        .map_err(|d| d.code().as_str().to_owned())?;
    let mut c = codes(w.diagnostics());
    c.extend(codes(&a.diagnostics));
    Ok((a, w, c))
}

fn first_bit(a: &Activity) -> craft_wave::BitActivity {
    a.bits[0]
}

#[allow(clippy::too_many_lines)]
fn cases() -> Vec<(&'static str, &'static str, String, Expect)> {
    let mut v: Vec<(&'static str, &'static str, String, Expect)> = Vec::new();
    let mut c = |ctx: &'static str, name: &'static str, text: String, e: Expect| {
        v.push((ctx, name, text, e))
    };
    let basic = one("#0\n0!\n#5\n1!\n#9\n");
    // declaration
    c(
        "declaration",
        "$comment",
        one("$comment a note $end\n#0\n0!\n"),
        Expect::Reads(|a, _| a.bits.len() == 1),
    );
    c(
        "declaration",
        "$date",
        format!("$date today $end\n{basic}"),
        Expect::Reads(|a, _| a.bits.len() == 1),
    );
    c(
        "declaration",
        "$version",
        format!("$version tool 1 $end\n{basic}"),
        Expect::Reads(|a, _| a.bits.len() == 1),
    );
    c(
        "declaration",
        "$enddefinitions",
        basic.clone(),
        Expect::Reads(|a, _| a.end == 9),
    );
    c(
        "declaration",
        "$scope",
        basic.clone(),
        Expect::Reads(|_, w| w.full_file_name(0) == "t.a"),
    );
    c(
        "declaration",
        "$upscope",
        format!(
            "{HEAD}$scope module u $end\n$var wire 1 ! a $end\n$upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n"
        ),
        Expect::Reads(|_, w| w.full_file_name(0) == "t.u.a"),
    );
    c(
        "declaration",
        "$timescale",
        basic.clone(),
        Expect::Reads(|_, w| w.timescale().is_some()),
    );
    c(
        "declaration",
        "$var",
        basic.clone(),
        Expect::Reads(|_, w| w.vars().len() == 1),
    );
    // simulation
    c(
        "simulation",
        "time stamp #t",
        basic.clone(),
        Expect::Reads(|a, _| a.end == 9),
    );
    c(
        "simulation",
        "$comment",
        one("#0\n0!\n$comment #99 0! $end\n#4\n"),
        Expect::Reads(|a, _| a.end == 4),
    );
    c(
        "simulation",
        "$dumpvars",
        one("#0\n$dumpvars\n1!\n$end\n#4\n"),
        Expect::Reads(|a, _| first_bit(a).one == 4),
    );
    c(
        "simulation",
        "$dumpall",
        one("#0\n1!\n#2\n$dumpall\n1!\n$end\n#4\n"),
        Expect::Reads(|a, _| first_bit(a).one == 4 && first_bit(a).transitions == 0),
    );
    c(
        "simulation",
        "$dumpon",
        one("#0\n1!\n#2\n$dumpon\n1!\n$end\n#4\n"),
        Expect::Reads(|a, _| first_bit(a).one == 4),
    );
    c(
        "simulation",
        "$dumpoff",
        one("#0\n1!\n#2\n$dumpoff\nx!\n$end\n#4\n"),
        Expect::Note("WAV0139"),
    );
    c(
        "simulation",
        "value change before the first time stamp",
        one("1!\n#4\n"),
        Expect::Reads(|a, _| first_bit(a).one == 4),
    );
    c(
        "simulation",
        "time stamp that is no unsigned decimal integer",
        one("#1.5\n"),
        Expect::Err("WAV0134"),
    );
    c(
        "simulation",
        "time stamp below an earlier one",
        one("#5\n#4\n"),
        Expect::Err("WAV0137"),
    );
    c(
        "simulation",
        "$end without a command",
        one("#0\n$end\n"),
        Expect::Err("WAV0132"),
    );
    c(
        "simulation",
        "unknown command",
        one("#0\n$frob\n"),
        Expect::Err("WAV0132"),
    );
    c(
        "simulation",
        "declaration command in the body",
        one("#0\n$version x $end\n"),
        Expect::Err("WAV0132"),
    );
    c(
        "simulation",
        "command not closed",
        one("#0\n$comment x\n"),
        Expect::Err("WAV0133"),
    );
    // scalar value
    for (name, ch, want) in [
        ("0", "0", 0u64),
        ("1", "1", 1),
        ("x", "x", 2),
        ("X", "X", 2),
        ("z", "z", 3),
        ("Z", "Z", 3),
    ] {
        let _ = want;
        let t = one(&format!("#0\n{ch}!\n#4\n"));
        let e: Expect = match want {
            0 => Expect::Reads(|a, _| first_bit(a).zero == 4),
            1 => Expect::Reads(|a, _| first_bit(a).one == 4),
            2 => Expect::Reads(|a, _| first_bit(a).x == 4),
            _ => Expect::Reads(|a, _| first_bit(a).z == 4),
        };
        c("scalar value", name, t, e);
    }
    c(
        "scalar value",
        "scalar value for a vector variable",
        f("$var wire 3 ! v [2:0]", "#0\n1!\n#4\n"),
        Expect::Reads(|a, _| a.bits[0].one == 4 && a.bits[1].zero == 4),
    );
    c(
        "scalar value",
        "word that is no value change",
        one("#0\nq!\n"),
        Expect::Err("WAV0135"),
    );
    c(
        "scalar value",
        "value without identifier code",
        one("#0\n1\n"),
        Expect::Err("WAV0135"),
    );
    // vector value
    let v3 = |body: &str| f("$var wire 3 ! v [2:0]", body);
    c(
        "vector value",
        "b",
        v3("#0\nb101 !\n#4\n"),
        Expect::Reads(|a, _| a.bits[0].one == 4 && a.bits[1].zero == 4 && a.bits[2].one == 4),
    );
    c(
        "vector value",
        "B",
        v3("#0\nB101 !\n#4\n"),
        Expect::Reads(|a, _| a.bits[0].one == 4),
    );
    let real = |body: &str| f("$var real 64 ! r", body);
    c(
        "vector value",
        "r",
        real("#0\nr0.5 !\n#4\n"),
        Expect::Note("WAV0108"),
    );
    c(
        "vector value",
        "R",
        real("#0\nR0.5 !\n#4\n"),
        Expect::Note("WAV0108"),
    );
    let string = |body: &str| f("$var string 1 ! s", body);
    c(
        "vector value",
        "s",
        string("#0\nshello !\n#4\n"),
        Expect::Note("WAV0109"),
    );
    c(
        "vector value",
        "S",
        string("#0\nShello !\n#4\n"),
        Expect::Note("WAV0109"),
    );
    c(
        "vector value",
        "vector value shorter than its variable",
        v3("#0\nb1 !\n#2\nbx !\n#3\nbz1 !\n#4\n"),
        Expect::Reads(|a, _| a.bits[2].zero == 2 && a.bits[2].x == 1 && a.bits[2].z == 1),
    );
    c(
        "vector value",
        "vector value longer than its variable",
        v3("#0\nb1010 !\n"),
        Expect::Err("WAV0136"),
    );
    c(
        "vector value",
        "digit outside 0, 1, x, X, z and Z",
        v3("#0\nb1h0 !\n"),
        Expect::Err("WAV0135"),
    );
    c(
        "vector value",
        "value of another kind than its variable",
        one("#0\nr1.0 !\n"),
        Expect::Err("WAV0135"),
    );
    c(
        "vector value",
        "identifier code that no variable declares",
        one("#0\n1!\n1?\n#4\n"),
        Expect::Note("WAV0138"),
    );
    // var type
    for name in [
        "integer",
        "parameter",
        "reg",
        "supply0",
        "supply1",
        "time",
        "tri",
        "triand",
        "trior",
        "trireg",
        "tri0",
        "tri1",
        "wand",
        "wire",
        "wor",
    ] {
        c(
            "var type",
            name,
            format!("{HEAD}$var {name} 1 ! a $end\n{TAIL}#0\n1!\n#4\n"),
            Expect::Reads(|a, _| first_bit(a).one == 4),
        );
    }
    c(
        "var type",
        "real",
        f("$var real 64 ! r", "#0\nr1 !\n"),
        Expect::Note("WAV0108"),
    );
    c(
        "var type",
        "realtime",
        f("$var realtime 64 ! r", "#0\nr1 !\n"),
        Expect::Note("WAV0108"),
    );
    c(
        "var type",
        "event",
        f("$var event 1 ! e", "#0\n1!\n"),
        Expect::Note("WAV0110"),
    );
    for name in ["logic", "bit", "int", "shortint", "longint", "byte", "enum"] {
        c(
            "var type",
            name,
            format!("{HEAD}$var {name} 1 ! a $end\n{TAIL}#0\n1!\n#4\n"),
            Expect::Note("WAV0131"),
        );
    }
    c(
        "var type",
        "string",
        f("$var string 1 ! s", "#0\nsx !\n"),
        Expect::Note("WAV0131"),
    );
    c(
        "var type",
        "shortreal",
        f("$var shortreal 32 ! s", "#0\nr1 !\n"),
        Expect::Note("WAV0131"),
    );
    c(
        "var type",
        "other type word",
        f("$var wires 1 ! a", ""),
        Expect::Err("WAV0127"),
    );
    // $var
    c(
        "var command",
        "size",
        f("$var wire 5 ! a [4:0]", "#0\nb11111 !\n#4\n"),
        Expect::Reads(|a, _| a.bits.len() == 5),
    );
    c(
        "var command",
        "size that is not from 1 to 1048576",
        f("$var wire 0 ! a", ""),
        Expect::Err("WAV0126"),
    );
    c(
        "var command",
        "identifier code",
        f("$var wire 1 ~~ a", "#0\n1~~\n#4\n"),
        Expect::Reads(|a, _| first_bit(a).one == 4),
    );
    c(
        "var command",
        "identifier code with a character outside ! to ~",
        f("$var wire 1 \u{e9} a", ""),
        Expect::Err("WAV0126"),
    );
    c(
        "var command",
        "identifier",
        basic_name(),
        Expect::Reads(|_, w| w.full_file_name(0) == "t.\\esc[1]"),
    );
    c(
        "var command",
        "bit select index",
        f("$var wire 1 ! a [3]", "#0\n1!\n"),
        Expect::Reads(|_, w| w.vars()[0].range() == Some((3, 3))),
    );
    c(
        "var command",
        "msb and lsb index",
        f("$var wire 4 ! a [7:4]", "#0\nb1 !\n"),
        Expect::Reads(|_, w| w.vars()[0].range() == Some((7, 4))),
    );
    c(
        "var command",
        "index joined to the name",
        f("$var wire 4 ! cnt[3:0]", "#0\nb1010 !\n"),
        Expect::Reads(|_, w| w.vars()[0].name() == "cnt" && w.vars()[0].range() == Some((3, 0))),
    );
    c(
        "var command",
        "alias",
        f("$var wire 1 ! a\n$var wire 1 ! b", "#0\n1!\n#4\n"),
        Expect::Reads(|a, _| a.bits.len() == 2 && a.bits[0] == a.bits[1]),
    );
    c(
        "var command",
        "alias of another size or kind",
        f("$var wire 1 ! a\n$var wire 2 ! b", ""),
        Expect::Err("WAV0143"),
    );
    c(
        "var command",
        "field count",
        f("$var wire 1 !", ""),
        Expect::Err("WAV0126"),
    );
    // $scope
    c(
        "scope command",
        "scope open at $enddefinitions",
        "$scope module t $end\n$var wire 1 ! a $end\n$enddefinitions $end\n#0\n0!\n#4\n".to_owned(),
        Expect::Reads(|a, w| w.full_file_name(0) == "t.a" && first_bit(a).zero == 4),
    );
    for name in ["begin", "fork", "function", "module", "task"] {
        c(
            "scope command",
            name,
            format!(
                "$timescale 1 ps $end\n$scope {name} t $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n1!\n"
            ),
            Expect::Reads(|_, w| w.full_file_name(0) == "t.a"),
        );
    }
    for name in [
        "struct",
        "union",
        "class",
        "interface",
        "package",
        "program",
    ] {
        c(
            "scope command",
            name,
            format!(
                "$timescale 1 ps $end\n$scope {name} t $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n1!\n"
            ),
            Expect::Note("WAV0131"),
        );
    }
    c(
        "scope command",
        "other type word",
        "$scope what t $end\n".to_owned(),
        Expect::Err("WAV0128"),
    );
    c(
        "scope command",
        "nesting above 256",
        (0..257)
            .map(|i| format!("$scope module s{i} $end\n"))
            .collect(),
        Expect::Err("WAV0141"),
    );
    c(
        "upscope command",
        "without an open scope",
        "$upscope $end\n".to_owned(),
        Expect::Err("WAV0128"),
    );
    // $timescale
    for (name, text) in [("1", "1 ns"), ("10", "10 ns"), ("100", "100 ns")] {
        c(
            "timescale command",
            name,
            ts(text),
            Expect::Reads(|_, w| w.timescale().is_some()),
        );
    }
    for (name, text) in [
        ("s", "1 s"),
        ("ms", "1 ms"),
        ("us", "1 us"),
        ("ns", "1 ns"),
        ("ps", "1 ps"),
        ("fs", "1 fs"),
    ] {
        c(
            "timescale command",
            name,
            ts(text),
            Expect::Reads(|_, w| w.timescale().is_some()),
        );
    }
    c(
        "timescale command",
        "other number",
        ts("5 ns"),
        Expect::Note("WAV0130"),
    );
    c(
        "timescale command",
        "other unit",
        ts("1 hr"),
        Expect::Note("WAV0107"),
    );
    c(
        "timescale command",
        "missing $timescale",
        basic_no_ts(),
        Expect::Note("WAV0106"),
    );
    c(
        "timescale command",
        "second $timescale",
        format!("$timescale 1 ps $end\n{}", ts("1 ns")),
        Expect::Note("WAV0129"),
    );
    c(
        "timescale command",
        "number and unit in one word",
        ts("10ps"),
        Expect::Reads(|_, w| w.timescale().map(|t| (t.factor, t.exponent)) == Some((10, -12))),
    );
    // extended VCD
    for (name, body) in [
        ("$dumpports", "$dumpports a $end\n"),
        ("$dumpportsoff", "$dumpportsoff $end\n"),
        ("$dumpportson", "$dumpportson $end\n"),
        ("$dumpportsall", "$dumpportsall $end\n"),
        ("$vcdclose", "$vcdclose 5 $end\n"),
        ("port value", "pU 0 6 !\n"),
    ] {
        c(
            "extended VCD",
            name,
            one(&format!("#0\n{body}")),
            Expect::Err("WAV0140"),
        );
    }
    c(
        "extended VCD",
        "$var port",
        f("$var port 1 ! a", "#0\n0!\n"),
        Expect::Err("WAV0140"),
    );
    // lexical
    c(
        "lexical",
        "white space",
        one("#0\t0!\r\n\x0b#4\x0c1!\n"),
        Expect::Reads(|a, _| first_bit(a).zero == 4),
    );
    c(
        "lexical",
        "name that is not UTF-8",
        String::new(),
        Expect::Reads(|_, _| true),
    );
    c(
        "lexical",
        "word longer than the read window",
        one(&format!("#0\n{}\n", "0".repeat((1 << 20) + 1))),
        Expect::Err("WAV0141"),
    );
    c(
        "lexical",
        "more than 16 errors",
        one(&format!("#0\n{}", "q!\n".repeat(40))),
        Expect::Err("WAV0135"),
    );
    c(
        "lexical",
        "text outside a command in the header",
        format!("{HEAD}text\n{TAIL}"),
        Expect::Err("WAV0132"),
    );
    c(
        "lexical",
        "simulation command in the header",
        "$dumpvars $end\n$enddefinitions $end\n".to_owned(),
        Expect::Err("WAV0132"),
    );
    c(
        "lexical",
        "values after $enddefinitions on its line",
        format!("{HEAD}$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end #0 0! #4 1!\n"),
        Expect::Reads(|a, _| first_bit(a).zero == 4),
    );
    v
}

fn ts(t: &str) -> String {
    format!(
        "$timescale {t} $end\n$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n#4\n"
    )
}

fn basic_no_ts() -> String {
    "$scope module t $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n"
        .to_owned()
}

fn basic_name() -> String {
    f("$var wire 1 ! \\esc[1]  ", "#0\n0!\n")
}

#[test]
fn every_row_has_a_case_and_every_case_a_row() {
    let rows: BTreeSet<(String, String)> = CONSTRUCTS
        .iter()
        .map(|r| (r.context.to_owned(), r.name.to_owned()))
        .collect();
    let cases: BTreeSet<(String, String)> = cases()
        .iter()
        .map(|(c, n, ..)| ((*c).to_owned(), (*n).to_owned()))
        .collect();
    let missing: Vec<_> = rows.difference(&cases).collect();
    let stray: Vec<_> = cases.difference(&rows).collect();
    assert!(missing.is_empty(), "rows without a case: {missing:?}");
    assert!(stray.is_empty(), "cases without a row: {stray:?}");
}

#[test]
fn every_case_does_what_its_row_says() {
    for (ctx, name, text, expect) in cases() {
        let row = CONSTRUCTS
            .iter()
            .find(|r| r.context == ctx && r.name == name)
            .unwrap_or_else(|| panic!("no row {ctx}: {name}"));
        if (ctx, name) == ("lexical", "name that is not UTF-8") {
            non_utf8_name();
            continue;
        }
        let got = run(&text);
        match (&expect, got) {
            (Expect::Reads(check), Ok((a, w, _))) => {
                assert!(
                    check(&a, &w),
                    "{ctx}: {name}: the effect is not as expected"
                );
                assert_eq!(row.support, Support::Supported, "{ctx}: {name}");
            }
            (Expect::Note(code), Ok((_, _, c))) => {
                assert!(
                    c.iter().any(|x| x == code),
                    "{ctx}: {name}: {code} not in {c:?}"
                );
                assert!(
                    matches!(row.support, Support::Supported | Support::Ignored),
                    "{ctx}: {name}"
                );
                assert!(
                    row.note.contains(code) || row.support == Support::Supported,
                    "{ctx}: {name}: the note names {code}"
                );
            }
            (Expect::Err(code), Err(got)) => {
                assert_eq!(&got, code, "{ctx}: {name}");
                assert_eq!(row.support, Support::Error, "{ctx}: {name}");
                // The error of a list is that of its first fault; the list ends with WAV0144.
                assert!(
                    row.note.contains(code) || name == "more than 16 errors",
                    "{ctx}: {name}: the note names {code}"
                );
            }
            (_, Ok(_)) => panic!("{ctx}: {name}: reads, but the case expects a failure"),
            (_, Err(got)) => panic!("{ctx}: {name}: fails with {got}"),
        }
    }
}

fn non_utf8_name() {
    let row = CONSTRUCTS
        .iter()
        .find(|r| r.name == "name that is not UTF-8")
        .expect("row");
    assert_eq!(row.support, Support::Error);
    for (text, code, what) in [
        (
            [
                format!("{HEAD}$var wire 1 ! a").into_bytes(),
                vec![0xff, 0xfe],
                format!(" $end\n{TAIL}#0\n0!\n").into_bytes(),
            ]
            .concat(),
            "WAV0126",
            "variable",
        ),
        (
            [
                b"$scope module t".to_vec(),
                vec![0xff],
                b" $end\n$var wire 1 ! a $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n"
                    .to_vec(),
            ]
            .concat(),
            "WAV0128",
            "scope",
        ),
    ] {
        let t = Temp::new("nonutf8.vcd", &text);
        let d = Wave::open(&t.0).expect_err("a name that is not UTF-8 is an error");
        assert_eq!(d.code().as_str(), code, "{what}");
        assert!(d.message.contains("not UTF-8"), "{}", d.message);
    }
}
