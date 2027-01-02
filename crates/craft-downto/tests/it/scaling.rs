//! The work grows with the size of the design, and not with its square or with the power of the
//! nesting.

use craft_downto::{Options, Source, elaborate, word};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crate::word::{HEAD, ops, run};

/// Checks that `other` takes less than four times as long as `plain`. Other work on the machine only
/// adds time, so the shortest of up to five runs of each counts, made in turns. More work than that
/// fails in each of them.
#[allow(
    clippy::disallowed_methods,
    reason = "the tests measure time and no result depends on it"
)]
fn assert_near(what: &str, plain: impl Fn(), other: impl Fn()) {
    let time = |run: &dyn Fn()| {
        let start = Instant::now();
        run();
        start.elapsed()
    };
    let (mut least, mut with) = (Duration::MAX, Duration::MAX);
    for _ in 0..5 {
        least = least.min(time(&plain));
        with = with.min(time(&other));
        if with < 4 * least {
            return;
        }
    }
    panic!("{with:?} and {least:?}: {what}");
}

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

/// An assignment to a slice whose bounds depend on values has the same ops for any width, and a
/// constant of the width of the slice.
#[test]
fn a_write_to_a_slice_has_as_many_ops_for_each_width() {
    let all = |writes: usize, width: usize, len: usize| {
        let write = "if c(j) then q(n + j + LEN - 1 downto n + j) <= d(LEN - 1 downto 0); end if;";
        let write = write.replace("LEN", &len.to_string());
        let text = format!(
            "{HEAD}entity top is port (k : in std_ulogic; c : in std_ulogic_vector(0 to {last});
               n : in natural range 0 to 255; d, e : in std_ulogic_vector({top} downto 0);
               q : out std_ulogic_vector({top} downto 0)); end;
             architecture rtl of top is begin process (k) begin if rising_edge(k) then
               for j in 0 to {last} loop {write} end loop; end if; end process; end;",
            last = writes - 1,
            top = width - 1
        );
        ops(&run("top", &text).ir).len()
    };
    let (one, two, four) = (all(8, 512, 64), all(16, 512, 64), all(32, 512, 64));
    assert_eq!(four - two, 2 * (two - one), "{one}, {two}, {four}");
    assert_eq!(all(8, 1024, 64), one);
    assert_eq!(all(8, 1024, 512), one);
}

/// The ops of a memory of latches grow with its rows, and those of one bit in each alternative of
/// a `case` with the alternatives, whatever the order of the bits is.
#[test]
fn a_latch_has_ops_for_its_bits_and_its_writes() {
    let rows = |rows: usize| {
        let writes: Vec<String> = (0..4)
            .map(|i| format!("if b({i}) = '1' then m(a).b{i} <= d; end if; "))
            .collect();
        format!(
            "{HEAD}entity top is port (e : in std_ulogic; b : in std_ulogic_vector(3 downto 0);
               a, r : in natural range 0 to {last}; d : in std_ulogic_vector(7 downto 0);
               q : out std_ulogic_vector(31 downto 0)); end;
             architecture rtl of top is
               type row is record b0, b1, b2, b3 : std_ulogic_vector(7 downto 0); end record;
               type rows is array (0 to {last}) of row; signal m : rows;
             begin process (all) begin if e = '1' then {} end if; end process;
               q <= m(r).b3 & m(r).b2 & m(r).b1 & m(r).b0; end;",
            writes.concat(),
            last = rows - 1
        )
    };
    let bits = |bits: usize| {
        let arms: Vec<String> = (1..bits)
            .map(|i| format!("when {i} => m({}) <= d;\n", i * 37 % bits))
            .collect();
        format!(
            "{HEAD}entity top is port (e, d : in std_ulogic; a, r : in natural range 0 to {bits};
               q : out std_ulogic); end;
             architecture rtl of top is signal m : std_ulogic_vector({last} downto 0);
             begin process (all) begin if e = '1' then case a is when 0 => m(r) <= d;
               {} when others => null; end case; end if; end process; q <= m(r); end;",
            arms.concat(),
            last = bits - 1
        )
    };
    let count = |text: &str| ops(&run("top", text).ir).len();
    for (of, one) in [(&rows as &dyn Fn(usize) -> String, 32), (&bits, 64)] {
        let [one, two, four] = [1, 2, 4].map(|n| count(&of(n * one)));
        let (first, second) = (two - one, four - two);
        assert!(second <= 2 * first + first / 4, "{one}, {two}, {four}");
    }
}

/// No constant has the width of the whole array, or each write to a large one would have as much
/// text and take as much time as the array is large.
#[test]
fn a_constant_for_a_slice_is_as_narrow_as_the_slice() {
    let text = format!(
        "{HEAD}entity top is port (n : in natural range 0 to 255;
           d : in std_ulogic_vector(511 downto 0); q : out std_ulogic_vector(511 downto 0)); end;
         architecture rtl of top is begin process (all) begin q <= d;
           q(n + 15 downto n) <= x\"1234\"; end process; end;"
    );
    let all = ops(&run("top", &text).ir);
    let constants: Vec<&str> = (all.iter().filter(|op| op.contains(" = const ")))
        .filter_map(|op| op.rsplit_once(" : ").map(|(_, ty)| ty))
        .collect();
    assert_eq!(constants, ["i16", "i16"], "{all:#?}");
}

/// `downto` reads the file once, and so does the lowering, whose search for the attribute `keep` is
/// in the file too. A search of the whole file for each unit would take many times as long as
/// `downto` here.
#[test]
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
    assert_near(
        "many design units",
        || assert!(elaborate(&sources, "work", "top", Options::default()).is_ok()),
        || {
            let found = word(&sources, "work", "top", Options::default());
            let found = found.unwrap_or_else(|e| panic!("{e:#?}"));
            assert_eq!(found.ir.modules().len(), count + 1);
        },
    );
}

/// The sets of metavalues of a table are made once, for its reads and for the writes to it. To make
/// them for each op takes more than five times as long as the same design without a metavalue.
#[test]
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
    let slices = "v := (others => (others => '0')); v(0) := k(0);
         for j in 0 to 2047 loop v((i + 3 * j) mod 8191 to (i + 3 * j) mod 8191 + 1) := (a, b); end loop;
         q <= (others => '0'); if v(i) = b then q(0) <= '1'; end if;";
    for body in [reads, writes, slices] {
        let lower = |rows: &str| {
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
            let found = word(&[source], "work", "top", Options::default());
            assert!(found.is_ok(), "{body}");
        };
        let with = rows.replace("\"0", "\"-");
        assert_near(body, || lower(&rows), || lower(&with));
    }
}
