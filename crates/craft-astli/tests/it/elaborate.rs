//! What a request gives: the tops, the names, the findings with their places and the refusals.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_astli::{
    DEFAULT, Elaborated, Failure, Finding, IGNORED, Library, Options, Place, SKIPPED, Severity,
    Top, UNCLOSED, UNDRIVEN, elaborate,
};
use craft_frontend::exchange::bundle::CompilationUnit;
use craft_frontend::rtl::{Rtl, RtlInput};
use craft_word::{OpKind, StrId, ValueId, WordIr};

/// The options of a synthesis read.
pub(crate) const READ: Options = Options {
    translate_off: true,
    synthesis_define: true,
};

pub(crate) fn rtl(sources: &[(&str, &str)]) -> Rtl {
    of_unit(CompilationUnit::PerFile, sources)
}

/// The sources as `unit` says.
pub(crate) fn of_unit(unit: CompilationUnit, sources: &[(&str, &str)]) -> Rtl {
    let owned = |(path, text): &(&str, &str)| ((*path).to_owned(), (*text).to_owned());
    Rtl::new(RtlInput {
        sources: sources.iter().map(owned).collect(),
        headers: vec![(
            "inc/width.svh".to_owned(),
            "`define TWICE(x) (2 * (x))\n".to_owned(),
        )],
        include_dirs: vec!["inc".to_owned()],
        defines: vec![("WIDTH".to_owned(), Some("3".to_owned()))],
        unit,
    })
    .unwrap()
}

/// The result for one source `t.sv` with the top `t`.
pub(crate) fn one(text: &str) -> Result<Elaborated, Failure> {
    let top = Top {
        name: "t",
        parameters: &[],
    };
    elaborate(&rtl(&[("t.sv", text)]), READ, &[top], Library::default())
}

pub(crate) fn print(ir: &WordIr) -> String {
    let text = craft_word::print(ir, &craft_db::Design::new());
    let lines = text.lines();
    lines
        .map(|line| line.split(" loc ").next().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text of a place in `text`.
fn at<'a>(text: &'a str, place: &Place) -> &'a str {
    assert_eq!(place.path, "t.sv");
    &text[place.start as usize..place.end as usize]
}

fn request(result: Result<Elaborated, Failure>) -> String {
    match result {
        Err(Failure::Request(why)) => why,
        other => panic!("{other:?}"),
    }
}

const PAIR: &str = "
module leaf #(parameter int W = 1) (input logic [W-1:0] a, output logic [W-1:0] y);
  assign y = ~a;
endmodule
module t #(parameter int W = 2) (input logic [W-1:0] a, output logic [W-1:0] y, z, output logic v);
  leaf #(.W(W)) one (.a, .y(y));
  leaf #(.W(W)) two (.a(y), .y(z));
  leaf three (.a(a[0]), .y(v));
endmodule
";

#[test]
fn a_definition_with_two_parameter_sets_gives_a_module_and_a_copy() {
    let done = one(PAIR).unwrap();
    let names: Vec<&str> = done
        .ir
        .modules()
        .into_iter()
        .map(|m| done.ir.module_name(m))
        .collect();
    assert_eq!(names, ["leaf", "leaf_1", "t"]);
    assert_eq!(done.ir.module_name(done.tops[0]), "t");
    assert_eq!(done.tops.len(), 1);
    let links = [("leaf_1".to_owned(), "leaf".to_owned())];
    assert_eq!(done.parameter_sets, links);
    let text = print(&done.ir);
    assert!(text.contains("inst \"leaf\" \"one\""), "{text}");
    assert!(text.contains("inst \"leaf\" \"two\""), "{text}");
    assert!(text.contains("inst \"leaf_1\" \"three\""), "{text}");
}

#[test]
fn a_parameter_of_a_top_is_set_by_name() {
    let rtl = rtl(&[("t.sv", PAIR)]);
    let run = |name: &str, value: &str| {
        let parameters = [(name.to_owned(), value.to_owned())];
        let top = Top {
            name: "t",
            parameters: &parameters,
        };
        elaborate(&rtl, READ, &[top], Library::default())
    };
    let text = print(&run("W", "5").unwrap().ir);
    assert!(text.contains("input \"a\" : i5"), "{text}");
    assert_eq!(
        request(run("V", "5")),
        "the parameter `V` of `t` is not declared"
    );
    assert_eq!(
        request(run("W", "five")),
        "the parameter `W` of `t` does not take `five`"
    );
}

#[test]
fn a_request_that_does_not_fit_the_sources_is_refused() {
    let top = |name| Top {
        name,
        parameters: &[],
    };
    assert_eq!(
        request(elaborate(
            &rtl(&[("t.sv", PAIR)]),
            READ,
            &[top("u")],
            Library::default()
        )),
        "no source declares the module `u`"
    );
    let entity = (
        "work".to_owned(),
        "e.vhd".to_owned(),
        "entity e is end;".to_owned(),
    );
    let vhdl = Rtl::new_vhdl(vec![entity]).unwrap();
    assert_eq!(
        request(elaborate(&vhdl, READ, &[top("e")], Library::default())),
        "the sources hold VHDL"
    );
}

#[test]
fn headers_and_defines_reach_every_source() {
    let done = one("`include \"width.svh\"
module t (input logic [`TWICE(`WIDTH)-1:0] a, output logic y);
  assign y = ^a;
endmodule
")
    .unwrap();
    let text = print(&done.ir);
    assert!(text.contains("input \"a\" : i6"), "{text}");
    assert!(text.contains("xor_r"), "{text}");
}

#[test]
fn an_op_has_the_place_of_its_expression() {
    let text = "module t (input logic [3:0] a, b, output logic [3:0] y);
  assign y = a * b;
endmodule
";
    let done = one(text).unwrap();
    let mut ops = done.ir.ops_of(done.tops[0]).into_iter();
    let mul = ops.find(|op| done.ir.op_kind(*op) == OpKind::Mul).unwrap();
    let span = done.ir.op_span(mul).unwrap();
    assert_eq!(span.file, "t.sv");
    assert_eq!(&text[span.start as usize..span.end as usize], "a * b");
}

#[test]
fn what_is_left_out_and_what_is_undriven_is_found() {
    let text = "module t (input logic clk, output logic [3:0] y);
  logic q = 1'b0;
  logic [3:0] a;
  assign a[1:0] = 2'b01;
  assign y = {a[3:1], q};
  always_ff @(posedge clk) q <= ~q;
endmodule
";
    let done = one(text).unwrap();
    let found: Vec<_> = done
        .findings
        .iter()
        .filter(|f| [UNDRIVEN, IGNORED].contains(&f.code))
        .map(|f| (f.severity, f.code, f.message.as_str(), at(text, &f.place)))
        .collect();
    assert_eq!(
        found,
        [
            (
                Severity::Note,
                IGNORED,
                "the initial value of `q` has no effect on the bits that are written",
                "q"
            ),
            (
                Severity::Warning,
                UNDRIVEN,
                "nothing drives the bits 2 to 3 of `a`",
                "a[3:1]"
            ),
        ]
    );
}

/// `r` keeps its initial value in the bits that nothing writes.
#[test]
fn an_initial_value_drives_the_bits_that_nothing_writes() {
    let text = "module t (input logic clk, d, output logic [3:0] y);
  logic [3:0] r = 4'hA;
  always_ff @(posedge clk) r[0] <= d;
  assign y = r;
endmodule
";
    let done = one(text).unwrap();
    let printed = print(&done.ir);
    assert!(printed.contains("const 0x5 : i3"), "{printed}");
    assert!(!printed.contains("undef"), "{printed}");
    let found: Vec<_> = done.findings.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(
        found,
        ["the initial value of `r` has no effect on the bits that are written"]
    );
}

/// `d` declares its own value, and `n` is a net, which floats.
#[test]
fn an_open_input_that_is_a_variable_reads_its_default() {
    let text = "typedef struct { bit [1:0] a = 2'b10; logic b; } s_t;
module leaf (
  input var bit [1:0] v, input var s_t s, input var bit d = 1'b1, input bit n,
  output logic [6:0] y
);
  assign y = {v, s.a, s.b, d, n};
endmodule
module t (output logic [6:0] y);
  leaf u (.v(), .y);
endmodule
";
    let done = one(text).unwrap();
    let found: Vec<_> = done
        .findings
        .iter()
        .map(|f| (f.severity, f.code, f.message.as_str(), at(text, &f.place)))
        .collect();
    let u = "leaf u (.v(), .y)";
    assert_eq!(
        found,
        [
            (
                Severity::Note,
                DEFAULT,
                "nothing drives the port `s` of `u`; it reads the default value of its type",
                u
            ),
            (
                Severity::Note,
                DEFAULT,
                "nothing drives the port `v` of `u`; it reads the default value of its type",
                u
            ),
            (
                Severity::Warning,
                UNDRIVEN,
                "nothing drives the four-state bits of the port `s` of `u`",
                u
            ),
            (
                Severity::Warning,
                UNDRIVEN,
                "nothing drives the port `n` of `u`",
                u
            ),
        ]
    );
}

#[test]
fn an_attribute_is_found_as_ignored() {
    let text = "module t (input logic clk, d, output logic q);
  (* keep = 1 *) logic r;
  (* mark, other *) always_ff @(posedge clk) r <= d;
  assign q = r;
endmodule
";
    let done = one(text).unwrap();
    let found: Vec<_> = done
        .findings
        .iter()
        .map(|f| (f.severity, f.code, f.message.as_str(), at(text, &f.place)))
        .collect();
    let ignored = |severity, message, text| (severity, IGNORED, message, text);
    assert_eq!(
        found,
        [
            ignored(
                Severity::Warning,
                "the attribute `keep = 1` has no effect",
                "keep = 1"
            ),
            ignored(Severity::Note, "the attribute `mark` has no effect", "mark"),
            ignored(
                Severity::Note,
                "the attribute `other` has no effect",
                "other"
            ),
        ]
    );
}

#[test]
fn an_undefined_bit_of_a_reset_value_is_zero_with_a_note() {
    let done = one("module t (input logic clk, rst_n, d, output logic [1:0] q);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 2'b1x;
    else q <= {d, d};
endmodule
")
    .unwrap();
    let notes: Vec<&str> = done.findings.iter().map(|f| f.message.as_str()).collect();
    assert!(
        notes.contains(&"undefined bits of the reset value of `q` are 0"),
        "{notes:?}"
    );
    let text = print(&done.ir);
    assert!(text.contains("const 0x2 : i2"), "{text}");
}

/// A register that resets to an input, in two instances of a module between it and the top.
fn reset_to_an_input(first: &str, second: &str) -> String {
    format!(
        "module leaf (input logic clk, rst_n, input logic [3:0] init, d, output logic [3:0] q);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= init;
    else q <= d;
endmodule
module mid (input logic clk, rst_n, input logic [3:0] init, d, output logic [3:0] q);
  leaf u (.clk, .rst_n, .init(init ^ 4'h1), .d, .q);
endmodule
module t (input logic clk, rst_n, input logic [3:0] d, output logic [3:0] a, b);
  mid u_a (.clk, .rst_n, .init({first}), .d, .q(a));
  mid u_b (.clk, .rst_n, .init({second}), .d, .q(b));
endmodule
"
    )
}

#[test]
fn a_reset_to_an_input_is_constant_when_every_instance_gives_the_same() {
    let done = one(&reset_to_an_input("4'h8", "4'd8")).unwrap();
    let text = print(&done.ir);
    assert!(text.contains("const 0x9 : i4"), "{text}");

    for other in ["4'h7", "d"] {
        let text = reset_to_an_input("4'h8", other);
        let Err(Failure::Sources(all)) = one(&text) else {
            panic!("the instances do not agree");
        };
        let found: Vec<_> = all
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(|f| (f.message.as_str(), at(&text, &f.place)))
            .collect();
        let message =
            "astli does not lower an asynchronous reset to a value that is no constant to hardware";
        let register = "if (!rst_n) q <= init;\n    else q <= d;";
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, message);
        assert!(found[0].1.contains(register), "{found:?}");
    }
}

#[test]
fn every_unsupported_construct_is_named_at_its_place() {
    let text = "interface bus;
  logic a;
endinterface
module leaf (bus b, ref logic r, output logic y);
  assign y = b.a;
endmodule
module t (input logic a, output logic y);
  bus u_bus ();
  assign u_bus.a = a;
  logic r;
  leaf u (.b(u_bus), .r(r), .y(y));
endmodule
";
    let Err(Failure::Unsupported(all)) = one(text) else {
        panic!("a port without a direction is not supported");
    };
    let found: Vec<_> = all
        .iter()
        .map(|u| (u.construct.as_str(), at(text, &u.place)))
        .collect();
    let instance = "leaf u (.b(u_bus), .r(r), .y(y))";
    assert_eq!(
        found,
        [
            ("the `inout` port `b.a`", "a"),
            ("the `ref` port `r`", "r"),
            ("the port `r` of `u`, which is no output", instance),
        ]
    );
}

/// Nothing connects the interface port of a top, so it has the signals of its modport, with the
/// parameters of the interface at their defaults.
#[test]
fn an_interface_port_of_a_top_is_the_ports_of_its_modport() {
    let text = "interface bus #(parameter int W = 4) (input logic clk);
  logic valid, ready;
  logic [W-1:0] data;
  modport src (output valid, data, input ready);
  modport dst (input valid, data, output ready);
endinterface
module pass (bus.dst in, bus.src out);
  assign out.valid = in.valid;
  assign out.data = ~in.data;
  assign in.ready = out.ready;
endmodule
module t (bus.dst in[2], bus.src out);
  pass u (.in(in[1]), .out(out));
  assign in[0].ready = in[1].valid;
endmodule
";
    let Elaborated { ir, tops, .. } = one(text).unwrap();
    let ports: Vec<String> = ir
        .ops_of(tops[0])
        .iter()
        .filter_map(|op| {
            let (dir, value) = match ir.op_kind(*op) {
                OpKind::Input => ("in", ValueId::new(ir.op_results(*op).start)),
                OpKind::Output => ("out", ir.op_args(*op)[0]),
                _ => return None,
            };
            let name = ir.str(StrId::new(ir.op_attr(*op)[0]));
            Some(format!("{dir} {name} {}", ir.value_width(value)))
        })
        .collect();
    assert_eq!(
        ports,
        [
            "in in[0].valid 1",
            "in in[0].data 4",
            "in in[1].valid 1",
            "in in[1].data 4",
            "in out.ready 1",
            "out in[0].ready 1",
            "out in[1].ready 1",
            "out out.valid 1",
            "out out.data 4",
        ],
        "{}",
        print(&ir)
    );
}

#[test]
fn an_error_of_the_sources_is_given_with_its_place() {
    let text = "module t (output logic y);
  assign y = nothing;
endmodule
";
    let Err(Failure::Sources(all)) = one(text) else {
        panic!("an undeclared name is an error");
    };
    let first = all.iter().find(|f| f.severity == Severity::Error).unwrap();
    assert_eq!(first.code, "undeclared-name");
    assert_eq!(at(text, &first.place), "nothing");
}

/// The grammar of `astli` keeps such text and only warns of it.
#[test]
fn text_that_is_not_parsed_is_an_error() {
    let text = "module t (input logic a, output logic y);
  assign y = a;
  + begin
    a;
  end
endmodule
";
    let Err(Failure::Sources(all)) = one(text) else {
        panic!("a part of the module would be left out");
    };
    let errors: Vec<_> = all
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .map(|f| f.code)
        .collect();
    assert_eq!(errors, ["not-parsed"]);
}

#[test]
fn a_net_with_two_drivers_is_unsupported() {
    let text = "module t (input logic a, b, output wire y);
  assign y = a;
  assign y = b;
endmodule
";
    let Err(Failure::Unsupported(all)) = one(text) else {
        panic!("the Word IR has no resolution");
    };
    let found: Vec<_> = all
        .iter()
        .map(|u| (u.construct.as_str(), at(text, &u.place)))
        .collect();
    assert_eq!(found, [("two drivers of bit 0 of `y`", "y")]);
}

/// Two assignments that give a net one constant are one driver; two constants are two.
#[test]
fn a_net_that_is_given_a_constant_twice_has_one_driver() {
    let text = "module t (output wire [3:0] y);
  assign y = 4'd5;
  assign y = 4'd5;
endmodule
";
    let done = one(text).unwrap();
    let found: Vec<_> = done
        .findings
        .iter()
        .map(|f| (f.severity, f.code, f.message.as_str()))
        .collect();
    let message = "an assignment repeats the constant that drives `y`";
    assert_eq!(found, [(Severity::Note, IGNORED, message)]);
    let y = crate::rows::run(&done.ir, done.tops[0], &[]);
    assert_eq!(y, 5, "{}", print(&done.ir));

    let other = text.replacen("4'd5", "4'd4", 1);
    assert!(matches!(one(&other), Err(Failure::Unsupported(_))));
}

/// Each element of an unpacked port is a port of its own.
#[test]
fn the_leaves_of_a_port_are_connected_in_order() {
    let done = one("module leaf (output logic [1:0] y [2]);
  assign y[0] = 2'd1;
  assign y[1] = 2'd2;
endmodule
module t (output logic [1:0] y [2]);
  leaf u (.y);
endmodule
")
    .unwrap();
    let text = print(&done.ir);
    let top = "
  %0, %1 = inst \"leaf\" \"u\" () : i2, i2
  %2 = concat %1, %0 : i4
  %3 = extract %2, 0 : i2
  output \"y[0]\" %3
  %4 = extract %2, 2 : i2
  output \"y[1]\" %4
";
    assert!(text.contains(top), "{text}");
}

#[test]
fn a_port_of_one_bit_keeps_that_it_has_a_range() {
    let done = one(
        "module t (input logic [0:0] a, input logic b, output logic [0:0] y);
  assign y = a & b;
endmodule
",
    )
    .unwrap();
    let text = print(&done.ir);
    assert!(text.contains("input \"a\" vector : i1"), "{text}");
    assert!(text.contains("input \"b\" : i1"), "{text}");
    assert!(text.contains("output \"y\" vector"), "{text}");
}

/// The parameter masks the input `y`, so nothing reads it: an op that keeps it could close a
/// cycle through the instance that drives `y`.
#[test]
fn a_constant_that_decides_an_op_leaves_out_its_other_operand() {
    let done = one(
        "module t #(parameter bit THROUGH = 0) (input logic a, y, output logic b);
  assign b = a | (THROUGH & y);
endmodule
",
    )
    .unwrap();
    let text = print(&done.ir);
    assert!(text.contains("= input \"y\""), "{text}");
    assert!(text.contains("%4 = or %0, %3 : i1"), "{text}");
    assert_eq!(text.matches("%1").count(), 1, "{text}");
}

/// One bit of a word drives the next.
#[test]
fn bits_of_one_word_that_depend_on_each_other_are_no_cycle() {
    let done = one("module t (input logic a, s, output logic [3:0] y);
  always_comb begin
    y[0] = a;
    y[1] = s ? y[0] : 1'b0;
    y[2] = ~y[1];
    y[3] = y[2] & a;
  end
  logic [1:0] w;
  assign w = {w[0], a};
endmodule
")
    .unwrap();
    let report = craft_word::verify(
        &done.ir,
        &craft_db::DpRegionTable::default(),
        &craft_word::VerifyOptions::structural(100),
    );
    assert!(report.diags.is_empty(), "{:?}", report.diags);
}

/// `w` is another name of `v`, whose upper bit is made of the lower one of `w`.
#[test]
fn another_name_of_logic_closes_no_cycle() {
    let done = one("module t (input logic a, output logic [1:0] y);
  logic [1:0] v, w;
  assign w = v;
  assign v = {~w[0], a};
  assign y = {w[1], v[0]};
endmodule
")
    .unwrap();
    let report = craft_word::verify(
        &done.ir,
        &craft_db::DpRegionTable::default(),
        &craft_word::VerifyOptions::structural(100),
    );
    assert!(report.diags.is_empty(), "{:?}", report.diags);
}

/// The register keeps its value by the name `now`, which is also read in parts. The value it
/// keeps is its output, so that `ff_extract` finds the enable.
#[test]
fn another_name_of_a_register_is_its_output() {
    let done = one(
        "module t (input logic clk, up, input logic [3:0] a, output logic [3:0] y);
  logic [3:0] q, now, next;
  assign now = q;
  always_comb begin
    next = now;
    if (up) next = {now[1:0], a[1:0]};
  end
  always_ff @(posedge clk) q <= next;
  assign y = {now[3:2], a[3:2]};
endmodule
",
    )
    .unwrap();
    let ir = &done.ir;
    let ops = ir.ops_of(done.tops[0]);
    let of = |kind| ops.iter().copied().find(|op| ir.op_kind(*op) == kind);
    let output = craft_word::ValueId::new(ir.op_results(of(OpKind::Reg).unwrap()).start);
    let kept = ir.op_args(of(OpKind::Mux).unwrap())[2];
    assert_eq!(kept, output, "{}", print(ir));
}

#[test]
fn the_result_is_the_same_on_one_thread_and_on_many() {
    let modules: Vec<String> = (0..40)
        .map(|i| {
            format!(
                "module m{i} (input logic [7:0] a, output logic [7:0] y);
  assign y = a + 8'd{i};
endmodule
"
            )
        })
        .collect();
    let calls: Vec<String> = (0..40)
        .map(|i| format!("  m{i} u{i} (.a, .y(y[{i}]));\n"))
        .collect();
    let text = format!(
        "{}module t (input logic [7:0] a, output logic [39:0][7:0] y);\n{}endmodule\n",
        modules.concat(),
        calls.concat()
    );
    let on = |threads| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build();
        pool.unwrap()
            .install(|| craft_word::print(&one(&text).unwrap().ir, &craft_db::Design::new()))
    };
    let single = on(1);
    assert!(single.contains("module \"m39\""), "{single}");
    assert_eq!(single, on(7));
}

/// The result for `sources` with the top `t`.
fn all(unit: CompilationUnit, sources: &[(&str, &str)]) -> Result<Elaborated, Failure> {
    let top = Top {
        name: "t",
        parameters: &[],
    };
    elaborate(&of_unit(unit, sources), READ, &[top], Library::default())
}

/// The errors as path, code and text of the place.
fn errors<'a>(
    result: Result<Elaborated, Failure>,
    sources: &'a [(&str, &str)],
) -> Vec<(String, &'static str, &'a str)> {
    let Err(Failure::Sources(all)) = result else {
        panic!("{result:?}");
    };
    let errors = all.into_iter().filter(|f| f.severity == Severity::Error);
    let shown = errors.map(|f| {
        let (_, text) = sources.iter().find(|(p, _)| *p == f.place.path).unwrap();
        let text = &text[f.place.start as usize..f.place.end as usize];
        (f.place.path, f.code, text)
    });
    shown.collect()
}

/// IEEE 1800-2023, 3.12.1 and 22.2: a macro, a directive and a declaration outside every module
/// hold for the files after it, in the order of the sources.
#[test]
fn the_files_of_one_unit_see_what_is_before_them() {
    let sources = [
        (
            "z.sv",
            "`define STEP(x) (x + 1)
typedef logic [3:0] word_t;
function automatic word_t twice(word_t x);
  return x << 1;
endfunction
",
        ),
        (
            "p.sv",
            "package p;\n  localparam int N = 2;\nendpackage\nimport p::*;\n",
        ),
        (
            "t.sv",
            "module t (input word_t a, output word_t [N-1:0] y);
  assign y[0] = twice(a);
  assign y[1] = `STEP(a);
endmodule
",
        ),
    ];
    let done = all(CompilationUnit::Single, &sources).unwrap();
    let together: String = sources.iter().map(|(_, text)| *text).collect();
    assert_eq!(print(&done.ir), print(&one(&together).unwrap().ir));
    assert!(matches!(
        all(CompilationUnit::PerFile, &sources),
        Err(Failure::Sources(_))
    ));
    // The order counts: here the macro comes after its use.
    let late = [sources[2], sources[1], sources[0]];
    let found = errors(all(CompilationUnit::Single, &late), &late);
    let first = ("t.sv".to_owned(), "undefined-macro", "`STEP(a)");
    assert!(found.contains(&first), "{found:?}");
}

#[test]
fn a_directive_holds_for_the_files_after_it() {
    let sources = [
        ("a.sv", "`default_nettype none\n"),
        (
            "t.sv",
            "module t (input logic a, output logic y);\n  assign w = a;\n  assign y = w;\nendmodule\n",
        ),
    ];
    assert!(all(CompilationUnit::PerFile, &sources).is_ok());
    let found = errors(all(CompilationUnit::Single, &sources), &sources);
    let place = |code| ("t.sv".to_owned(), code, "w");
    assert!(found.contains(&place("undeclared-name")), "{found:?}");
}

/// A finding is in its own file, and one in the text of a macro of another file is at the call.
#[test]
fn a_finding_of_one_unit_has_its_own_file() {
    let sources = [
        ("a.sv", "`define PART open\nmodule n; logic x; endmodule\n"),
        (
            "t.sv",
            "module t (input logic a, output logic y, z);
  logic open;
  assign y = a & `PART;
  assign z = a & nowhere;
endmodule
",
        ),
    ];
    let found = errors(all(CompilationUnit::Single, &sources), &sources);
    assert_eq!(found, [("t.sv".to_owned(), "undeclared-name", "nowhere")]);
    let good = sources[1].1.replace("nowhere", "a");
    let done = all(CompilationUnit::Single, &[sources[0], ("t.sv", &good)]).unwrap();
    let undriven: Vec<_> = done
        .findings
        .iter()
        .filter(|f| f.code == UNDRIVEN)
        .map(|f| at(&good, &f.place))
        .collect();
    assert_eq!(undriven, ["`PART"]);
}

/// A chain of 4,000 assignments is one value of that depth: the walks keep their own stack.
#[test]
fn a_deep_chain_needs_no_deep_stack() {
    let steps: Vec<String> = (0..4000)
        .map(|i| format!("    if (s == 12'd{i}) y = ~y;\n"))
        .collect();
    let text = format!(
        "module t (input logic [11:0] s, input logic a, output logic y);
  always_comb begin
    y = a;
{}  end
endmodule
",
        steps.concat()
    );
    let thread = std::thread::Builder::new().stack_size(512 * 1024);
    let done = thread.spawn(move || one(&text).map(|d| print(&d.ir).matches("mux").count()));
    let muxes = done.unwrap().join().unwrap().unwrap();
    assert_eq!(muxes, 4000);
}

/// The findings of a kind with the text of their places.
fn found<'a>(text: &'a str, all: &[Finding], code: &str) -> Vec<(&'a str, Severity)> {
    let of_code = all.iter().filter(|f| f.code == code);
    of_code.map(|f| (at(text, &f.place), f.severity)).collect()
}

#[test]
fn a_region_that_a_comment_takes_out_is_not_read() {
    // A string is no comment, a region holds text that is no SystemVerilog (an open comment
    // and half a string), and only its own format ends it.
    let text = "module t (input logic a, output logic y, z);
  localparam S = \"// pragma translate_off\";
  // synthesis\ttranslate_off  for the simulator
  assign y = 1'b0; /* é \"
  // pragma translate_on
  // synthesis translate_on
  assign y = a; /* synthesis translate_off */ assign z = 1'b1; /* synthesis translate_on */
  // pragma translate_offset
  logic nothing;
  assign z = a & nothing;
endmodule
";
    let read = one(text).unwrap();
    assert_eq!(
        found(text, &read.findings, SKIPPED),
        [
            (
                "// synthesis\ttranslate_off  for the simulator
  assign y = 1'b0; /* é \"
  // pragma translate_on
  // synthesis translate_on",
                Severity::Note
            ),
            (
                "/* synthesis translate_off */ assign z = 1'b1; /* synthesis translate_on */",
                Severity::Note
            ),
        ]
    );
    // What follows a region keeps its place.
    let undriven: Vec<_> = read
        .findings
        .iter()
        .filter(|f| f.code == UNDRIVEN)
        .collect();
    assert_eq!(undriven.len(), 1, "{undriven:?}");
    assert!(undriven[0].message.contains("nothing"), "{undriven:?}");
    let line = text[..undriven[0].place.start as usize].lines().count();
    assert!((9..=10).contains(&line), "line {line}");
}

#[test]
fn a_region_with_no_end_is_an_error_at_its_start() {
    let text = "module t (output logic y);\n  // pragma translate_off\nendmodule\n// synthesis translate_on\n";
    let Err(Failure::Sources(all)) = one(text) else {
        panic!("a result for a region that never ends");
    };
    assert_eq!(
        found(text, &all, UNCLOSED),
        [("// pragma translate_off", Severity::Error)]
    );
}

#[test]
fn a_region_of_a_header_is_skipped_only_with_the_option() {
    let input = RtlInput {
        sources: vec![(
            "t.sv".to_owned(),
            "`include \"w.svh\"\nmodule t (output logic [`W-1:0] y);\n  assign y = '0;\nendmodule\n"
                .to_owned(),
        )],
        headers: vec![(
            "inc/w.svh".to_owned(),
            "`define W 2\n// synthesis translate_off\n`undef W\n`define W 7\n// synthesis translate_on\n"
                .to_owned(),
        )],
        include_dirs: vec!["inc".to_owned()],
        defines: vec![],
        unit: CompilationUnit::PerFile,
    };
    let rtl = Rtl::new(input).unwrap();
    let top = Top {
        name: "t",
        parameters: &[],
    };
    for (translate_off, width) in [(true, "i2"), (false, "i7")] {
        let read = {
            let options = Options {
                translate_off,
                ..READ
            };
            elaborate(&rtl, options, &[top], Library::default()).unwrap()
        };
        let text = print(&read.ir);
        assert!(text.contains(&format!(" : {width}")), "{text}");
        let of_header = read.findings.iter().filter(|f| f.place.path == "inc/w.svh");
        assert_eq!(of_header.count(), usize::from(translate_off));
    }
}

#[test]
fn synthesis_is_defined_by_the_option_and_a_define_of_the_sources_wins() {
    let text = "`ifndef SYNTHESIS\n`define SYNTHESIS 3\n`endif\nmodule t (output logic [`SYNTHESIS:0] y);\n  assign y = '0;\nendmodule\n";
    let top = Top {
        name: "t",
        parameters: &[],
    };
    for (synthesis_define, given, width) in [
        (true, None, "i2"),
        (false, None, "i4"),
        (true, Some("6"), "i7"),
    ] {
        let define = |value: &str| ("SYNTHESIS".to_owned(), Some(value.to_owned()));
        let rtl = Rtl::new(RtlInput {
            sources: vec![("t.sv".to_owned(), text.to_owned())],
            headers: vec![],
            include_dirs: vec![],
            defines: given.map(define).into_iter().collect(),
            unit: CompilationUnit::PerFile,
        })
        .unwrap();
        let options = Options {
            synthesis_define,
            ..READ
        };
        let printed = print(
            &elaborate(&rtl, options, &[top], Library::default())
                .unwrap()
                .ir,
        );
        assert!(printed.contains(&format!(" : {width}")), "{printed}");
    }
}
