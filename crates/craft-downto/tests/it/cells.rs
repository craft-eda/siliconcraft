//! Components and entities that stand for library cells.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::{Diagnostic, Location};
use craft_db::LibSet;
use craft_downto::{BlackBox, Elaborated, Failure, Library, Options, Source, word};

use crate::libs::{cell, entry, library};
use crate::word::{print, top};

/// The cells, sorted by name, each with its pins sorted by name.
fn libs() -> LibSet {
    library(vec![
        cell("AND2x2_ASAP7_75t_R", "A:i B:i VDD:v Y:o"),
        cell("HA", "A:i B:i CO:o S:o"),
        cell("INVX1", "A:i Y:o"),
        cell("INVx1", "A:i Y:o"),
        cell("PADIO", "A:i IO:p Y:o"),
        cell("RAM_16x2", "A[0]:i A[1]:i CLK:c Q[0]:o Q[1]:o"),
        cell("RAM_8x2", "A[0]:i A[1]:i CLK:c Q[0]:o Q[1]:o"),
        cell("leaf", "A:i Y:o"),
        cell("leaf_1", "A:i Y:o"),
    ])
}

fn run(text: &str, black_boxes: &[BlackBox]) -> Result<Elaborated, Failure> {
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    let libs = libs();
    let options = Options {
        library: Library {
            libs: Some(&libs),
            black_boxes,
        },
        ..Options::default()
    };
    word(&[source], "work", "top", options).map_err(|e| e.failure)
}

fn built(text: &str, black_boxes: &[BlackBox]) -> Elaborated {
    run(text, black_boxes).unwrap_or_else(|e| panic!("{text}\n{e:#?}"))
}

/// The dot of an entry is the end of a library, and a component has none.
#[test]
fn a_component_with_a_dot_in_its_name_has_no_entry() {
    let text = "entity top is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of top is
  component \\lib.leaf\\ is
    port (A : in bit; Y : out bit);
  end component;
begin
  u : \\lib.leaf\\ port map (a, y);
end architecture;
";
    let Err(Failure::Cells(all)) = run(text, &[entry("lib.leaf", &[], &[], "leaf")]) else {
        panic!("a cell for another entity");
    };
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].message.contains("`lib.leaf`"), "{all:?}");
}

/// The instances and the library modules, without their places.
fn lines(found: &Elaborated) -> Vec<String> {
    let text = print(&found.ir);
    let mut out = Vec::new();
    let mut is_library = false;
    for line in text.lines() {
        is_library = line.starts_with("library") || (is_library && line != "}");
        if is_library || line.contains(" = inst ") || line.contains("  inst ") {
            out.push(line.split(" loc ").next().unwrap().trim().to_owned());
        }
    }
    out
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

/// The errors of the cells, or the refusals: each with the text of the place.
fn refused(text: &str, black_boxes: &[BlackBox]) -> Vec<String> {
    match run(text, black_boxes) {
        Err(Failure::Cells(all)) => all.iter().map(|d| say(text, d)).collect(),
        Err(Failure::Unsupported(all)) => all
            .iter()
            .map(|u| format!("{} @ {}", u.construct, &text[u.range.clone()]))
            .collect(),
        Err(e) => panic!("{text}\n{e:#?}"),
        Ok(found) => panic!("{text}\n{}", print(&found.ir)),
    }
}

const PORTS: &str = "clk : in std_ulogic; a : in std_ulogic_vector(1 downto 0);
    q : out std_ulogic_vector(1 downto 0); y : out std_ulogic";

const AND: [&str; 5] = [
    "library \"AND2x2_ASAP7_75t_R\" {",
    "%0 = input \"A\" : i1",
    "%1 = input \"B\" : i1",
    "%2 = output \"Y\" : i1",
    "%3 = inst \"AND2x2_ASAP7_75t_R\" \"u\" (%2, %1) : i1",
];

/// The names of VHDL have no case, and those of the cells have.
#[test]
fn a_component_is_the_cell_of_its_name_without_case() {
    for name in [
        "and2x2_asap7_75t_r",
        "AND2X2_ASAP7_75T_R",
        "\\AND2x2_ASAP7_75t_R\\",
    ] {
        let text = top(
            PORTS,
            &format!(
                "component {name} is port (a, b : in std_ulogic; y : out std_ulogic); end component;"
            ),
            &format!("q <= a; u : {name} port map (y => y, b => clk, a => a(0));"),
        );
        let found = built(&text, &[]);
        let all = lines(&found);
        assert_eq!(all[..4], AND[..4], "{name}");
        assert!(
            all[4].contains("= inst \"AND2x2_ASAP7_75t_R\" \"u\" ("),
            "{all:?}"
        );
        assert_eq!(found.unused, []);
    }
    for (name, pin) in [
        ("invx1", "a"),
        ("\\invx1\\", "a"),
        ("\\AND2X2_ASAP7_75t_R\\", "a"),
        ("nothing", "a"),
    ] {
        let text = top(
            PORTS,
            &format!(
                "component {name} is port ({pin} : in std_ulogic; y : out std_ulogic); end component;"
            ),
            &format!("q <= a; u : {name} port map (a(0), y);"),
        );
        let name = name.trim_matches('\\');
        assert_eq!(
            refused(&text, &[]),
            [format!(
                "RTL0267 u: black box `{name}` as cell `{name}`: the loaded library set has no such cell"
            )]
        );
    }
    for name in ["INVx1", "INVX1"] {
        let text = top(
            PORTS,
            &format!(
                "component \\{name}\\ is port (\\A\\ : in std_ulogic; y : out std_ulogic); end component;"
            ),
            &format!("q <= a; u : \\{name}\\ port map (a(0), y);"),
        );
        assert_eq!(
            lines(&built(&text, &[]))[0],
            format!("library \"{name}\" {{")
        );
    }
}

/// A component of a memory whose generics say which cell it is.
const RAM: &str = "component ram is
    generic (depth : natural := 8; init : std_ulogic_vector(3 downto 0) := \"1010\"; trace : boolean := false);
    port (clk : in std_ulogic; a : in std_ulogic_vector(1 downto 0) := \"01\";
      q : out std_ulogic_vector(1 downto 0)); end component;";

fn rams() -> Vec<BlackBox> {
    let of = |depth: &str, init: &str, cell: &str| {
        entry("RAM", &[("DEPTH", depth), ("init", init)], &["Trace"], cell)
    };
    vec![
        of("8", "\"1010\"", "RAM_8x2"),
        of("16", "\"1010\"", "RAM_16x2"),
        of("8", "\"0000\"", "RAM_16x2"),
    ]
}

#[test]
fn the_generics_of_a_component_choose_the_cell() {
    for (map, cell, unused) in [
        ("", "RAM_8x2", 2),
        ("generic map (depth => 8, trace => true)", "RAM_8x2", 2),
        ("generic map (16)", "RAM_16x2", 2),
        ("generic map (init => \"0000\")", "RAM_16x2", 2),
    ] {
        let text = top(
            PORTS,
            RAM,
            &format!("y <= clk; u : ram {map} port map (clk, a, q);"),
        );
        let found = built(&text, &rams());
        assert_eq!(
            lines(&found),
            [
                format!("library \"{cell}\" {{"),
                "%0 = input \"CLK\" : i1".to_owned(),
                "%1 = input \"A\" : i2".to_owned(),
                "%2 = output \"Q\" : i2".to_owned(),
                format!("%2 = inst \"{cell}\" \"u\" (%0, %1) : i2"),
            ]
        );
        assert_eq!(found.unused.len(), unused);
        assert_eq!(found.unused[0].code().as_str(), "RTL0268");
    }
    // Two cells of one component in one unit, one with an open port.
    let text = top(
        "clk : in std_ulogic; q, r : out std_ulogic_vector(1 downto 0)",
        RAM,
        "u : ram port map (clk => clk, q => q); v : ram generic map (16) port map (clk, \"10\", r);",
    );
    let found = built(&text, &rams());
    let all = lines(&found);
    assert!(
        all.contains(&"%3 = inst \"RAM_8x2\" \"u\" (%0, %2) : i2".to_owned()),
        "{all:?}"
    );
    let ir = print(&found.ir);
    assert!(ir.contains("const 0x1 : i2"), "{ir}");
    assert_eq!(found.unused.len(), 1);
}

#[test]
fn a_slice_that_moves_goes_to_the_pins_of_a_cell() {
    let text = top(
        "clk : in std_ulogic; a : in std_ulogic_vector(7 downto 0); i : in natural range 0 to 3;
         q : out std_ulogic_vector(1 downto 0)",
        RAM,
        "u : ram port map (clk, a(2 * i + 1 downto 2 * i), q);",
    );
    let found = built(&text, &rams());
    let ir = print(&found.ir);
    let shift = ir.lines().find(|line| line.contains(" = shiftx ")).unwrap();
    assert!(shift.contains(" : i2"), "{ir}");
    let value = shift.trim().split(" = ").next().unwrap();
    assert!(
        ir.contains(&format!("inst \"RAM_8x2\" \"u\" (%0, {value}) : i2")),
        "{ir}"
    );
}

#[test]
fn a_component_that_no_entry_fits_is_an_error() {
    let text = top(
        PORTS,
        RAM,
        "y <= clk; u : ram generic map (4) port map (clk, a, q);",
    );
    assert_eq!(
        refused(&text, &rams()),
        [
            "RTL0266 u: module `RAM` is a black box, but no black-box entry matches its parameters: \
             DEPTH=4, init=\"1010\", Trace=false"
        ]
    );
    let mut two = rams();
    two.push(entry(
        "RAM",
        &[("DEPTH", "4")],
        &["init", "Trace"],
        "RAM_8x2",
    ));
    two.push(entry("RAM", &[], &["DEPTH", "init", "Trace"], "RAM_16x2"));
    assert!(refused(&text, &two)[0].starts_with("RTL0270 u: module `RAM`"));
    assert_eq!(
        refused(&text, &[]),
        [
            "component `ram` with the generics depth=4, init=\"1010\", trace=false, which the library \
             cell of its name has not, and without an entry of the black boxes @ u"
        ]
    );
}

/// The names of the parameters of an entry are its own, so another entry with another case of a
/// name does not hide it. An entry with the name as `downto` gives it comes first.
#[test]
fn each_entry_has_its_own_case_of_a_name() {
    let of = |name: &str, value: &str, cell: &str| entry("ram", &[(name, value)], &[], cell);
    let ram = "component ram is generic (w : natural); port (clk : in std_ulogic;
        a : in std_ulogic_vector(1 downto 0); q : out std_ulogic_vector(1 downto 0));
        end component;";
    let text = |value: u32| {
        let body = format!("y <= clk; u : ram generic map ({value}) port map (clk, a, q);");
        top(PORTS, ram, &body)
    };
    let two = [of("w", "3", "RAM_8x2"), of("W", "2", "RAM_16x2")];
    for (value, cell) in [(3, "RAM_8x2"), (2, "RAM_16x2")] {
        let found = built(&text(value), &two);
        assert_eq!(lines(&found)[0], format!("library \"{cell}\" {{"));
        assert_eq!(found.unused.len(), 1, "{value}");
    }
    let same = [of("W", "3", "RAM_16x2"), of("w", "3", "RAM_8x2")];
    let found = built(&text(3), &same);
    assert_eq!(lines(&found)[0], "library \"RAM_8x2\" {");
    assert_eq!(found.unused.len(), 1);
    assert_eq!(
        refused(&text(4), &two),
        [
            "RTL0266 u: module `ram` is a black box, but no black-box entry matches its parameters: \
             w=4"
        ]
    );
    // Only the case of an extended identifier counts (15.4.3).
    let is_extended = text(2).replace("generic (w ", "generic (\\w\\ ");
    assert!(refused(&is_extended, &two)[0].starts_with("RTL0266 u: "));
}

/// The text of a value is that of a literal of its type.
#[test]
fn a_generic_of_each_type_has_a_text() {
    for (ty, value, want) in [
        ("integer", "-3", "-3"),
        ("boolean", "true", "true"),
        ("std_ulogic", "'X'", "'X'"),
        ("bit_vector(0 to 2)", "\"011\"", "\"011\""),
        ("string", "\"a b\"", "\"a b\""),
        ("real", "1.5", "1.5"),
        ("time", "2 ns", "2000000 fs"),
        ("severity_level", "warning", "warning"),
    ] {
        let text = top(
            PORTS,
            &format!("component c is generic (g : {ty}); port (a : in std_ulogic); end component;"),
            &format!("q <= a; y <= clk; u : c generic map ({value}) port map (clk);"),
        );
        assert_eq!(
            refused(&text, &[]),
            [format!(
                "component `c` with the generics g={want}, which the library cell of its name has \
                 not, and without an entry of the black boxes @ u"
            )]
        );
    }
    for (declarations, generic, map, want) in [
        (
            "",
            "type t",
            "t => bit",
            "generic type, `t`, of a black box @ t",
        ),
        (
            "function f (x : bit) return bit is begin return x; end;",
            "function g (x : bit) return bit",
            "g => f",
            "generic subprogram, `g`, of a black box @ g",
        ),
        (
            "type pair is record x, y : bit; end record;",
            "p : pair",
            "p => ('1', '0')",
            "generic without a value as text, `p`, of a black box @ p",
        ),
    ] {
        let text = top(
            PORTS,
            &format!(
                "{declarations} component c is generic ({generic}); port (a : in std_ulogic); end component;"
            ),
            &format!("q <= a; y <= clk; u : c generic map ({map}) port map (clk);"),
        );
        assert_eq!(refused(&text, &[]), [want]);
    }
}

/// Bit `k` of a port is the pin `k`, which a range that rises or an array of something else does
/// not say.
#[test]
fn a_port_without_the_order_of_the_pins_is_refused() {
    let box_of = |port: &str, actual: &str| {
        let text = top(
            PORTS,
            &format!(
                "type pair is record x, y : std_ulogic; end record;
                 type rows is array (1 downto 0) of std_ulogic_vector(0 downto 0);
                 signal p : pair; signal r : rows; signal n : natural range 0 to 3;
                 component ram is port (clk : in std_ulogic; a : in {port};
                   q : out std_ulogic_vector(1 downto 0)); end component;"
            ),
            &format!(
                "p <= (clk, clk); r <= (a(0 downto 0), a(1 downto 1)); n <= 1; y <= clk;
                 u : ram port map (clk, {actual}, q);"
            ),
        );
        refused(&text, &[entry("ram", &[], &[], "RAM_8x2")])
    };
    for (port, actual, want) in [
        ("std_ulogic_vector(0 to 1)", "a", "is declared [0:1]"),
        ("std_ulogic_vector(2 downto 1)", "a", "is declared [2:1]"),
        ("pair", "p", "is a record"),
        ("rows", "r", "is an array of other elements than bits"),
        ("natural range 0 to 3", "n", "is a number or an enumeration"),
    ] {
        let all = refused_starts(&box_of(port, actual));
        assert!(
            all[0].starts_with("RTL0271") && all[0].contains(want),
            "{all:?}"
        );
    }
    for (port, actual) in [
        ("std_ulogic", "clk"),
        ("std_ulogic_vector(2 downto 0)", "a & clk"),
    ] {
        let all = refused_starts(&box_of(port, actual));
        assert!(all[0].starts_with("RTL0267"), "{all:?}");
    }
}

fn refused_starts(all: &[String]) -> Vec<String> {
    assert_eq!(all.len(), 1, "{all:?}");
    all.to_vec()
}

#[test]
fn a_port_with_a_null_range_has_no_pin() {
    let text = top(
        PORTS,
        "component and2x2_asap7_75t_r is port (n : in std_ulogic_vector(-1 downto 0);
           a, b : in std_ulogic; y : out std_ulogic); end component;",
        "q <= a; u : and2x2_asap7_75t_r port map (\"\", a(0), a(1), y);",
    );
    let found = built(&text, &[]);
    assert_eq!(lines(&found)[..4], AND[..4]);
}

const ENTITY: &str = "library ieee; use ieee.std_logic_1164.all;
    entity deep is port (a : in std_ulogic; y : out std_ulogic); end;
    architecture rtl of deep is begin process (a) begin
      if rising_edge(a) then y <= '1'; end if; end process; end;
    library ieee; use ieee.std_logic_1164.all;
    entity ram is generic (depth : natural := 8);
      port (clk : in std_ulogic; a : in std_ulogic_vector(1 downto 0); q : out std_ulogic_vector(1 downto 0)); end;
    architecture sim of ram is begin u : entity work.deep port map (a(0), q(0)); q(1) <= 'Z'; end;";

/// An entity that an entry names is not looked into, and neither are those below it.
#[test]
fn an_entity_can_stand_for_a_cell() {
    let boxes = [
        entry("ram", &[("depth", "8")], &[], "RAM_8x2"),
        entry("ram", &[("depth", "16")], &[], "RAM_16x2"),
    ];
    let text = format!(
        "{ENTITY}\n{}",
        top(
            PORTS,
            "signal s : std_ulogic_vector(1 downto 0);",
            "y <= s(0); u : entity work.ram port map (clk, a, s);
             v : entity work.ram generic map (16) port map (clk, s, q);"
        )
    );
    let found = built(&text, &boxes);
    let names: Vec<_> = (found.ir.modules().iter())
        .map(|m| (found.ir.module_name(*m), found.ir.is_library(*m)))
        .collect();
    assert_eq!(
        names,
        [("RAM_8x2", true), ("RAM_16x2", true), ("top", false)]
    );
    assert_eq!(found.unused, []);
    assert_eq!(found.parameter_sets, []);
    // The entry of the same spelling is the one, whatever else there is.
    let mut more = boxes.to_vec();
    more.push(entry("RAM", &[], &["depth"], "leaf"));
    assert_eq!(built(&text, &more).unused.len(), 1);
    let text = format!(
        "{ENTITY}\n{}",
        top(
            PORTS,
            "",
            "y <= clk; u : entity work.ram generic map (4) port map (clk, a, q);"
        )
    );
    assert_eq!(
        refused(&text, &boxes),
        [
            "RTL0266 ram: module `ram` is a black box, but no black-box entry matches its parameters: \
             depth=4"
        ]
    );
    // Without an entry it is an entity like any other.
    let found = built(&text, &[]);
    assert!(found.ir.modules().iter().all(|m| !found.ir.is_library(*m)));
    let of_top = top("a : in std_ulogic; y : out std_ulogic", "", "y <= a;");
    let all = refused(&of_top, &[entry("TOP", &[], &[], "leaf")]);
    assert!(
        all[0].starts_with("RTL0269 top: module `TOP` is a black box and a top module"),
        "{all:?}"
    );
}

/// The errors of the cells come beside the refused uses, each once.
#[test]
fn a_refused_use_hides_no_missing_cell() {
    let text = top(
        PORTS,
        "component nothing is port (a : in std_ulogic; y : out std_ulogic); end component;",
        "u : nothing port map (a(0), y);
         process (clk, a) begin
           if rising_edge(clk) then q <= a; end if;
           if rising_edge(a(0)) then q <= not a; end if;
         end process;",
    );
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let refused = word(&[source], None, "top", Options::default()).unwrap_err();
    let Failure::Unsupported(uses) = refused.failure else {
        panic!("{:?}", refused.failure);
    };
    assert_eq!(uses[0].construct, "register with several clocks");
    let cells: Vec<_> = refused.cells.iter().map(|d| say(&text, d)).collect();
    assert_eq!(
        cells,
        ["RTL0267 u: black box `nothing` as cell `nothing`: no library set is loaded"]
    );
}

/// A name of the Word IR is one module.
#[test]
fn a_cell_and_a_unit_do_not_share_a_name() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is generic (n : natural := 0); port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of leaf is begin y <= a when n = 0 else not a; end;";
    let text = format!(
        "{leaf}\n{}",
        top(
            PORTS,
            "signal s : std_ulogic;",
            "q <= a; u : entity work.leaf port map (clk, s);
             v : entity work.leaf generic map (1) port map (s, y);"
        )
    );
    let found = built(&text, &[]);
    assert_eq!(
        found.parameter_sets,
        [("leaf_2".to_owned(), "leaf".to_owned())],
        "`leaf_1` is a cell"
    );
    let text = format!(
        "{leaf}\n{}",
        top(
            PORTS,
            "signal s : std_ulogic;
             component c is port (a : in std_ulogic; y : out std_ulogic); end component;",
            "q <= a; u : entity work.leaf port map (clk, s); v : c port map (s, y);"
        )
    );
    assert_eq!(
        refused(&text, &[entry("c", &[], &[], "leaf")]),
        ["component `c` as the cell `leaf` in a design that has a design entity of this name @ v"]
    );
}

/// The text of the Word IR without the places.
fn all_of(text: &str, black_boxes: &[BlackBox]) -> Vec<String> {
    let text = print(&built(text, black_boxes).ir);
    let lines = text.lines().map(|line| line.split(" loc ").next().unwrap());
    lines.map(|line| line.trim().to_owned()).collect()
}

/// A design with the components `c` and `d` for the cell `cell`, with the ports `first` and
/// `second`, and the instances `body`.
fn two(cell: &str, [first, second]: [&str; 2], ports: &str, body: &str) -> (String, [BlackBox; 2]) {
    let declarations = format!(
        "component c is port ({first}); end component;
         component d is port ({second}); end component;"
    );
    let text = top(ports, &declarations, body);
    (text, ["c", "d"].map(|n| entry(n, &[], &[], cell)))
}

const HA: &str = "x : in std_ulogic_vector(3 downto 0); p, q : out std_ulogic";

/// Each instance connects the pins of its names, whatever order its component has.
#[test]
fn a_second_component_lists_the_ports_of_a_cell_in_another_order() {
    let (text, boxes) = two(
        "HA",
        [
            "a, b : in std_ulogic; co, s : out std_ulogic",
            "s : out std_ulogic; b : in std_ulogic; co : out std_ulogic; a : in std_ulogic",
        ],
        HA,
        "u : c port map (x(0), x(1), p, open); v : d port map (q, x(2), open, x(3));",
    );
    assert_eq!(
        all_of(&text, &boxes),
        [
            "sc.word 1",
            "library \"HA\" {",
            "%0 = input \"A\" : i1",
            "%1 = input \"B\" : i1",
            "%2 = output \"CO\" : i1",
            "%3 = output \"S\" : i1",
            "}",
            "module \"top\" {",
            "%0 = input \"x\" : i4",
            "%1 = extract %0, 0 : i1",
            "%2 = extract %0, 1 : i1",
            "%3 = extract %0, 2 : i1",
            "%4 = extract %0, 3 : i1",
            "%5, %6 = inst \"HA\" \"u\" (%1, %2) : i1, i1",
            "%7, %8 = inst \"HA\" \"v\" (%4, %3) : i1, i1",
            "output \"p\" %5",
            "output \"q\" %8",
            "}"
        ]
    );
}

/// An output that the first component leaves out is a port of the library module, which a later
/// component connects, and the other way round.
#[test]
fn a_component_leaves_out_an_output_that_another_one_has() {
    let few = "b, a : in std_ulogic; s : out std_ulogic";
    let all = "co : out std_ulogic; a : in std_ulogic; s : out std_ulogic; b : in std_ulogic";
    let (text, boxes) = two(
        "HA",
        [few, all],
        HA,
        "u : c port map (x(1), x(0), p); v : d port map (q, x(2), open, x(3));",
    );
    assert_eq!(
        all_of(&text, &boxes),
        [
            "sc.word 1",
            "library \"HA\" {",
            "%0 = input \"B\" : i1",
            "%1 = input \"A\" : i1",
            "%2 = output \"S\" : i1",
            "%3 = output \"CO\" : i1",
            "}",
            "module \"top\" {",
            "%0 = input \"x\" : i4",
            "%1 = extract %0, 1 : i1",
            "%2 = extract %0, 0 : i1",
            "%3 = extract %0, 2 : i1",
            "%4 = extract %0, 3 : i1",
            "%5, %6 = inst \"HA\" \"u\" (%1, %2) : i1, i1",
            "%7, %8 = inst \"HA\" \"v\" (%4, %3) : i1, i1",
            "output \"p\" %5",
            "output \"q\" %8",
            "}"
        ]
    );
    let (text, boxes) = two(
        "HA",
        [all, few],
        HA,
        "u : c port map (q, x(2), open, x(3)); v : d port map (x(1), x(0), p);",
    );
    assert_eq!(
        all_of(&text, &boxes),
        [
            "sc.word 1",
            "library \"HA\" {",
            "%0 = input \"A\" : i1",
            "%1 = input \"B\" : i1",
            "%2 = output \"CO\" : i1",
            "%3 = output \"S\" : i1",
            "}",
            "module \"top\" {",
            "%0 = input \"x\" : i4",
            "%1 = extract %0, 2 : i1",
            "%2 = extract %0, 3 : i1",
            "%3 = extract %0, 1 : i1",
            "%4 = extract %0, 0 : i1",
            "%5, %6 = inst \"HA\" \"u\" (%1, %2) : i1, i1",
            "%7, %8 = inst \"HA\" \"v\" (%4, %3) : i1, i1",
            "output \"p\" %8",
            "output \"q\" %5",
            "}"
        ]
    );
}

/// A bus of outputs that is left out is one port.
#[test]
fn a_component_leaves_out_a_bus_of_outputs() {
    let (text, boxes) = two(
        "RAM_8x2",
        [
            "a : in std_ulogic_vector(1 downto 0); clk : in std_ulogic",
            "q : out std_ulogic_vector(1 downto 0); clk : in std_ulogic;
             a : in std_ulogic_vector(1 downto 0)",
        ],
        "x : in std_ulogic_vector(1 downto 0); k : in std_ulogic;
         q : out std_ulogic_vector(1 downto 0)",
        "u : c port map (x, k); v : d port map (q, k, x);",
    );
    assert_eq!(
        all_of(&text, &boxes),
        [
            "sc.word 1",
            "library \"RAM_8x2\" {",
            "%0 = input \"A\" : i2",
            "%1 = input \"CLK\" : i1",
            "%2 = output \"Q\" : i2",
            "}",
            "module \"top\" {",
            "%0 = input \"x\" : i2",
            "%1 = input \"k\" : i1",
            "%2 = inst \"RAM_8x2\" \"u\" (%0, %1) : i2",
            "%3 = inst \"RAM_8x2\" \"v\" (%0, %1) : i2",
            "output \"q\" %3",
            "}"
        ]
    );
}

/// A pad that the first component leaves out is a port of the library module too.
#[test]
fn a_component_leaves_out_a_pad_that_another_one_has() {
    let (text, boxes) = two(
        "PADIO",
        [
            "y : out std_ulogic; a : in std_ulogic",
            "io : inout std_ulogic; a : in std_ulogic; y : out std_ulogic",
        ],
        "x : in std_ulogic_vector(1 downto 0); w : inout std_ulogic; p, q : out std_ulogic",
        "u : c port map (p, x(0)); v : d port map (w, x(1), q);",
    );
    assert_eq!(
        all_of(&text, &boxes),
        [
            "sc.word 1",
            "library \"PADIO\" {",
            "%0 = input \"A\" : i1",
            "%1 = output \"Y\" : i1",
            "inout \"IO\" : i1",
            "}",
            "module \"top\" {",
            "%0 = input \"x\" : i2",
            "%1 = extract %0, 0 : i1",
            "%2 = extract %0, 1 : i1",
            "%3 = inst \"PADIO\" \"u\" (%1) : i1",
            "%4 = inst \"PADIO\" \"v\" (%2) : i1",
            "output \"p\" %3",
            "output \"q\" %4",
            "inout \"w\" : i1",
            "attach \"w\" port \"w\" 0..1, pin \"v\" \"IO\" 0..1",
            "}"
        ]
    );
}

#[test]
fn two_components_that_do_not_agree_on_a_cell_are_refused() {
    let ram = |first: &str, second: &str| {
        let (text, boxes) = two(
            "RAM_8x2",
            [first, second],
            PORTS,
            "y <= clk; u : c port map (a => a); v : d port map (a => a);",
        );
        refused(&text, &boxes)
    };
    let bus = "a : in std_ulogic_vector(1 downto 0); clk : in std_ulogic := '0'";
    let bits = "\\A[0]\\, \\A[1]\\ : in std_ulogic := '0'; clk : in std_ulogic := '0'";
    let (text, boxes) = two(
        "RAM_8x2",
        [bus, bits],
        PORTS,
        "y <= clk; u : c port map (a => a); v : d port map (clk => clk);",
    );
    assert_eq!(
        refused(&text, &boxes),
        [
            "RTL0267 v: black box `d` as cell `RAM_8x2`: port `A[0]` of 1 bit(s) is on pins that \
             are the port(s) `A` of 2 bit(s) where another module or an instance names this cell"
        ]
    );
    let wide = "a : in std_ulogic_vector(1 downto 0); clk : in std_ulogic := '0';
        q : out std_ulogic_vector(1 downto 0)";
    let narrow = "a : in std_ulogic_vector(1 downto 0); clk : in std_ulogic := '0';
        q : out std_ulogic_vector(0 downto 0)";
    assert_eq!(
        ram(wide, narrow),
        [
            "RTL0267 v: black box `d` as cell `RAM_8x2`: port `Q` has 1 bit(s), and 2 bit(s) \
             where another module or an instance names this cell"
        ]
    );
    let twice = "a : in std_ulogic_vector(1 downto 0); \\CLK\\ : in std_ulogic := '0';
        clk : in std_ulogic := '0'";
    assert_eq!(
        ram(bus, twice),
        ["RTL0267 v: black box `d` as cell `RAM_8x2`: two ports are the port `CLK` of the cell"]
    );
}

/// Registers before and after a black box: each reads what stands before it.
#[test]
fn a_cell_stands_between_two_registers() {
    let text = top(
        PORTS,
        "component RAM_8x2 is port (a : in std_ulogic_vector(1 downto 0); clk : in std_ulogic;
           q : out std_ulogic_vector(1 downto 0)); end component;
         signal s, t : std_ulogic_vector(1 downto 0);",
        "process (clk) begin if rising_edge(clk) then s <= a; q <= t; end if; end process;
         u : RAM_8x2 port map (clk => clk, q => t, a => s); y <= t(0);",
    );
    let lines = crate::word::ops(&built(&text, &[]).ir);
    let of_top = lines.iter().position(|l| l.contains("\"clk\"")).unwrap();
    assert_eq!(
        lines[of_top..],
        [
            "%0 = input \"clk\" : i1",
            "%1 = input \"a\" : i2",
            "%2 = extract %5, 0 : i1",
            "%3 = reg \"q[1:0]\" %0, %5 : i2",
            "%4 = reg \"s[1:0]\" %0, %1 : i2",
            "%5 = inst \"RAM_8x2\" \"u\" (%4, %0) : i2",
            "output \"q\" %3",
            "output \"y\" %2"
        ]
    );
}
