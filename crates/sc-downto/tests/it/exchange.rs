//! The parts of a module: ports, signals, types, blocks, instances and assignments, as the
//! text of [`crate::render`].

use sc_downto::{Options, Source, exchange};
use sc_frontend::exchange::Exchange;
use sc_frontend::exchange::model::{DiagSeverity, Expr};
use sc_frontend::lower::{LowerOptions, lower};
use sc_word::VerifyOptions;

use crate::render::render;

const HEAD: &str = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;\n";

fn run(text: &str) -> Exchange {
    let text = format!("{HEAD}{text}");
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    exchange(&[source], "work", "top", Options::default()).unwrap_or_else(|e| panic!("{e:#?}"))
}

/// Checks the text of the exchange, and that it lowers to a valid design. A cell that no
/// library has cannot be lowered.
#[track_caller]
fn check(text: &str, want: &str) {
    let ex = run(text);
    let got = render(&ex);
    if !got.contains(": cell ") {
        let lowered = lower(&ex, &LowerOptions::defaults(), None);
        let lowered = lowered.unwrap_or_else(|e| panic!("{got}\n{e:#?}"));
        let tables = sc_db::Design::new();
        let options = VerifyOptions::structural(0);
        let report = sc_word::verify(&lowered.ir, &tables.dp_regions, &options);
        assert!(report.is_ok(), "{got}\n{:?}", report.diags);
    }
    assert_eq!(got.trim_end(), want.trim_end(), "\n{got}");
}

/// Checks the text of an exchange that the lowering refuses with `code`.
#[track_caller]
fn check_refused(text: &str, code: &str, want: &str) {
    let ex = run(text);
    let Err(faults) = lower(&ex, &LowerOptions::defaults(), None) else {
        panic!("the exchange lowers");
    };
    let codes: Vec<&str> = faults.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, [code]);
    let got = render(&ex);
    assert_eq!(got.trim_end(), want.trim_end(), "\n{got}");
}

#[test]
fn a_port_has_the_direction_of_its_mode_and_the_default_of_its_driver() {
    check(
        "entity top is port (
           a : in std_ulogic := '1'; b : out bit_vector(0 to 2) := \"100\";
           c : inout std_logic; d : buffer std_ulogic_vector(3 downto 0) := \"01LX\");
         end; architecture rtl of top is begin end;",
        "\
module top
  port in a a
  port out b b
  port inout c c
  port out d d
  wire a: 1l
  variable b: 3[0:2] = 3'4
  tri c: 1l
  variable d: 4l[3:0] = 4l'4x1
",
    );
}

#[test]
fn an_integer_and_an_enumeration_take_the_width_of_their_range() {
    let text = "package p is type st is (idle, run, wait_for, done, lost); end package;
         use work.p.all;
         entity top is port (n : in natural; i : in integer; r : in integer range -5 to 3;
           s : in st; t : in st range idle to run; b : in boolean); end;
         architecture rtl of top is signal u : st := done; begin end;";
    check(
        text,
        "\
module top
  port in n n
  port in i i
  port in r r
  port in s s
  port in t t
  port in b b
  wire n: 31
  wire i: 32s
  wire r: 4s
  wire s: 3
  wire t: 1
  wire b: 1
  variable u: 3 = 3'3
",
    );
    let ex = run(text);
    let [note] = &*ex.diags else {
        panic!("{:?}", ex.diags);
    };
    assert_eq!(note.severity, DiagSeverity::Note);
    assert_eq!(note.name, "EnumBinaryEncoding");
    assert_eq!(
        note.msg,
        "enumeration type `st` uses binary encoding (3 bits, 5 literals)"
    );
    let span = note.span.unwrap();
    let text = format!("{HEAD}{text}");
    assert_eq!(&text[span.start as usize..span.end as usize], "st");
}

#[test]
fn a_composite_type_is_an_array_or_a_struct_of_its_elements() {
    check_refused(
        "entity top is port (o : out std_ulogic_vector(1 downto 0)); end;
         architecture rtl of top is
           type word is record valid : std_ulogic; data : signed(1 downto 0); end record;
           type mem is array (1 downto 0) of word;
           type grid is array (0 to 1, 2 to 3) of std_ulogic;
           signal m : mem := (1 => ('1', \"10\"), 0 => ('0', \"01\"));
           signal g : grid;
           signal k : integer range 2 to 3;
         begin
           m(1) <= (valid => o(0), data => (others => o(1)));
           g(1, k) <= m(1).data(0);
           m(0) <= (o(1), (o(0), '1'));
           o <= std_ulogic_vector(m(0).data);
         end;",
        "RTL0229",
        "\
module top
  port out o o
  variable o: 2l[1:0]
  variable m: array[1:0] of {valid: 1l, data: 2sl[1:0]} = '{'{1l'1 2sl'2} '{1l'0 2sl'1}}
  variable g: array[0:1] of array[2:3] of 1l
  variable k: 2
  assign g[1][k] = m[1].1[0]
  assign m[0] = '{o[1] {o[0] 1l'1}}
  assign m[1] = '{o[0] {{2 x o[1]}}}
  assign o = (keep:2l m[0].1)
",
    );
}

#[test]
fn blocks_and_generate_statements_give_their_names_to_what_they_declare() {
    check(
        "entity leaf is port (x : in std_ulogic; y : out std_ulogic); end;
         architecture rtl of leaf is begin y <= x; end;
         library ieee; use ieee.std_logic_1164.all;
         entity top is generic (n : natural := 1);
           port (a : in std_ulogic_vector(3 downto 0); z : out std_ulogic_vector(3 downto 0)); end;
         architecture rtl of top is begin
           gi : if n = 0 generate signal dead : std_ulogic; begin z(0) <= dead; end;
             else other : generate signal s : std_ulogic; begin s <= a(0); z(0) <= s; end other;
           end generate;
           gf : for i in 2 downto 1 generate signal s : std_ulogic; begin
             u : entity work.leaf port map (a(i), s);
             z(i) <= s;
           end generate;
           none : for i in 1 to 0 generate signal dead : std_ulogic; begin end generate;
           b : block port (p : in std_ulogic; q : out std_ulogic; r : in std_ulogic := '1');
             port map (p => a(3), q => z(3));
             signal s : std_ulogic;
           begin s <= p and r; q <= s; end block;
         end;",
        "\
module leaf
  port in x x
  port out y y
  wire x: 1l
  variable y: 1l
  assign y = x
module top n=1
  port in a a
  port out z z
  wire a: 4l[3:0]
  variable z: 4l[3:0]
  variable gi$s: 1l
  variable gf_0$s: 1l
  variable gf_1$s: 1l
  variable b$p: 1l
  variable b$q: 1l
  variable b$r: 1l
  variable b$s: 1l
  assign b$p = a[3]
  assign b$q = b$s
  assign b$r = 1l'1
  assign b$s = (and:1l b$p b$r)
  assign gi$s = a[0]
  assign z[0] = gi$s
  assign z[1] = gf_1$s
  assign z[2] = gf_0$s
  assign z[3] = b$q
  inst gf_0$u: leaf (a[2], gf_0$s)
  inst gf_1$u: leaf (a[1], gf_1$s)
",
    );
}

#[test]
fn a_port_map_connects_whole_ports_and_defaults() {
    check(
        "entity leaf is port (x : in unsigned(1 downto 0) := \"10\"; y : out unsigned(1 downto 0);
           io : inout std_logic); end;
         architecture rtl of leaf is begin y <= x; end;
         library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
         entity top is port (a, b : in std_ulogic; p : inout std_logic;
           y : out unsigned(1 downto 0); z : out unsigned(3 downto 0)); end;
         architecture rtl of top is begin
           u0 : entity work.leaf port map (y => y, io => p);
           u1 : entity work.leaf port map (x => a & b, y => z(3 downto 2), io => open);
           u2 : entity work.leaf port map (x => y, y => open, io => open);
         end;",
        "\
module leaf
  port in x x
  port out y y
  port inout io io
  wire x: 2l[1:0]
  variable y: 2l[1:0]
  tri io: 1l
  assign y = x
module top
  port in a a
  port in b b
  port inout p p
  port out y y
  port out z z
  wire a: 1l
  wire b: 1l
  tri p: 1l
  variable y: 2l[1:0]
  variable z: 4l[3:0]
  wire $po0: 2l[1:0]
  assign z[3:2] = $po0
  inst u0: leaf (2l'2, y, p)
  inst u1: leaf ({a b}, $po0, open)
  inst u2: leaf (y, open, open)
",
    );
}

#[test]
fn a_component_without_an_entity_is_a_library_cell_with_the_names_of_its_ports() {
    check(
        "entity top is port (a : in std_ulogic; z : out std_ulogic); end;
         architecture rtl of top is
           component AND3_X1 is port (a1, a2 : in std_ulogic; a3 : in std_ulogic := '1';
             zn : out std_ulogic; nc : out std_ulogic); end component;
         begin u : AND3_X1 port map (a1 => a, a2 => not a, zn => z); end;",
        "\
module top
  port in a a
  port out z z
  wire a: 1l
  variable z: 1l
  inst u: cell and3_x1 (a1=a, a2=(not a), a3=1l'1, zn=z, nc=open)
",
    );
}

#[test]
fn a_conditional_assignment_is_an_if_chain() {
    check(
        "entity top is port (a, b : in std_ulogic; q, r : out std_ulogic); end;
         architecture rtl of top is begin
           q <= a when b = '1' else '0' when a else unaffected;
           r <= '0' when a and b;
         end;",
        "\
module top
  port in a a
  port in b b
  port out q q
  port out r r
  wire a: 1l
  wire b: 1l
  variable q: 1l
  variable r: 1l
  proc always Implicit
    if (eq:1l b 1l'1)
      q = a
    else
      if (eq:1l a 1l'1)
        q = 1l'0
      else
        nothing
  proc always Implicit
    if (eq:1l (and:1l a b) 1l'1)
      r = 1l'0
",
    );
}

#[test]
fn a_selected_assignment_is_a_case_statement() {
    check(
        "entity top is port (s : in std_ulogic_vector(1 downto 0); n : in natural range 0 to 9;
           q, r, t, u : out std_ulogic); end;
         architecture rtl of top is type c is (red, green, blue); signal k : c; begin
           with s select q <= '1' when \"00\" | \"X1\", '0' when \"10\", 'X' when others;
           with s select? r <= '1' when \"1-\", '0' when others;
           with n select t <= '1' when 0 to 3 | 9, '0' when others;
           with k select u <= '1' when red | green, '0' when blue;
         end;",
        "\
module top
  port in s s
  port in n n
  port out q q
  port out r r
  port out t t
  port out u u
  wire s: 2l[1:0]
  wire n: 4
  variable q: 1l
  variable r: 1l
  variable t: 1l
  variable u: 1l
  variable k: 2
  proc always Implicit
    case s
    when 2l'0
      q = 1l'1
    when 2l'2
      q = 1l'0
    others
      q = 1l'0x1
  proc always Implicit
    casex s
    when 2l'2x1
      r = 1l'1
    others
      r = 1l'0
  proc always Implicit
    inside n
    when 4'9 | 4'0 to 4'3
      t = 1l'1
    others
      t = 1l'0
  proc always Implicit
    case k
    when 2'0 | 2'1
      u = 1l'1
    others
      u = 1l'0
",
    );
}

#[test]
fn a_target_is_a_part_an_alias_or_an_aggregate() {
    check_refused(
        "entity top is port (a : in std_ulogic_vector(3 downto 0); n : in natural range 0 to 3;
           q : out std_ulogic_vector(3 downto 0); c, d, e : out std_ulogic); end;
         architecture rtl of top is
           alias r : std_ulogic_vector(0 to 3) is q;
           signal m : std_ulogic_vector(3 downto 0);
         begin
           q(3 downto 2) <= a(1 downto 0);
           r(2) <= a(n);
           (c, d) <= a(3 downto 2);
           m(n) <= a(0);
           e <= r(0);
         end;",
        "RTL0229",
        "\
module top
  port in a a
  port in n n
  port out q q
  port out c c
  port out d d
  port out e e
  wire a: 4l[3:0]
  wire n: 2
  variable q: 4l[3:0]
  variable c: 1l
  variable d: 1l
  variable e: 1l
  variable m: 4l[3:0]
  assign e = q[0]
  assign m[n] = a[0]
  assign q[2] = a[n]
  assign q[3:2] = a[1:0]
  assign {c d} = a[3:2]
",
    );
}

/// The renderer leaves out the bounds that an index is counted from, so they are compared here:
/// element 2 of the alias `0 to 3` is element 1 of the signal `3 downto 0`.
#[test]
fn an_index_of_an_alias_has_the_bounds_of_the_alias() {
    let ex = run(
        "entity top is port (q : out std_ulogic_vector(3 downto 0)); end;
         architecture rtl of top is alias r : std_ulogic_vector(0 to 3) is q;
         begin r(2) <= '1'; q(2) <= '0'; end;",
    );
    let bounds: Vec<(i32, i32)> = ex.modules[0]
        .exprs
        .iter()
        .filter_map(|e| match e {
            Expr::Index { left, right, .. } => Some((*left, *right)),
            _ => None,
        })
        .collect();
    assert_eq!(bounds, [(0, 3), (3, 0)]);
}

#[test]
fn a_constant_is_written_where_it_is_read() {
    check(
        "package p is type rom is array (0 to 1) of std_ulogic_vector(3 downto 0);
           constant k : rom := (x\"a\", x\"5\"); end package;
         library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.p.all;
         entity top is generic (g : bit_vector(1 downto 0) := \"01\"; s : string := \"ab\";
             c : std_ulogic := 'Z'; r : rom := k);
           port (a : in unsigned(0 downto 0); q, t : out std_ulogic_vector(3 downto 0)); end;
         architecture rtl of top is begin
           q <= k(to_integer(a)); t <= to_stdulogicvector(g) & k(1)(3 downto 2);
         end;",
        "\
module top g=\"01\" s=\"ab\" c='Z' r=<array>
  port in a a
  port out q q
  port out t t
  wire a: 1l[0:0]
  variable q: 4l[3:0]
  variable t: 4l[3:0]
  assign q = '{4l'a 4l'5}[(keep:1 a)]
  assign t = 4l'5
",
    );
}

#[test]
fn what_has_no_effect_on_the_logic_is_recorded() {
    let text = "entity top is port (a : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of top is
           attribute note : string; attribute note of q : signal is \"x\";
         begin
           assert a = '1' report \"low\";
           q <= a after 1 ns;
         end;";
    let ex = run(text);
    let text = format!("{HEAD}{text}");
    let found: Vec<_> = ex
        .constructs
        .iter()
        .map(|c| {
            let place = &text[c.span.start as usize..c.span.end as usize];
            (&*c.context, &*c.name, place)
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "concurrent",
                "concurrent assertion",
                "assert a = '1' report \"low\";"
            ),
            (
                "declaration",
                "attribute specification",
                "attribute note of q : signal is \"x\";"
            ),
            ("statement", "after delay", "q <= a after 1 ns;"),
        ]
    );
    for c in &ex.constructs {
        assert!(
            sc_frontend::lookup_vhdl(&c.context, &c.name).is_some(),
            "{} is not in the construct table",
            c.name
        );
    }
}

#[test]
fn a_place_names_its_file_by_the_position_in_the_sources() {
    let package = "package p is type st is (on_a, off_b); end package;";
    let top = "entity top is port (s : in work.p.st); end; architecture rtl of top is begin end;";
    let source = |path, text| Source {
        library: "work",
        path,
        text,
    };
    let ex = exchange(
        &[source("top.vhd", top), source("p.vhd", package)],
        "work",
        "top",
        Options::default(),
    )
    .unwrap();
    let paths: Vec<&str> = ex.files.iter().map(|f| &*f.path).collect();
    assert_eq!(paths, ["top.vhd", "p.vhd"]);
    assert_eq!(ex.modules[0].span.file, 0);
    let note = ex.diags[0].span.unwrap();
    assert_eq!((note.file, note.start), (1, 18));
}

#[test]
fn a_conditional_z_is_mapped_but_no_procedure_can_drive_it() {
    check_refused(
        "entity top is port (a, b : in std_ulogic; q : out std_logic); end;
         architecture rtl of top is begin q <= a when b = '1' else 'Z'; end;",
        "RTL0201",
        "\
module top
  port in a a
  port in b b
  port out q q
  wire a: 1l
  wire b: 1l
  variable q: 1l
  proc always Implicit
    if (eq:1l b 1l'1)
      q = a
    else
      q = 1l'0z1",
    );
}
