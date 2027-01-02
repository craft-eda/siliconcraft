//! The link of a `SystemVerilog` half and a VHDL half, with halves written as Word IR text.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Diagnostic, Location};
use craft_db::{Db, Design};
use craft_frontend::cells::{CellPort, Cells, Dir};
use craft_frontend::link::{Border, Half, Linked, Names, link};
use craft_frontend::mixed::Lang;
use craft_word::{
    Bits, OpId, OpKind, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, parse, print, verify,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

fn read(text: &str) -> WordIr {
    let mut db = Db::new();
    let mut txn = db.begin();
    let text = format!("sc.word 1\n{text}");
    let (ir, _) = parse(&text, "t.wir", &mut txn).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    let _ = txn.commit("parse");
    ir
}

fn text(ir: &WordIr) -> String {
    let text = print(ir, &Design::new());
    text.strip_prefix("sc.word 1\n").unwrap().to_owned()
}

fn by_name(ir: &WordIr, name: &str) -> WModuleId {
    let mut all = ir.modules().into_iter();
    all.find(|m| ir.module_name(*m) == name)
        .unwrap_or_else(|| panic!("no module {name}"))
}

/// The errors of the verifier, as codes.
fn faults(ir: &WordIr) -> Vec<String> {
    let none = Design::new();
    let report = verify(ir, &none.dp_regions, &VerifyOptions::structural(0));
    let codes = report.diags.iter().map(|d| d.code().as_str().to_owned());
    codes.collect()
}

fn border(ir: &WordIr, name: &str, file: &str) -> Border {
    Border {
        name: name.to_owned(),
        module: by_name(ir, name),
        at: Location::Span {
            file: file.to_owned(),
            start: 1,
            end: 2,
        },
        refused: Vec::new(),
        defaults: BTreeSet::new(),
        left_out: BTreeSet::new(),
    }
}

/// A half with the placeholders `calls` and the modules `roots` for the other half.
fn half(lang: Lang, source: &str, calls: &[&str], roots: &[&str]) -> Half {
    let ir = read(source);
    let files = match lang {
        Lang::Sv => ["use.sv", "decl.sv"],
        Lang::Vhdl => ["use.vhd", "decl.vhd"],
    };
    let all = |names: &[&str], file| names.iter().map(|n| border(&ir, n, file)).collect();
    Half {
        lang,
        calls: all(calls, files[0]),
        roots: all(roots, files[1]),
        ir,
    }
}

fn sv(source: &str, calls: &[&str], roots: &[&str]) -> Half {
    half(Lang::Sv, source, calls, roots)
}

fn vhdl(source: &str, calls: &[&str], roots: &[&str]) -> Half {
    half(Lang::Vhdl, source, calls, roots)
}

fn linked(halves: &[Half; 2]) -> Linked {
    link(halves).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The code, the message and the files of the places of each error.
fn refused(halves: &[Half; 2]) -> Vec<String> {
    let show = |d: &Diagnostic| {
        let files = d.locations.iter().map(|at| match at {
            Location::Span { file, .. } => file.as_str(),
            Location::Object { .. } => panic!("{at:?}"),
        });
        let files: Vec<&str> = files.collect();
        format!("{} {}: {}", d.code().as_str(), files.join(" "), d.message)
    };
    link(halves).unwrap_err().iter().map(show).collect()
}

const MIXER: &str = "module \"Mixer\" {
  %0 = input \"a\" : i4
  %1 = input \"b\" : i4
  %2 = input \"sel\" : i1
  %3 = sub %0, %1 : i4
  output \"diff\" %3
  output \"par\" %2
}
";
/// The component of a VHDL top for `Mixer`: another order, no case, no `par`.
const COMPONENT: &str = "library \"mixer\" {
  %0 = input \"sel\" : i1
  %1 = input \"b\" : i4
  %2 = input \"a\" : i4
  %3 = output \"diff\" %0, %1, %2 : i4
}
";
const TOP: &str = "module \"top\" {
  %0 = input \"x\" : i4
  %1 = input \"y\" : i4
  %2 = input \"s\" : i1
  %3 = inst \"mixer\" \"u\" (%2, %1, %0) : i4
  output \"z\" %3
}
";

/// Each connection goes to the port of its name, whatever the order, the case and the direction
/// of the instance; an output that the component lacks is read by nothing.
#[test]
fn a_component_is_connected_by_name() {
    for swap in [false, true] {
        let top = vhdl(&format!("{COMPONENT}{TOP}"), &["mixer"], &[]);
        let sub = sv(MIXER, &[], &["Mixer"]);
        let (held, real) = (top.calls[0].module, sub.roots[0].module);
        let out = linked(&if swap { [sub, top] } else { [top, sub] });
        let want = "module \"top\" {
  %0 = input \"x\" : i4
  %1 = input \"y\" : i4
  %2 = input \"s\" : i1
  %3, %4 = inst \"Mixer\" \"u\" (%0, %1, %2) : i4, i1
  output \"z\" %3
}
";
        assert_eq!(text(&out.ir), format!("{MIXER}{want}"));
        assert_eq!(faults(&out.ir), [""; 0]);
        let of = usize::from(swap);
        assert_eq!(out.modules[of][&held], out.modules[1 - of][&real]);
    }
}

/// Three levels, one module that both languages call, and the order of the result.
#[test]
fn the_languages_alternate() {
    let leaf = |name: &str| {
        format!("library \"{name}\" {{\n  %0 = input \"a\" : i1\n  %1 = output \"y\" %0 : i1\n}}\n")
    };
    let module = |name: &str, calls: &[&str]| {
        let mut out = format!("module \"{name}\" {{\n  %0 = input \"a\" : i1\n");
        for (k, callee) in calls.iter().enumerate() {
            out.extend([format!(
                "  %{} = inst \"{callee}\" \"u{k}\" (%{k}) : i1\n",
                k + 1
            )]);
        }
        out + &format!("  output \"y\" %{}\n}}\n", calls.len())
    };
    let sv = sv(
        &[
            leaf("mid"),
            module("shared", &[]),
            module("top", &["mid", "shared"]),
            leaf("low"),
            module("between", &["low", "shared"]),
        ]
        .concat(),
        &["mid", "low"],
        &["shared", "between"],
    );
    let vhdl = vhdl(
        &[
            leaf("between"),
            leaf("shared"),
            module("low", &["shared"]),
            module("mid", &["between", "low"]),
        ]
        .concat(),
        &["between", "shared"],
        &["low", "mid"],
    );
    let out = linked(&[sv, vhdl]);
    let want = [
        module("shared", &[]),
        module("low", &["shared"]),
        module("between", &["low", "shared"]),
        module("mid", &["between", "low"]),
        module("top", &["mid", "shared"]),
    ];
    assert_eq!(text(&out.ir), want.concat());
    assert_eq!(faults(&out.ir), [""; 0]);
}

/// A name that VHDL writes without case, and an extended identifier, whose case counts.
#[test]
fn the_case_of_an_extended_identifier_counts() {
    let port = |name: &str| format!("library \"m\" {{\n  %0 = input \"{name}\" : i1\n}}\n");
    let use_of = "module \"t\" {\n  %0 = input \"i\" : i1\n  inst \"m\" \"u\" (%0)\n}\n";
    let real = |names: &[&str]| {
        let names = names.iter().enumerate();
        let ports = names.map(|(k, n)| format!("  %{k} = input \"{n}\" : i1\n"));
        format!("module \"m\" {{\n{}}}\n", ports.collect::<String>())
    };
    let cases: [(&str, &[&str], &str); 7] = [
        ("clk", &["CLK"], ""),
        ("clk", &["clk"], ""),
        ("\\\\Clk\\\\", &["Clk"], ""),
        ("\\\\Clk\\\\", &["clk"], "RTL0432"),
        ("clk", &["CLK", "Clk"], "RTL0463"),
        // A backslash in the name is written twice.
        ("\\\\a\\\\\\\\b\\\\", &["a\\\\b"], ""),
        ("clock", &["clk"], "RTL0432"),
    ];
    for (component, module, want) in cases {
        let top = vhdl(&format!("{}{use_of}", port(component)), &["m"], &[]);
        let sub = sv(&real(module), &[], &["m"]);
        match link(&[top, sub]) {
            Ok(_) => assert_eq!(want, "", "{component}"),
            Err(d) => assert_eq!(d[0].code().as_str(), want, "{component}: {}", d[0].message),
        }
        // The same names with the languages the other way round.
        if module.len() == 1 && want.is_empty() {
            let top = sv(&format!("{}{use_of}", port(module[0])), &["m"], &[]);
            let sub = vhdl(&real(&[component]), &[], &["m"]);
            linked(&[top, sub]);
        }
    }
    // An extended identifier of the VHDL module has its case too.
    let top = sv(&format!("{}{use_of}", port("clk")), &["m"], &[]);
    let sub = vhdl(&real(&["\\\\Clk\\\\"]), &[], &["m"]);
    let got = link(&[top, sub]).unwrap_err();
    assert_eq!(got[0].code().as_str(), "RTL0432", "{got:?}");
    // Two ports of a SystemVerilog instance for the one port of VHDL.
    let both = "library \"m\" {\n  %0 = input \"A\" : i1\n  %1 = input \"a\" : i1\n}\n\
                module \"t\" {\n  %0 = input \"i\" : i1\n  inst \"m\" \"u\" (%0, %0)\n}\n";
    let got = refused(&[sv(both, &["m"], &[]), vhdl(&real(&["a"]), &[], &["m"])]);
    assert_eq!(
        got,
        [
            "RTL0463 use.sv decl.vhd: SystemVerilog instance of the VHDL module `m`: `A` and `a` \
          are both the port `a`"
        ]
    );
}

#[test]
fn a_module_that_is_not_there_is_an_error() {
    let call = "library \"Sub\" {\n}\nmodule \"t\" {\n  inst \"Sub\" \"u\" ()\n}\n";
    let other = "module \"sub1\" {\n}\n";
    let got = refused(&[sv(call, &["Sub"], &[]), vhdl(other, &[], &["sub1"])]);
    assert_eq!(
        got,
        ["RTL0464 use.sv: `Sub` is instantiated, and no VHDL module has the name"]
    );
    let call = call.replace("Sub", "sub");
    let other = "module \"Sub\" {\n}\nmodule \"SUB\" {\n}\n";
    let got = refused(&[vhdl(&call, &["sub"], &[]), sv(other, &[], &["Sub", "SUB"])]);
    assert_eq!(
        got,
        [
            "RTL0463 use.vhd: `sub` fits several SystemVerilog modules, whose names are equal \
          without case"
        ]
    );
}

/// Every error of every instance comes in one run, each with both places.
#[test]
fn ports_that_do_not_fit_are_errors() {
    let component = "library \"mixer\" {
  %0 = input \"a\" : i3
  %1 = input \"diff\" : i4
  %2 = input \"carry\" : i1
  %3 = output \"par\" %0 : i1
}
";
    let mut sub = sv(MIXER, &[], &["Mixer"]);
    sub.roots[0].defaults.insert("sel".to_owned());
    let got = refused(&[vhdl(component, &["mixer"], &[]), sub]);
    let head = "use.vhd decl.sv: VHDL instance of the SystemVerilog module `Mixer`:";
    assert_eq!(
        got,
        [
            format!("RTL0433 {head} port `a` has 4 bits and the instance gives it 3"),
            format!(
                "RTL0461 {head} port `diff` is an output of the module and an input of the instance"
            ),
            format!("RTL0432 {head} the module has no port `carry`"),
            format!(
                "RTL0462 {head} the component lacks the input `b`; add the port and connect it"
            ),
            format!(
                "RTL0462 {head} the component lacks the input `sel`, and its default value does not pass from one language to the other; add the port and connect it"
            ),
        ]
    );
}

/// A form that does not pass is the only error of its instance: what the other ports are does not
/// matter before it is gone.
#[test]
fn forms_that_do_not_pass_are_refused() {
    let leaf = "library \"m\" {\n  inout \"Pad\" : i1\n}\n";
    let real = "module \"m\" {\n  %0 = input \"x\" : i1\n  inout \"pad\" : i1\n  \
                attach \"pad\" port \"pad\" 0..1\n}\n";
    let mut top = vhdl(leaf, &["m"], &[]);
    top.calls[0].refused = vec![("rec".to_owned(), "a record".to_owned())];
    let mut sub = sv(real, &[], &["m"]);
    sub.roots[0].refused = vec![("z".to_owned(), "a three-state output".to_owned())];
    let head = "RTL0460 use.vhd decl.sv: VHDL instance of the SystemVerilog module `m`: port";
    let tail = "which does not pass from one language to the other";
    assert_eq!(
        refused(&[top, sub]),
        [
            format!("{head} `Pad` is an `inout` port, {tail}"),
            format!("{head} `rec` is a record, {tail}"),
            format!("{head} `z` is a three-state output, {tail}"),
        ]
    );

    // One side is enough, also when the other one has the port as an input or has no such port.
    for leaf in ["  %0 = input \"pad\" : i1\n", ""] {
        let leaf = format!("library \"m\" {{\n{leaf}}}\n");
        assert_eq!(
            refused(&[vhdl(&leaf, &["m"], &[]), sv(real, &[], &["m"])]),
            [format!("{head} `pad` is an `inout` port, {tail}")]
        );
    }
}

#[test]
fn a_module_of_both_halves_is_an_error() {
    let both = "module \"same\" {\n}\n";
    assert_eq!(
        link(&[sv(both, &[], &[]), vhdl(both, &[], &[])])
            .unwrap_err()
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>(),
        ["RTL0431 module `same` is defined in the SystemVerilog and in the VHDL sources"]
    );
}

/// A cell that both halves instantiate is there once, also when it is what stands for a module of
/// the border, and when its ports have another order.
#[test]
fn a_library_cell_of_both_halves_is_there_once() {
    let cell = "library \"AND\" {\n  %0 = input \"A\" : i1\n  %1 = input \"B\" : i1\n  \
                %2 = output \"Y\" %0, %1 : i1\n}\n";
    let other = "library \"AND\" {\n  %0 = input \"B\" : i1\n  %1 = input \"A\" : i1\n  \
                 %2 = output \"Y\" %0, %1 : i1\n}\n";
    let held = "library \"gate\" {\n  %0 = input \"b\" : i1\n  %1 = input \"a\" : i1\n  \
                %2 = output \"y\" %0, %1 : i1\n}\n";
    let top = |callee: [&str; 2]| {
        format!(
            "module \"t\" {{\n  %0 = input \"i\" : i1\n  %1 = input \"j\" : i1\n  \
             %2 = inst \"{}\" \"u\" (%0, %1) : i1\n  %3 = inst \"{}\" \"v\" (%0, %2) : i1\n  \
             output \"o\" %3\n}}\n",
            callee[0], callee[1]
        )
    };
    let sv = sv(
        &format!("{cell}{held}{}", top(["AND", "gate"])),
        &["gate"],
        &[],
    );
    // The entity `gate` stands for the cell by an entry of the black boxes.
    let mut low = vhdl(
        &format!("{other}{}", top(["AND", "AND"]).replace("\"t\"", "\"w\"")),
        &[],
        &[],
    );
    let mut root = border(&low.ir, "AND", "decl.vhd");
    root.name = "gate".to_owned();
    low.roots.push(root);
    let out = linked(&[sv, low]);
    assert_eq!(faults(&out.ir), [""; 0]);
    // `v` of `t` gave `i` to `b` and the result of `u` to `a`; the VHDL half gave `i` to `B`.
    let t = top(["AND", "AND"]).replace("\"v\" (%0, %2)", "\"v\" (%2, %0)");
    let w = top(["AND", "AND"])
        .replace("\"t\"", "\"w\"")
        .replace("(%0, %1)", "(%1, %0)")
        .replace("(%0, %2)", "(%2, %0)");
    assert_eq!(text(&out.ir), format!("{cell}{t}{w}"));

    let less = cell
        .replace("  %1 = input \"B\" : i1\n", "")
        .replace("%2", "%1");
    let less = less.replace("%0, %1", "%0");
    let errors = link(&[self::sv(cell, &[], &[]), vhdl(&less, &[], &[])]).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code().as_str(), "RTL0267");
}

/// A cell whose ports the halves split in two ways, or that lacks an input in one, is refused.
#[test]
fn a_cell_with_other_ports_in_each_half_is_refused() {
    let cell = |ports: &[&str]| format!("library \"C\" {{\n  {}\n}}\n", ports.join("\n  "));
    let bus = cell(&["%0 = input \"A\" : i1", "%1 = output \"Q\" : i2"]);
    let cases = [
        (
            cell(&["%0 = input \"A\" : i2", "%1 = output \"Q\" : i2"]),
            "port `A` is an input of 1 bit(s) in the SystemVerilog half and an input of 2 bit(s) \
             in the VHDL half",
        ),
        (
            cell(&["%0 = input \"A\" : i1", "inout \"Q\" : i2"]),
            "port `Q` is an output of 2 bit(s) in the SystemVerilog half and an `inout` port of \
             2 bit(s) in the VHDL half",
        ),
        (
            cell(&[
                "%0 = input \"A\" : i1",
                "%1 = output \"Q[0]\" : i1",
                "%2 = output \"Q[1]\" : i1",
            ]),
            "port `Q` is an output of 2 bit(s) in the SystemVerilog half, and the VHDL half has \
             no such port",
        ),
        (
            cell(&["%0 = output \"Q\" : i2"]),
            "port `A` is an input of 1 bit(s) in the SystemVerilog half, and the VHDL half has \
             no such port",
        ),
        (
            cell(&[
                "%0 = input \"A\" : i1",
                "%1 = input \"B\" : i1",
                "%2 = output \"Q\" : i2",
            ]),
            "port `B` is an input of 1 bit(s) in the VHDL half, and the SystemVerilog half has \
             no such port",
        ),
    ];
    for (other, want) in cases {
        assert_eq!(
            refused(&[sv(&bus, &[], &[]), vhdl(&other, &[], &[])]),
            [format!(
                "RTL0267 : the two halves of the design give the library cell `C` other ports: \
                 {want}"
            )]
        );
    }
}

/// A module of the border can stand for a cell that has pads and outputs which the module leaves
/// out. They are open, and an instance of the other language cannot name them. The other half
/// can have the module of the same cell with more ports, in another order.
#[test]
fn a_module_that_stands_for_a_cell_leaves_ports_out() {
    let few = "library \"IO\" {\n  %0 = input \"B\" : i1\n  %1 = output \"Z\" : i1\n  \
               %2 = input \"A\" : i1\n  %3 = output \"Y\" %2 : i1\n}\n";
    let all = "library \"IO\" {\n  %0 = input \"A\" : i1\n  %1 = input \"B\" : i1\n  \
               inout \"P\" : i1\n  %2 = output \"Y\" %0 : i1\n  %3 = output \"Z\" : i1\n}\n";
    let held = "library \"gate\" {\n  %0 = input \"a\" : i1\n  %1 = input \"b\" : i1\n  \
                %2 = output \"y\" %0, %1 : i1\n}\n";
    let top = |call: &str| {
        format!(
            "module \"t\" {{\n  %0 = input \"i\" : i1\n  %1 = input \"j\" : i1\n  {call}\n  \
             output \"o\" %2\n}}\n"
        )
    };
    let design = top("%2 = inst \"gate\" \"u\" (%0, %1) : i1");
    let want = top("%2, %3 = inst \"IO\" \"u\" (%0, %1) : i1, i1");
    let want_few = top("%2, %3 = inst \"IO\" \"u\" (%1, %0) : i1, i1").replace("o\" %2", "o\" %3");
    let gate = |lang, text: &str, left_out: &[&str]| {
        let mut owner = half(lang, text, &[], &[]);
        let mut root = border(&owner.ir, "IO", "decl");
        root.name = "gate".to_owned();
        root.left_out = left_out.iter().map(|n| (*n).to_owned()).collect();
        owner.roots.push(root);
        owner
    };
    let library = |ir: &WordIr| text(ir).split("module").next().unwrap().to_owned();
    let order = |text: &str| library(&read(text));

    // The module of the cell is the one of the half that has the gate.
    let user = || sv(&format!("{held}{design}"), &["gate"], &[]);
    let out = linked(&[user(), gate(Lang::Vhdl, all, &["P", "Z"])]);
    assert_eq!(text(&out.ir), format!("{}{want}", order(all)));
    let out = linked(&[user(), gate(Lang::Vhdl, few, &["Z"])]);
    assert_eq!(text(&out.ir), format!("{}{want_few}", order(few)));
    // The half of the instance has the cell with its pad, and the other one without.
    let user = || sv(&format!("{all}{held}{design}"), &["gate"], &[]);
    for halves in [
        [user(), gate(Lang::Vhdl, few, &["Z"])],
        [gate(Lang::Vhdl, few, &["Z"]), user()],
    ] {
        let out = linked(&halves);
        assert_eq!(faults(&out.ir), [""; 0]);
        assert_eq!(text(&out.ir), format!("{}{want}", order(all)));
    }

    let prefix = "use.sv decl: SystemVerilog instance of the VHDL module `gate`:";
    let held = held.replace("\"y\"", "\"z\"");
    let user = sv(&format!("{held}{design}"), &["gate"], &[]);
    assert_eq!(
        refused(&[user, gate(Lang::Vhdl, all, &["P", "Z"])]),
        [format!("RTL0432 {prefix} the module has no port `z`")]
    );
    // The module has the pad itself.
    let user = sv(&format!("{held}{design}"), &["gate"], &[]);
    let got = refused(&[user, gate(Lang::Vhdl, all, &[])]);
    assert_eq!(got.len(), 1);
    assert!(got[0].starts_with("RTL0460"), "{got:?}");
}

/// Modules that instantiate each other across the languages, with the place of an instance that
/// closes the cycle.
#[test]
fn a_cycle_of_instances_is_an_error() {
    let n = 30;
    let mut halves = [String::new(), String::new()];
    let mut calls: [Vec<String>; 2] = Default::default();
    let mut roots: [Vec<String>; 2] = Default::default();
    for k in 0..n {
        let (h, below) = (k % 2, format!("m{}", (k + 1) % n));
        halves[h].extend([format!(
            "library \"{below}\" {{\n}}\nmodule \"m{k}\" {{\n  inst \"{below}\" \"u{k}\" () loc \"f{k}\" 4..5\n}}\n"
        )]);
        calls[h].push(below);
        roots[h].push(format!("m{k}"));
    }
    let make = |lang, h: usize| {
        let calls: Vec<&str> = calls[h].iter().map(String::as_str).collect();
        let roots: Vec<&str> = roots[h].iter().map(String::as_str).collect();
        half(lang, &halves[h], &calls, &roots)
    };
    assert_eq!(
        refused(&[make(Lang::Sv, 0), make(Lang::Vhdl, 1)]),
        [
            "RTL0434 f29: modules instantiate each other without an end: `m0`, `m1`, `m2`, `m3`, \
          `m4`, `m5`, `m6`, `m7`, 22 more, and `m0` again by the instance `u29`"
        ]
    );
}

/// A path that goes through a placeholder twice is a cycle there and none in the real module. One
/// that is a cycle is found after the link.
#[test]
fn combinational_cycles_are_those_of_the_real_modules() {
    let top = "library \"m\" {
  %0 = input \"a\" : i1
  %1 = input \"b\" : i1
  %2 = output \"x\" %0, %1 : i1
  %3 = output \"y\" %0, %1 : i1
}
module \"t\" {
  %0 = input \"i\" : i1
  %1, %2 = inst \"m\" \"u\" (%0, %0) : i1, i1
  output \"o\" %2
}
";
    let real = |x: &str, y: &str| {
        format!(
            "module \"m\" {{\n  %0 = input \"a\" : i1\n  %1 = input \"b\" : i1\n  \
             output \"x\" %{x}\n  output \"y\" %{y}\n}}\n"
        )
    };
    let ring = || {
        let mut half = sv(top, &["m"], &[]);
        let ops = half.ir.ops_of(by_name(&half.ir, "t"));
        let first = ValueId::new(half.ir.op_results(ops[1]).start);
        half.ir.set_arg(ops[1], 1, first).unwrap();
        half
    };
    let half = ring();
    assert_eq!(faults(&half.ir), ["WRD0104"]);
    let straight = linked(&[half, vhdl(&real("0", "1"), &[], &["m"])]);
    assert_eq!(faults(&straight.ir), [""; 0]);
    let crossed = linked(&[ring(), vhdl(&real("1", "0"), &[], &["m"])]);
    assert_eq!(faults(&crossed.ir), ["WRD0104"]);
}

// ----- the placeholder -----

fn port(name: &str, dir: Dir, width: u32) -> CellPort {
    CellPort {
        name: name.to_owned(),
        dir,
        width,
    }
}

/// A placeholder has the ports in their order, and each output reads each input. Every list of
/// ports of one module has its own.
#[test]
fn a_placeholder_reads_every_input() {
    let (mut ir, mut cells) = (WordIr::new(), Cells::new(None));
    let all = vec![
        port("y", Dir::Out, 2),
        port("b", Dir::In, 3),
        port("x", Dir::Out, 1),
        port("a", Dir::In, 1),
    ];
    let first = cells.foreign(&mut ir, "m", all.clone()).unwrap();
    let less = cells.foreign(&mut ir, "m", all[..2].to_vec()).unwrap();
    assert_eq!(cells.foreign(&mut ir, "m", all).unwrap(), first);
    assert_ne!(first, less);
    assert_eq!(
        text(&ir),
        "library \"m#0\" {
  %0 = input \"b\" : i3
  %1 = input \"a\" : i1
  %2 = output \"y\" %0, %1 : i2
  %3 = output \"x\" %0, %1 : i1
}
library \"m#1\" {
  %0 = input \"b\" : i3
  %1 = output \"y\" %0 : i2
}
"
    );
}

/// The rule for names is public: a reader asks it whether a name is one of the other half.
#[test]
fn a_reader_finds_the_names_of_the_other_half() {
    let has = |lang, names: &[&str], name| Names::new(lang, names.iter().copied()).has(name);
    assert!(has(Lang::Sv, &["Sub"], "sub"));
    assert!(has(Lang::Sv, &["Sub", "SUB"], "sub"));
    assert!(has(Lang::Sv, &["Sub"], "\\Sub\\"));
    assert!(!has(Lang::Sv, &["Sub"], "\\sub\\"));
    assert!(has(Lang::Vhdl, &["sub"], "SUB"));
    assert!(has(Lang::Vhdl, &["\\Sub\\"], "Sub"));
    assert!(!has(Lang::Vhdl, &["\\Sub\\"], "sub"));
    assert!(!has(Lang::Vhdl, &[], "sub"));
}

// ----- generated -----

/// A port of the real module, and whether the caller has it when it is an output.
type Spec = (bool, u32, bool);

/// `name` with the case of the letters that `bits` says.
fn recased(name: &str, bits: u32) -> String {
    let each = name.chars().enumerate().map(|(k, c)| {
        if bits >> (k % 32) & 1 == 1 {
            c.to_ascii_uppercase()
        } else {
            c
        }
    });
    each.collect()
}

/// A module with ports of any direction, order and case, called through a placeholder that
/// [`Cells::foreign`] makes. Input `k` is given the constant `k + 1`, and output `k` of the
/// instance is output `k` of the caller. After the link each constant is at the input of its name
/// and each output of the caller is the result of its name. Names are made so that the order of
/// the names is not the order of the ports.
#[test]
fn generated_ports_are_connected_by_name() {
    let port = (any::<bool>(), 1u32..3, any::<bool>());
    let ports = prop::collection::vec(port, 1..20);
    let config = Config {
        cases: 256,
        failure_persistence: None,
        ..Config::default()
    };
    let input = (ports, any::<u64>(), any::<bool>());
    TestRunner::new(config)
        .run(&input, |(ports, seed, caller_is_sv)| {
            check(&ports, seed, caller_is_sv);
            Ok(())
        })
        .unwrap();
}

fn check(ports: &[Spec], seed: u64, caller_is_sv: bool) {
    let mix = |k: usize, salt: u64| {
        let x = (seed ^ salt).wrapping_add(k as u64 + 1);
        (x.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32
    };
    let name = |k: usize| format!("p{}x{k}", char::from(b'a' + (mix(k, 1) % 26) as u8));
    // The real module. Output `k` is the constant `k + 1`.
    let mut real = WordIr::new();
    let m = real.add_module("sub").unwrap();
    for (k, (is_input, width, _)) in ports.iter().enumerate() {
        let (name, width) = (&recased(&name(k), mix(k, 2)), width * 5);
        if *is_input {
            let spec = OpSpec::Input { name, width };
            real.add_op(m, spec, None, None).unwrap();
        } else {
            let value = constant(&mut real, m, k, width);
            let spec = OpSpec::Output { name, value };
            real.add_op(m, spec, None, None).unwrap();
        }
    }
    // The caller.
    let mut order: Vec<usize> = (0..ports.len()).collect();
    order.retain(|k| ports[*k].0 || ports[*k].2);
    order.sort_by_key(|k| mix(*k, 3));
    let (mut ir, mut library) = (WordIr::new(), Cells::new(None));
    let view = order.iter().map(|k| CellPort {
        name: recased(&name(*k), mix(*k, 4)),
        dir: if ports[*k].0 { Dir::In } else { Dir::Out },
        width: ports[*k].1 * 5,
    });
    let held = library.foreign(&mut ir, "SUB", view.collect()).unwrap();
    let top = ir.add_module("top").unwrap();
    let inputs = order.iter().filter(|k| ports[**k].0);
    let args: Vec<ValueId> = inputs
        .map(|k| constant(&mut ir, top, *k, ports[*k].1 * 5))
        .collect();
    let inst = OpSpec::Inst {
        callee: held,
        name: "u",
        args: &args,
    };
    let inst = ir.add_op(top, inst, None, None).unwrap();
    let results: Vec<ValueId> = ir.op_results(inst).map(ValueId::new).collect();
    for (k, value) in order.iter().filter(|k| !ports[**k].0).zip(results) {
        let name = &format!("o{k}");
        ir.add_op(top, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }

    let langs = if caller_is_sv {
        [Lang::Sv, Lang::Vhdl]
    } else {
        [Lang::Vhdl, Lang::Sv]
    };
    let calls = vec![Border {
        name: "SUB".to_owned(),
        ..border(&ir, "SUB#0", "use")
    }];
    let roots = vec![border(&real, "sub", "decl")];
    let out = linked(&[
        Half {
            lang: langs[0],
            ir,
            calls,
            roots: Vec::new(),
        },
        Half {
            lang: langs[1],
            ir: real,
            calls: Vec::new(),
            roots,
        },
    ]);
    let ir = &out.ir;
    assert_eq!(faults(ir), [""; 0]);
    assert_eq!(ir.modules().len(), 2);
    let [have_in, have_out, _] = craft_word::import::ports(ir, by_name(ir, "sub"));
    let number = |name: &str| {
        name.rsplit(['x', 'X'])
            .next()
            .unwrap()
            .parse::<u32>()
            .unwrap()
    };
    let top = by_name(ir, "top");
    let ops = ir.ops_of(top);
    let inst = ops
        .iter()
        .find(|o| ir.op_kind(**o) == OpKind::Inst)
        .unwrap();
    for ((name, _), arg) in have_in.iter().zip(ir.op_args(*inst)) {
        let of: OpId = ir.value_op(arg);
        assert_eq!(ir.const_bits(of).words()[0], number(name) + 1, "{name}");
    }
    let results: BTreeMap<u32, u32> = ir
        .op_results(*inst)
        .zip(have_out.iter().map(|(name, _)| number(name)))
        .collect();
    let [_, outputs, _] = craft_word::import::ports(ir, top);
    let values = ops.iter().filter(|o| ir.op_kind(**o) == OpKind::Output);
    for ((name, _), op) in outputs.iter().zip(values) {
        let of = results[&ir.op_args(*op)[0].raw()];
        assert_eq!(*name, format!("o{of}"));
    }
}

/// The number `k + 1`.
fn constant(ir: &mut WordIr, m: WModuleId, k: usize, width: u32) -> ValueId {
    let bits = Bits::from_words(width, &[u32::try_from(k).unwrap() + 1]).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// A chain of modules that changes the language at each level needs no stack.
#[test]
fn a_deep_chain_is_linked() {
    let n = 50_000;
    let mut irs = [WordIr::new(), WordIr::new()];
    let mut calls = [Vec::new(), Vec::new()];
    let mut roots = [Vec::new(), Vec::new()];
    let edge = |name: String, module| Border {
        name,
        module,
        at: Location::Span {
            file: String::new(),
            start: 0,
            end: 0,
        },
        refused: Vec::new(),
        defaults: BTreeSet::new(),
        left_out: BTreeSet::new(),
    };
    for k in 0..n {
        let (h, name) = (k % 2, format!("m{k}"));
        let m = irs[h].add_module(&name).unwrap();
        roots[h].push(edge(name, m));
        if k + 1 < n {
            let below = format!("m{}", k + 1);
            let callee = irs[h].add_library_module(&below).unwrap();
            let (name, args) = ("u", &[][..]);
            let inst = OpSpec::Inst { callee, name, args };
            irs[h].add_op(m, inst, None, None).unwrap();
            calls[h].push(edge(below, callee));
        }
    }
    let mut all = irs.into_iter().zip(calls).zip(roots);
    let mut next = |lang| {
        let ((ir, calls), roots) = all.next().unwrap();
        Half {
            lang,
            ir,
            calls,
            roots,
        }
    };
    let out = linked(&[next(Lang::Sv), next(Lang::Vhdl)]);
    let names = out.ir.modules().into_iter().enumerate();
    for (k, m) in names {
        assert_eq!(out.ir.module_name(m), format!("m{}", n - 1 - k));
    }
    assert_eq!(out.modules[0][&WModuleId::new(0)].raw(), 49_999);
}
