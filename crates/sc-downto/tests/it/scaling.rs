//! The work grows with the size of the design, and not with its square or with the power of the
//! nesting.

use sc_downto::{Options, Source, elaborate, word};
use std::fmt::Write as _;
use std::time::Instant;

use crate::word::{HEAD, ops, run};

/// The number of ops grows by the same at each level. Work that doubles at each level would not
/// end at the greatest depth.
#[test]
fn an_operand_is_lowered_once_at_every_level() {
    for (target, open, leaf, close) in [
        ("q", "shift_right(", "a", ", 1)"),
        ("q", "shift_right(", "a", ", n)"),
        ("q", "\"sra\"(", "a", ", 1)"),
        ("q", "\"sra\"(", "a", ", n - 4)"),
        ("q", "rotate_left(", "a", ", 1)"),
        ("q", "rotate_left(", "a", ", n)"),
        ("q", "abs (", "a", ")"),
        ("q", "minimum(b, ", "a", ")"),
        ("q", "resize(resize(b * ", "a", ", 6), 4)"),
        ("q", "\"mod\"(b, ", "a", ")"),
        ("v", "\"mod\"(u, ", "u", ")"),
        ("v", "maximum(5, ", "u", ")"),
        ("q", "\"/\"(b, to_integer(", "a", "))"),
        ("k", "maximum(n, ", "n", ")"),
        (
            "c",
            "pair'(x => true, y => d) = pair'(x => ",
            "d",
            ", y => true)",
        ),
    ] {
        let size = |depth: usize| {
            let e = format!("{}{leaf}{}", open.repeat(depth), close.repeat(depth));
            let text = format!(
                "{HEAD}entity top is port (a, b : in signed(3 downto 0);
                   u : in unsigned(3 downto 0); n : in natural range 0 to 7; d : in boolean;
                   q : out signed(3 downto 0); v : out unsigned(3 downto 0);
                   k : out natural range 0 to 7; c : out boolean); end;
                 architecture rtl of top is type pair is record x, y : boolean; end record;
                 begin {target} <= {e}; end;"
            );
            ops(&run("top", &text).ir).len()
        };
        let (one, two, four) = (size(6), size(12), size(24));
        assert_eq!(four - two, 2 * (two - one), "{open}: {one}, {two}, {four}");
    }
}

/// `downto` reads the file once, and so does the lowering, whose search for the attribute `keep` is
/// in the file too. A search of the whole file for each unit would take many times as long as
/// `downto` here.
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "the test measures time and no result depends on it"
)]
fn the_time_for_many_design_units_of_one_file_is_near_that_of_downto() {
    let count = 4000;
    let mut text = String::new();
    let mut instances = String::new();
    for i in 0..count {
        let _ = writeln!(
            text,
            "library ieee; use ieee.std_logic_1164.all;
             entity e{i} is port (a : in std_ulogic; q : out std_ulogic); end;
             architecture rtl of e{i} is signal s : std_ulogic;
               attribute keep : boolean; attribute keep of s : signal is true;
             begin s <= not a; q <= s; end;"
        );
        let _ = writeln!(instances, "u{i} : entity work.e{i} port map (a, q({i}));");
    }
    let text = format!(
        "{text} library ieee; use ieee.std_logic_1164.all;
         entity top is port (a : in std_ulogic; q : out std_ulogic_vector(0 to {})); end;
         architecture rtl of top is begin {instances} end;",
        count - 1
    );
    let sources = [Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    }];
    let start = Instant::now();
    assert!(elaborate(&sources, "work", "top", Options::default()).is_ok());
    let of_downto = start.elapsed();
    let start = Instant::now();
    let found =
        word(&sources, "work", "top", Options::default()).unwrap_or_else(|e| panic!("{e:#?}"));
    let whole = start.elapsed();
    assert_eq!(found.ir.modules().len(), count + 1);
    assert!(whole < 4 * of_downto, "{whole:?} and {of_downto:?}");
}

/// The sets of metavalues of a table are made once, for its reads and for the writes to it. To make
/// them for each op takes more than five times as long as the same design without a metavalue.
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "the test measures time and no result depends on it"
)]
fn the_time_for_a_table_with_metavalues_is_near_that_of_one_without() {
    let rows: Vec<String> = (0..8192u32)
        .map(|i| format!("\"{:032b}\"", i.wrapping_mul(0x9e37_79b9)))
        .collect();
    let rows = rows.join(", ");
    let reads =
        "for j in 0 to 2047 loop q(j) <= '1' when k((i + j) mod 8192) = a else '0'; end loop;";
    let writes = "v := (others => (others => '0')); v(0) := k(0);
         for j in 0 to 2047 loop v((i + 3 * j) mod 8192) := a; end loop;
         q <= (others => '0'); if v(i) = b then q(0) <= '1'; end if;";
    for body in [reads, writes] {
        let time = |rows: &str| {
            let text = format!(
                "{HEAD}entity top is port (a, b : in std_ulogic_vector(31 downto 0);
                   i : in natural range 0 to 8191; q : out std_ulogic_vector(2047 downto 0)); end;
                 architecture rtl of top is
                   type table is array (0 to 8191) of std_ulogic_vector(31 downto 0);
                   constant k : table := ({rows});
                 begin process (all) is variable v : table; begin {body} end process; end;"
            );
            let source = Source {
                library: "work",
                path: "top.vhd",
                text: &text,
            };
            let start = Instant::now();
            let found = word(&[source], "work", "top", Options::default());
            assert!(found.is_ok(), "{body}");
            start.elapsed()
        };
        let plain = time(&rows);
        let with = time(&rows.replace("\"0", "\"-"));
        assert!(with < 4 * plain, "{with:?} and {plain:?}: {body}");
    }
}
