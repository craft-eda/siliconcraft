//! Ports of mode `inout` and the pad wires that they are on: the same designs in `SystemVerilog`
//! through `craft-astli`, and what is refused. `wires.rs` has generated hierarchies.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::{Diagnostic, Location};
use craft_db::LibSet;
use craft_downto::{Elaborated, Failure, Library, Options, Source, word};
use craft_frontend::exchange::bundle::CompilationUnit;
use craft_frontend::rtl::{Rtl, RtlInput};
use craft_word::WordIr;

use crate::libs::{cell, library};
use crate::word::{HEAD, print};

/// The cells, sorted by name, each with its pins sorted by name.
fn libs() -> LibSet {
    library(vec![
        cell("ESD", "A:i P[0]:p P[1]:p Y:o"),
        cell("INV", "A:i Y:o"),
        cell("PAD", "IO:p Y:o"),
    ])
}

/// The declarations of them.
const CELLS: &str = "
    component ESD is port (P : inout std_logic_vector(1 downto 0); A : in std_logic := '0';
      Y : out std_logic); end component;
    component INV is port (A : in std_logic; Y : out std_logic); end component;
    component PAD is port (IO : inout std_logic; Y : out std_logic); end component;";

fn run(text: &str) -> Result<Elaborated, Failure> {
    let source = Source {
        library: "work",
        path: "t.vhd",
        text,
    };
    let libs = libs();
    let options = Options {
        library: Library {
            libs: Some(&libs),
            black_boxes: &[],
        },
        ..Options::default()
    };
    word(&[source], "work", "t", options).map_err(|e| e.failure)
}

/// A design entity with these ports, which can use the cells.
pub(crate) fn entity(name: &str, ports: &str, declarations: &str, body: &str) -> String {
    format!(
        "{HEAD}entity {name} is port ({ports}); end;
         architecture rtl of {name} is {CELLS} {declarations} begin {body} end;\n"
    )
}

/// The modules and ops without places.
pub(crate) fn lines(ir: &WordIr) -> Vec<String> {
    let text = print(ir);
    let all = text.lines();
    all.map(|l| l.split(" loc ").next().unwrap().trim().to_owned())
        .collect()
}

pub(crate) fn built(text: &str) -> Elaborated {
    let found = run(text).unwrap_or_else(|e| panic!("{text}\n{e:#?}"));
    let regions = craft_db::Design::new().dp_regions.clone();
    let options = craft_word::VerifyOptions::structural(0);
    let report = craft_word::verify(&found.ir, &regions, &options);
    assert!(report.is_ok(), "{}\n{:#?}", print(&found.ir), report.diags);
    found
}

fn say(text: &str, d: &Diagnostic) -> String {
    let at = match d.locations.first() {
        Some(Location::Span { start, end, .. }) => {
            let at = |offset: u64| usize::try_from(offset).unwrap();
            &text[at(*start)..at(*end)]
        }
        _ => "-",
    };
    format!("{} {at}: {}", d.code().as_str(), d.message)
}

/// The errors of a design with something on a pad wire that is none, or its refusals.
fn refused(text: &str) -> Vec<String> {
    match run(text) {
        Err(Failure::Pads(all)) => all.iter().map(|d| say(text, d)).collect(),
        Err(Failure::Unsupported(all)) => all
            .iter()
            .map(|u| format!("{} @ {}", u.construct, &text[u.range.clone()]))
            .collect(),
        Err(e) => panic!("{text}\n{e:#?}"),
        Ok(found) => panic!("{text}\n{}", print(&found.ir)),
    }
}

/// The module `t` of `text` in `SystemVerilog`, and the notes on its ports.
fn of_verilog(text: &str) -> (Vec<String>, Vec<String>) {
    let rtl = Rtl::new(RtlInput {
        sources: vec![("t.sv".to_owned(), text.to_owned())],
        headers: Vec::new(),
        include_dirs: Vec::new(),
        defines: Vec::new(),
        unit: CompilationUnit::PerFile,
    })
    .unwrap();
    let read = craft_astli::Options {
        translate_off: true,
        synthesis_define: true,
    };
    let top = craft_astli::Top {
        name: "t",
        parameters: &[],
    };
    let libs = libs();
    let library = Library {
        libs: Some(&libs),
        black_boxes: &[],
    };
    let done = craft_astli::elaborate(&rtl, read, &[top], library).unwrap();
    let notes = done.pads.iter().map(|d| d.message.clone());
    (lines(&done.ir), notes.collect())
}

/// Ports through two levels, in parts and crossed; wrappers that declare another direction;
/// assignments that join wires; the other pins of cells on a wire.
#[test]
fn the_same_design_in_both_languages_has_the_same_modules() {
    let ring = entity(
        "ring",
        "io : inout std_logic_vector(2 downto 0); y : out std_logic_vector(2 downto 0)",
        "",
        "u : PAD port map (io(0), y(0)); v : PAD port map (io(1), y(1));
         w : PAD port map (io(2), y(2));",
    );
    let wrap = entity(
        "wrap",
        "pin : in std_logic; y : out std_logic",
        "signal k : std_logic;",
        "k <= pin; u : PAD port map (k, y);",
    );
    for (vhdl, verilog) in [
        (
            ring + &entity(
                "t",
                "a : inout std_logic; b : inout std_logic_vector(2 downto 0);
                 lone : inout std_logic_vector(0 downto 0); y : out std_logic_vector(3 downto 0)",
                "",
                "u_ring : entity work.ring port map (io(2) => b(0), io(1) => a, io(0) => b(2),
                   y => y(2 downto 0));
                 u_pad : PAD port map (b(1), y(3));",
            ),
            "module ring (inout wire [2:0] io, output logic [2:0] y);
               PAD u (.IO(io[0]), .Y(y[0])); PAD v (.IO(io[1]), .Y(y[1]));
               PAD w (.IO(io[2]), .Y(y[2]));
             endmodule
             module t (inout wire a, inout wire [2:0] b, inout wire [0:0] lone,
                 output logic [3:0] y);
               ring u_ring (.io({b[0], a, b[2]}), .y(y[2:0]));
               PAD u_pad (.IO(b[1]), .Y(y[3]));
             endmodule",
        ),
        (
            wrap + &entity(
                "t",
                "p : out std_logic; y : out std_logic",
                "",
                "u : entity work.wrap port map (p, y);",
            ),
            "module wrap (input wire pin, output logic y);
               wire k; assign k = pin; PAD u (.IO(k), .Y(y));
             endmodule
             module t (output wire p, output logic y); wrap u (.pin(p), .y(y)); endmodule",
        ),
        (
            entity(
                "t",
                "b : out std_logic_vector(1 downto 0); p : inout std_logic;
                 y : out std_logic_vector(2 downto 0)",
                "signal a, c, q, r : std_logic;",
                "b <= c & a; u0 : PAD port map (a, y(0)); u1 : PAD port map (c, y(1)); r <= q;
                 q <= p; u2 : PAD port map (r, y(2));",
            ),
            "module t (output wire [1:0] b, inout wire p, output logic [2:0] y);
               wire a, c, q, r; assign b = {c, a};
               PAD u0 (.IO(a), .Y(y[0])); PAD u1 (.IO(c), .Y(y[1]));
               assign r = q; assign q = p;
               PAD u2 (.IO(r), .Y(y[2]));
             endmodule",
        ),
        (
            entity(
                "t",
                "p : inout std_logic_vector(1 downto 0); y, z : out std_logic",
                "signal w : std_logic;",
                "u : PAD port map (p(0), open); l : INV port map (p(0), y);
                 e : ESD port map (P => p, A => p(1), Y => z); v : PAD port map (w, open);
                 d : INV port map (y, w);",
            ),
            "module t (inout wire [1:0] p, output logic y, z);
               wire w;
               PAD u (.IO(p[0]), .Y()); INV l (.A(p[0]), .Y(y));
               ESD e (.P(p), .A(p[1]), .Y(z)); PAD v (.IO(w), .Y()); INV d (.A(y), .Y(w));
             endmodule",
        ),
    ] {
        let found = built(&vhdl);
        let (want, notes) = of_verilog(verilog);
        assert!(want.iter().any(|l| l.starts_with("attach")));
        assert_eq!(lines(&found.ir), want, "{vhdl}");
        let found: Vec<_> = found.pads.iter().map(|d| d.message.clone()).collect();
        assert_eq!(found, notes, "{vhdl}");
    }
}

/// The `inout` ports and the wires of the last module.
fn wires(text: &str) -> Vec<String> {
    let all = lines(&built(text).ir);
    let last = all.iter().rposition(|l| l.starts_with("module")).unwrap();
    let all = all[last..].iter();
    all.filter(|l| l.starts_with("inout") || l.starts_with("attach"))
        .cloned()
        .collect()
}

/// A record has a port for each part, a conversion is the same wire, and a block has no port.
#[test]
fn a_wire_goes_through_records_conversions_and_blocks() {
    let package = "library ieee; use ieee.std_logic_1164.all;
        package p is type pair is record a : std_logic; b : std_logic_vector(1 downto 0);
        end record; end;\n";
    let leaf = entity(
        "leaf",
        "r : inout work.p.pair",
        "",
        "u : PAD port map (r.a, open); v : ESD port map (P => r.b, Y => open);",
    );
    let text = format!(
        "{package}{leaf}{}",
        entity(
            "t",
            "s : inout unsigned(0 to 1); r : inout work.p.pair",
            "",
            "u : entity work.leaf port map (r.a => r.a, r.b(1) => s(0), r.b(0) => s(1));
             b : block port (q : inout std_logic_vector(1 to 2)); port map (q => r.b); begin
               u : PAD port map (q(1), open);
             end block;"
        )
    );
    assert_eq!(
        wires(&text),
        [
            "inout \"s\" : i2",
            "inout \"r.a\" : i1",
            "inout \"r.b\" : i2",
            "attach \"s[0]\" port \"s\" 0..1, pin \"u\" \"r.b\" 0..1",
            "attach \"s[1]\" port \"s\" 1..2, pin \"u\" \"r.b\" 1..2",
            "attach \"r.a\" port \"r.a\" 0..1, pin \"u\" \"r.a\" 0..1",
            "attach \"r.b[0]\" port \"r.b\" 0..1",
            "attach \"r.b[1]\" port \"r.b\" 1..2, pin \"b$u\" \"IO\" 0..1",
        ]
    );
    let text = entity("leaf", "q : inout std_logic_vector(1 to 2)", "", "")
        + &entity(
            "t",
            "s : inout unsigned(1 downto 0)",
            "",
            "u : entity work.leaf port map (unsigned(q) => std_logic_vector(s));",
        );
    assert_eq!(
        wires(&text),
        [
            "inout \"s\" : i2",
            "attach \"s\" port \"s\" 0..2, pin \"u\" \"q\" 0..2",
        ]
    );
}

/// A wire between two pads of the design needs no port, and a port on no pad stays one. A port of
/// a block that has no bits or that nothing is on is nothing.
#[test]
fn a_wire_needs_no_port_and_a_port_no_pad() {
    let text = entity(
        "t",
        "p : inout std_logic",
        "signal w : std_logic;",
        "u : PAD port map (w, open); v : PAD port map (w, open);
         b : block port (q : inout std_logic); port map (q => open); begin
           u : PAD port map (q, open);
         end block;",
    );
    assert_eq!(
        wires(&text),
        [
            "inout \"p\" : i1",
            "attach \"p\" port \"p\" 0..1",
            "attach \"w\" pin \"u\" \"IO\" 0..1, pin \"v\" \"IO\" 0..1",
            "attach \"b$q\" pin \"b$u\" \"IO\" 0..1",
        ]
    );
    let text = entity(
        "t",
        "a : in std_logic",
        "signal s : std_logic_vector(0 downto 1);",
        "b : block port (q : inout std_logic_vector(0 downto 1); p : inout std_logic);
           port map (q => s, p => open); begin end block;",
    );
    assert_eq!(wires(&text), Vec::<String>::new());
}

/// One run reports the logic on the wires of each module.
#[test]
fn logic_on_a_pad_is_refused() {
    let tri = "tri-state logic on an inout is not supported";
    let gives = entity("gives", "y : out std_logic", "", "y <= '1';");
    let nodes = entity(
        "nodes",
        "p, q : inout std_logic; a, clk : in std_logic; y, z : out std_logic",
        "",
        "y <= p and a; p <= a when clk else 'Z';
         process (clk) begin if rising_edge(clk) then z <= q; end if; end process;",
    );
    let text = gives
        + &nodes
        + &entity(
            "t",
            "p : inout std_logic_vector(2 downto 0); a, b : in std_logic; y, z : out std_logic",
            "",
            "u : entity work.nodes port map (p(0), p(1), a, b, y, z);
             v : entity work.gives port map (p(2)); w : INV port map (not p(2), open);",
        );
    assert_eq!(
        refused(&text),
        [
            format!("RTL0272 p and a: logic reads the inout `p`; {tri}"),
            format!("RTL0273 p <= a when clk else 'Z';: logic drives the inout `p`; {tri}"),
            format!("RTL0272 z <= q;: logic reads the inout `q`; {tri}"),
            "RTL0273 p(2): output pin `y` of instance `v` is logic of a module with a body and \
             drives the inout net `p`; a pad wire is driven by the output pin of a cell"
                .to_owned(),
            format!("RTL0272 not p(2): logic reads the inout `p`; {tri}"),
        ]
    );
}

#[test]
fn a_connection_that_is_no_wire_is_refused() {
    let wrap = entity(
        "wrap",
        "pin : in std_logic",
        "",
        "u : PAD port map (pin, open);",
    )
    .replace("pin : in", "pin : inout");
    let wrap = wrap
        + &entity(
            "held",
            "pin : in std_logic",
            "signal w : std_logic;",
            "u : PAD port map (w, open); w <= pin;",
        );
    for (ports, declarations, body, want) in [
        (
            "p : out std_logic_vector(1 downto 0)",
            "",
            "u : PAD port map (p(0), open);",
            "RTL0280 p: the output port `p` is on a pad wire in only some of its bits; a port with \
             a direction is a pad port whole",
        ),
        (
            "a : in std_logic",
            "signal w, x : std_logic_vector(1 downto 0);",
            "u : PAD port map (w(0), open); x <= w(0) & a;",
            "RTL0282 x <= w(0) & a;: the assignment to `x` from `w` joins bits of a pad wire to \
             bits that are on no pad wire; a connection of pad wires is on pad wires only",
        ),
        (
            "a, b : inout std_logic",
            "",
            "u : PAD port map (a, open); v : PAD port map (b, open); a <= b;",
            "RTL0283 a <= b;: the assignment to `a` from `b` joins two wires that each have an \
             `inout` pin of an instance; a connection of pad wires may not short two pads",
        ),
        (
            "a : in std_logic; y : out std_logic",
            "signal s : std_logic;",
            "b : block port (q : inout std_logic); port map (q => s); begin q <= a; end block;
             y <= s;",
            "port of mode inout of a block that is on no pad wire @ q",
        ),
        (
            "a, b : in std_logic",
            "",
            "u : entity work.held port map (a and b);",
            "RTL0274 a and b: inout pin `pin` (a pad port, declared input) of instance `u` is connected \
             to something that is not a net, a constant select or a concatenation of them",
        ),
        // The left one of two vectors is the lowest in an array of them.
        (
            "a, b : inout std_logic_vector(1 downto 0)",
            "type rows is array (0 to 1) of std_logic_vector(1 downto 0); signal r : rows;",
            "u : PAD port map (a(0), open); v : PAD port map (b(0), open); r <= a & b;",
            "RTL0272 a & b: logic reads the inout `a`; tri-state logic on an inout is not \
             supported",
        ),
        ("p : linkage std_logic", "", "", "port of mode linkage @ p"),
    ] {
        let text = format!("{wrap}{}", entity("t", ports, declarations, body));
        assert_eq!(refused(&text), [want], "{body}");
    }
}

/// An assignment of a wire to one that another assignment drives is an error beside that of the
/// other one.
#[test]
fn a_wire_with_another_driver_is_refused() {
    let text = entity(
        "t",
        "p : inout std_logic; a, e : in std_logic",
        "signal w : std_logic;",
        "u : PAD port map (w, open); w <= p; w <= a when e else 'Z';",
    );
    assert_eq!(
        refused(&text),
        [
            "RTL0202 w <= p;: bit 0 of `w` has more than one driver: the assignment to `w` from \
             `p` joins pad wires, and another source drives it",
            "RTL0273 w <= a when e else 'Z';: logic drives the inout `w`; tri-state logic on an \
             inout is not supported",
        ]
    );
}
