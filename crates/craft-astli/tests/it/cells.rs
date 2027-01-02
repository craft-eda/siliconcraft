//! Modules that stand for library cells: by name, as an `extern` module and by a black box.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_api::diag::{Diagnostic, Location};
use craft_astli::{Elaborated, Failure, Library, Severity, Top, elaborate};
use craft_db::LibSet;
use craft_frontend::cells::BlackBox;
use craft_frontend::exchange::bundle::CompilationUnit;
use craft_frontend::rtl::Rtl;

use crate::elaborate::{READ, of_unit, print, rtl};
use crate::libs::{cell, entry, library};

/// The cells, sorted by name, each with its pins sorted by name.
fn libs() -> LibSet {
    library(vec![
        cell("ESD", "A:i P[0]:p P[1]:p Y:o"),
        cell("GAP", "A[0]:i A[2]:i Y:o"),
        cell("HA", "A:i B:i CO:o S:o"),
        cell("MEM", "A[0]:i A[1]:i CLK:c Q[0]:o Q[1]:o VDD:v"),
        cell("NAND2", "A:i B:i VDD:v Y:o"),
        cell("PAD", "IO:p Y:o"),
        cell("leaf_1", "A:i Y:o"),
    ])
}

/// The result for one source `t.sv` with the top `t`.
pub(crate) fn run(text: &str, black_boxes: &[BlackBox]) -> Result<Elaborated, Failure> {
    run_all(&rtl(&[("t.sv", text)]), black_boxes)
}

/// The result for `rtl` with the top `t`.
fn run_all(rtl: &Rtl, black_boxes: &[BlackBox]) -> Result<Elaborated, Failure> {
    let top = Top {
        name: "t",
        parameters: &[],
    };
    let libs = libs();
    let library = Library {
        libs: Some(&libs),
        black_boxes,
    };
    elaborate(rtl, READ, &[top], library)
}

fn word(text: &str, black_boxes: &[BlackBox]) -> String {
    let done = run(text, black_boxes).unwrap();
    assert_eq!(done.unused, []);
    assert_eq!(done.findings, []);
    print(&done.ir)
}

/// The refusals of modules that stand for cells: the code, the text of the place and the message.
fn refused(text: &str, black_boxes: &[BlackBox]) -> Vec<String> {
    let Err(Failure::Cells(all)) = run(text, black_boxes) else {
        panic!("{:?}", run(text, black_boxes));
    };
    all.iter().map(|d| say(text, d)).collect()
}

pub(crate) fn say(text: &str, d: &Diagnostic) -> String {
    let at = match d.locations.first() {
        Some(Location::Span { file, start, end }) => {
            assert_eq!(file, "t.sv");
            let at = |offset: u64| usize::try_from(offset).unwrap();
            &text[at(*start)..at(*end)]
        }
        _ => "-",
    };
    format!("{} {at}: {}", d.code().as_str(), d.message)
}

const MEM: &str = "sc.word 1
library \"MEM\" {
  %0 = input \"A\" : i2
  %1 = input \"CLK\" : i1
  %2 = output \"Q\" : i2
}
module \"t\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = inst \"MEM\" \"u\" (%1, %0) : i2
  output \"q\" %2
}";

#[test]
fn an_undeclared_module_is_the_cell_of_its_name() {
    // The pins of a bus are one port, and the supply is none.
    let text = "module t (input logic clk, input logic [1:0] a, output logic [1:0] q);
      MEM u (.CLK(clk), .A(a), .Q(q));
    endmodule";
    assert_eq!(word(text, &[]), MEM);
}

#[test]
fn an_extern_module_is_the_cell_of_its_name() {
    let text = "extern module MEM (input logic [1:0] A, input logic CLK, output logic [1:0] Q);
    module t (input logic clk, input logic [1:0] a, output logic [1:0] q);
      MEM u (.CLK(clk), .A(a), .Q(q));
    endmodule";
    assert_eq!(word(text, &[]), MEM);
    // Its own order of ports holds, and so do connections by position to it.
    let text = "extern module NAND2 (output logic Y, input logic B, A);
    module t (input logic a, b, output logic y);
      NAND2 u (y, b, a);
    endmodule";
    let ir = word(text, &[]);
    assert!(
        ir.contains("%2 = inst \"NAND2\" \"u\" (%1, %0) : i1"),
        "{ir}"
    );
}

#[test]
fn an_extern_module_without_a_fitting_cell_is_refused() {
    let with = |module: &str, instance: &str| {
        format!(
            "extern module {module};\nmodule t (input logic a, output logic y);\n {instance}\nendmodule"
        )
    };
    let none = with(
        "SRAM (input logic A, output logic Y)",
        "SRAM u (.A(a), .Y(y));",
    );
    assert_eq!(
        refused(&none, &[]),
        [
            "RTL0444 SRAM: the `extern` module `SRAM` stands for no library cell: the loaded library set has no cell of its name"
        ]
    );
    let top = Top {
        name: "t",
        parameters: &[],
    };
    match elaborate(&rtl(&[("t.sv", &none)]), READ, &[top], Library::default()) {
        Err(Failure::Cells(all)) => assert_eq!(
            say(&none, &all[0]),
            "RTL0444 SRAM: the `extern` module `SRAM` stands for no library cell: no library set is loaded to take the cell of its name from"
        ),
        other => panic!("{other:?}"),
    }
    // A parameter would be lost: the cell has none. One left at its default is not.
    let sized = "NAND2 #(int W = 1, string S = \"a\") (input logic A, B, output logic Y)";
    let text = with(sized, "NAND2 #(.W(2)) u (.A(a), .B(a), .Y(y));");
    assert_eq!(
        refused(&text, &[]),
        [
            "RTL0445 NAND2: the `extern` module `NAND2` is given the parameters W=2, and the library cell of its name has none"
        ]
    );
    word(&with(sized, "NAND2 u (.A(a), .B(a), .Y(y));"), &[]);
    // The ports are those of the cell.
    let text = with(
        "NAND2 (input logic A, output logic Y)",
        "NAND2 u (.A(a), .Y(y));",
    );
    assert_eq!(
        refused(&text, &[]),
        [
            "RTL0267 NAND2: black box `NAND2` as cell `NAND2`: the signal input pin `B` of the cell is reached by no port"
        ]
    );
}

#[test]
fn a_top_stands_for_no_cell() {
    let text = "extern module t (input logic A, output logic Y);";
    match run(text, &[]) {
        Err(Failure::Request(why)) => assert_eq!(why, "the top `t` is an `extern` module"),
        other => panic!("{other:?}"),
    }
    let text = "module t (input logic A, B, output logic Y); endmodule";
    assert_eq!(
        refused(text, &[entry("t", &[], &[], "NAND2")]),
        [
            "RTL0269 t: module `t` is a black box and a top module, so no instance of it can be a cell"
        ]
    );
}

/// `mem` with two sizes and a body that no hardware can be made of: two processes write one
/// memory, and a module below it drives `z`.
const MODEL: &str = "
module hiz (output logic y); assign y = 1'bz; endmodule
module mem #(parameter int unsigned N = 4, parameter Key = \"none\", localparam int L = 2) (
  input logic [1:0] A, input logic CLK, output logic [1:0] Q
);
  logic [1:0] rows [N];
  logic z;
  hiz deep (.y(z));
  always @(posedge CLK) rows[A] <= A;
  always @(negedge CLK) rows[A] <= ~A;
  assign Q = rows[A];
endmodule
module t (input logic clk, input logic [1:0] a, output logic [1:0] q, r);
  mem u (.CLK(clk), .A(a), .Q(q));
  mem #(.Key(\"fast\")) v (.CLK(clk), .A(a), .Q(r));
endmodule";

#[test]
fn a_black_box_is_not_looked_into() {
    // It is not hardware without the entries.
    assert!(matches!(run(MODEL, &[]), Err(Failure::Sources(_))));
    let ir = word(MODEL, &[entry("mem", &[("N", "32'd4")], &["Key"], "MEM")]);
    assert_eq!(ir.matches("library").count(), 1, "{ir}");
    assert!(!ir.contains("module \"mem"), "{ir}");
    assert!(!ir.contains("hiz"), "{ir}");
    assert!(ir.contains("inst \"MEM\" \"u\" (%1, %0) : i2"), "{ir}");
    assert!(ir.contains("inst \"MEM\" \"v\" (%1, %0) : i2"), "{ir}");
    // A module below it that the design has elsewhere too is still judged.
    let twice = MODEL.replace("  mem u (", "  logic z;\n  hiz near (.y(z));\n  mem u (");
    let entries = [entry("mem", &[("N", "32'd4")], &["Key"], "MEM")];
    match run(&twice, &entries) {
        Err(Failure::Sources(all)) => {
            let errors = all.iter().filter(|f| f.severity == Severity::Error);
            let messages: Vec<&str> = errors.map(|f| f.message.as_str()).collect();
            assert_eq!(messages, ["astli does not lower a `z` to hardware"]);
        }
        other => panic!("{other:?}"),
    }
}

/// The directives of a unit hold for its files and not for the declarations of the cells.
#[test]
fn the_files_of_one_unit_have_cells() {
    let (model, top) = MODEL.split_at(MODEL.find("module t ").unwrap());
    let top = top.replace(
        "endmodule",
        "  NAND2 n (.A(clk), .B(clk), .Y());\nendmodule",
    );
    let first = "`default_nettype none\n`define wire nothing\n";
    let sources = [("a.sv", first), ("mem.sv", model), ("t.sv", &top)];
    let rtl = of_unit(CompilationUnit::Single, &sources);
    let entries = [entry("mem", &[("N", "32'd4")], &["Key"], "MEM")];
    let done = run_all(&rtl, &entries).unwrap();
    assert_eq!(done.findings, []);
    let ir = print(&done.ir);
    assert_eq!(ir.matches("library").count(), 2, "{ir}");
    assert!(ir.contains("inst \"MEM\" \"v\" (%1, %0) : i2"), "{ir}");
    assert!(ir.contains("inst \"NAND2\" \"n\""), "{ir}");
    assert!(matches!(run_all(&rtl, &[]), Err(Failure::Sources(_))));
}

#[test]
fn an_entry_that_does_not_fit_is_refused() {
    // A module that entries name and none matches is an error, one entry with no module a warning.
    assert_eq!(
        refused(MODEL, &[entry("mem", &[("N", "32'd8")], &["Key"], "MEM")]),
        [
            "RTL0266 mem: module `mem` is a black box, but no black-box entry matches its parameters: N=32'd4, Key=32'd1717662580",
            "RTL0266 mem: module `mem` is a black box, but no black-box entry matches its parameters: N=32'd4, Key=32'd1852796517",
        ]
    );
    let of_mem = |cell| entry("mem", &[], &["N", "Key"], cell);
    assert_eq!(
        refused(MODEL, &[of_mem("NONE")])[0],
        "RTL0267 mem: black box `mem` as cell `NONE`: the loaded library set has no such cell"
    );
    assert_eq!(
        refused(MODEL, &[of_mem("MEM"), of_mem("PAD")])[0],
        "RTL0270 mem: module `mem` (N=32'd4, Key=32'd1717662580) matches black-box entries of the cells `MEM`, `PAD`"
    );
    let done = run(MODEL, &[of_mem("MEM"), entry("gone", &[], &[], "MEM")]).unwrap();
    let unused: Vec<String> = done.unused.iter().map(|d| say(MODEL, d)).collect();
    assert_eq!(
        unused,
        [
            "RTL0268 -: black-box entry `gone` (no parameters) for cell `MEM` matches no module of the design"
        ]
    );
}

#[test]
fn an_entry_binds_an_extern_module_to_a_cell_of_another_name() {
    let text = "extern module sram #(int N = 1) (input logic [1:0] A, input logic CLK, output logic [1:0] Q);
    module t (input logic clk, input logic [1:0] a, output logic [1:0] q);
      sram #(.N(2)) u (.CLK(clk), .A(a), .Q(q));
    endmodule";
    assert_eq!(word(text, &[entry("sram", &[("N", "2")], &[], "MEM")]), MEM);
}

#[test]
fn an_empty_module_that_stands_for_nothing_is_refused() {
    let text = "module mem (input logic a, output logic q); endmodule
    module sink (input logic a); endmodule
    module tie (output logic q); assign q = 1'b1; endmodule
    module start (output logic q = 1'b1); endmodule
    module t (input logic a, output logic [3:0] y, output logic v, w);
      mem u [2:0] (.a, .q(y[2:0]));
      mem last (.a, .q(y[3]));
      sink s (.a);
      tie one (.q(v));
      start two (.q(w));
    endmodule";
    assert_eq!(
        refused(text, &[]),
        [
            "RTL0278 mem: module `mem` has ports and no body, so none of its outputs is driven, and it is instantiated 4 time(s); bind it to a library cell or declare it a macro (a `black_boxes` entry of `elaborate`)"
        ]
    );
}

#[test]
fn a_port_must_have_one_order_of_bits() {
    let with = |port: &str| {
        format!(
            "typedef struct {{ logic [1:0] f; }} s_t;
             extern module MEM (input {port}, input logic CLK, output logic [1:0] Q);
             module t (input logic clk, output logic [1:0] q);
               MEM u (.CLK(clk), .A(), .Q(q));
             endmodule"
        )
    };
    let start = "RTL0271 MEM: black box `MEM` as cell `MEM`: port `A` is";
    let flat = "the bits bind to the pins `A[k]` only when every packed range runs down to 0 and the width is a whole number of the elements of the ranges";
    let unpacked = "which has no packed bit order to bind to the pins `A[k]`";
    for (port, what) in [
        ("logic [0:1] A", format!("declared [0:1]; {flat}")),
        ("logic [2:1] A", format!("declared [2:1]; {flat}")),
        ("logic A [2]", format!("an unpacked array, {unpacked}")),
        ("s_t A", format!("an unpacked struct, {unpacked}")),
    ] {
        assert_eq!(refused(&with(port), &[]), [format!("{start} {what}")]);
    }
}

#[test]
fn the_order_of_the_pins_of_a_library_means_nothing() {
    let text = "module t (input logic a, b, output logic y);
      NAND2 u (a, b, y);
    endmodule";
    let Err(Failure::Unsupported(all)) = run(text, &[]) else {
        panic!("the pins have no order");
    };
    let found: Vec<&str> = all.iter().map(|u| u.construct.as_str()).collect();
    assert_eq!(
        found,
        ["the connections by position of `u` to a library cell"]
    );
}

#[test]
fn each_instance_of_an_array_is_a_cell() {
    let text = "module t (input logic [1:0] a, input logic b, output logic [1:0] y);
      NAND2 u [1:0] (.A(a), .B(b), .Y(y));
    endmodule";
    let ir = word(text, &[]);
    assert!(ir.contains("inst \"NAND2\" \"u[0]\""), "{ir}");
    assert!(ir.contains("inst \"NAND2\" \"u[1]\""), "{ir}");
}

#[test]
fn a_bus_with_a_gap_is_its_pins() {
    let text = "module t (input logic a, output logic y);
      GAP u (.\\A[0] (a), .\\A[2] (a), .Y(y));
    endmodule";
    let ir = word(text, &[]);
    assert!(ir.contains("input \"A[2]\" : i1"), "{ir}");
}

#[test]
fn a_copy_of_a_module_does_not_take_the_name_of_a_cell() {
    // The library has a cell `leaf_1`, which the design may instantiate later.
    let text = "module leaf #(int W = 1) (input logic [W-1:0] a, output logic [W-1:0] y);
      assign y = ~a;
    endmodule
    module t (input logic [1:0] a, output logic [1:0] y, output logic z);
      leaf #(.W(2)) one (.a, .y);
      leaf two (.a(a[0]), .y(z));
    endmodule";
    let done = run(text, &[]).unwrap();
    let copies: Vec<&str> = done.parameter_sets.iter().map(|(n, _)| &**n).collect();
    assert_eq!(copies, ["leaf_2"]);
}

#[test]
fn a_parameter_is_written_as_the_entries_have_it() {
    // What the slang worker writes for the same parameters.
    for (declared, value) in [
        ("int P = 4", "4"),
        ("int P = -4", "-4"),
        ("P = 4", "4"),
        ("bit P = 1", "1'b1"),
        ("logic [6:0] P = 5", "7'b101"),
        ("logic [6:0] P = 0", "7'b0"),
        ("logic [7:0] P = 200", "8'd200"),
        ("logic signed [7:0] P = -3", "-8'sd3"),
        ("longint P = 5", "64'sd5"),
        ("longint unsigned P = 255", "64'hff"),
        ("logic [39:0] P = 0", "40'h0"),
        ("logic [2:0] P = 'x", "3'bxxx"),
        ("logic [3:0] P = 'z", "4'bzzzz"),
        ("logic [7:0] P = 'x", "8'dx"),
        ("logic [39:0] P = 'x", "40'dx"),
        ("integer P = 'x", "32'sdx"),
        ("logic [7:0] P = 8'b1x", "8'b0000001x"),
        ("string P = \"no\"", "\"no\""),
        ("logic [1:0][3:0] P = 8'h12", "8'd18"),
        ("int P [2] = '{1, 2}", "[1,2]"),
        ("real P = 1.5", "1.5"),
    ] {
        let text = format!(
            "module mem #(parameter {declared}) (input logic a, output logic q); endmodule
             module t (input logic a, output logic q); mem u (.a, .q); endmodule"
        );
        let found = refused(&text, &[entry("mem", &[], &[], "MEM")]);
        let end = format!(" matches its parameters: P={value}");
        assert!(found[0].ends_with(&end), "{declared}: {}", found[0]);
    }
}

/// The text of the Word IR, with the entries that make the modules `c` and `d` the cell `cell`.
fn two(text: &str, cell: &str) -> String {
    word(text, &["c", "d"].map(|n| entry(n, &[], &[], cell)))
}

/// Each instance connects the pins of its names, whatever order its module has, and an output
/// that one leaves out is open on it. `c` is the module that gives the library module its ports.
#[test]
fn two_modules_list_the_ports_of_a_cell_in_another_order() {
    let few = (
        "input logic B, A, output logic S",
        ".B(x[1]), .A(x[0]), .S(p)",
    );
    let all = (
        "output logic CO, input logic A, output logic S, input logic B",
        ".CO(), .A(x[2]), .S(q), .B(x[3])",
    );
    let top = |c: (&str, &str), d: (&str, &str)| {
        format!(
            "module c ({}); endmodule\nmodule d ({}); endmodule
             module t (input logic [3:0] x, output logic p, q);
               c u ({});
               d v ({});
             endmodule",
            c.0, d.0, c.1, d.1
        )
    };
    assert_eq!(
        two(&top(few, all), "HA"),
        "sc.word 1\nlibrary \"HA\" {\n  %0 = input \"B\" : i1\n  %1 = input \"A\" : i1\n  %2 = output \"S\" : i1\n  %3 = output \"CO\" : i1\n}\nmodule \"t\" {\n  %0 = input \"x\" : i4\n  %1 = extract %0, 1 : i1\n  %2 = extract %0, 0 : i1\n  %3 = extract %0, 2 : i1\n  %4 = extract %0, 3 : i1\n  %5, %6 = inst \"HA\" \"u\" (%1, %2) : i1, i1\n  %7, %8 = inst \"HA\" \"v\" (%4, %3) : i1, i1\n  output \"p\" %5\n  output \"q\" %7\n}"
    );
    assert_eq!(
        two(&top(all, few), "HA"),
        "sc.word 1\nlibrary \"HA\" {\n  %0 = input \"A\" : i1\n  %1 = input \"B\" : i1\n  %2 = output \"CO\" : i1\n  %3 = output \"S\" : i1\n}\nmodule \"t\" {\n  %0 = input \"x\" : i4\n  %1 = extract %0, 2 : i1\n  %2 = extract %0, 3 : i1\n  %3 = extract %0, 1 : i1\n  %4 = extract %0, 0 : i1\n  %5, %6 = inst \"HA\" \"u\" (%1, %2) : i1, i1\n  %7, %8 = inst \"HA\" \"v\" (%4, %3) : i1, i1\n  output \"p\" %8\n  output \"q\" %6\n}"
    );
}

#[test]
fn a_module_leaves_out_a_bus_of_outputs_that_another_one_has() {
    let few = ("input logic CLK, input logic [1:0] A", ".CLK(k), .A(a)");
    let all = (
        "output logic [1:0] Q, input logic [1:0] A, input logic CLK",
        ".Q(q), .A(b), .CLK(k)",
    );
    let top = |c: (&str, &str), d: (&str, &str)| {
        format!(
            "module c ({}); endmodule\nmodule d ({}); endmodule
             module t (input logic k, input logic [1:0] a, b, output logic [1:0] q);
               c u ({});
               d v ({});
             endmodule",
            c.0, d.0, c.1, d.1
        )
    };
    assert_eq!(
        two(&top(few, all), "MEM"),
        "sc.word 1\nlibrary \"MEM\" {\n  %0 = input \"CLK\" : i1\n  %1 = input \"A\" : i2\n  %2 = output \"Q\" : i2\n}\nmodule \"t\" {\n  %0 = input \"k\" : i1\n  %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = inst \"MEM\" \"u\" (%0, %1) : i2\n  %4 = inst \"MEM\" \"v\" (%0, %2) : i2\n  output \"q\" %4\n}"
    );
    assert_eq!(
        two(&top(all, few), "MEM"),
        "sc.word 1\nlibrary \"MEM\" {\n  %0 = input \"A\" : i2\n  %1 = input \"CLK\" : i1\n  %2 = output \"Q\" : i2\n}\nmodule \"t\" {\n  %0 = input \"k\" : i1\n  %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = inst \"MEM\" \"u\" (%2, %0) : i2\n  %4 = inst \"MEM\" \"v\" (%1, %0) : i2\n  output \"q\" %3\n}"
    );
}

#[test]
fn a_module_leaves_out_a_pad_that_another_one_has() {
    let text = "module c (output logic Y); endmodule
    module d (inout wire IO, output logic Y); endmodule
    module t (inout wire w, output logic p, q);
      c u (.Y(p));
      d v (.IO(w), .Y(q));
    endmodule";
    assert_eq!(
        two(text, "PAD"),
        "sc.word 1\nlibrary \"PAD\" {\n  %0 = output \"Y\" : i1\n  inout \"IO\" : i1\n}\nmodule \"t\" {\n  %0 = inst \"PAD\" \"u\" () : i1\n  %1 = inst \"PAD\" \"v\" () : i1\n  output \"p\" %0\n  output \"q\" %1\n  inout \"w\" : i1\n  attach \"w\" port \"w\" 0..1, pin \"v\" \"IO\" 0..1\n}"
    );
}

#[test]
fn two_modules_that_do_not_agree_on_a_cell_are_refused() {
    let text = "module c (input logic [1:0] A, input logic CLK, output logic [1:0] Q); endmodule
    module d (input logic [1:0] A, input logic CLK, output logic Q); endmodule
    module t (input logic k, input logic [1:0] a, output logic [1:0] q);
      c u (.CLK(k), .A(a), .Q(q));
      d v (.CLK(k), .A(a), .Q());
    endmodule";
    assert_eq!(
        refused(text, &["c", "d"].map(|n| entry(n, &[], &[], "MEM"))),
        [
            "RTL0267 d: black box `d` as cell `MEM`: port `Q` has 1 bit(s), and 2 bit(s) where \
             another module or an instance names this cell"
        ]
    );
}
