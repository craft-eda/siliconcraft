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
