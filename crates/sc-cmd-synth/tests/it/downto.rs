//! `elaborate` of VHDL sources through `craft-downto`: what it stores, what it says, and that a run
//! with an error leaves the design as it was.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use craft_api::diag::{Diagnostic, Location};
use craft_api::knob::KnobValue;
use craft_db::{Db, LibSet, LoadedLib};
use craft_downto::Library;
use craft_frontend::elab_bundle::{ELAB_BUNDLE, ElabBundle};
use craft_frontend::rtl::Rtl;
use craft_kernel::Ctx;
use craft_word::{WORD, WORD_GOLDEN, WordIr};
use sc_cmd_synth::downto::{Request, elaborate};
use sc_cmd_synth::elaborate::{ElaborateParams, Elaborated};
use sc_libbuild::{LibInputs, SourceFile};
use serde_json::{Value, json};

use crate::collect::Collect;
use crate::libs;

/// A register of `n` bits with an asynchronous reset.
const REG: &str = "library ieee;
use ieee.std_logic_1164.all;
entity reg is
  generic (n : positive := 1);
  port (clk, rst : in std_ulogic;
        d : in std_ulogic_vector(n - 1 downto 0);
        q : out std_ulogic_vector(n - 1 downto 0));
end entity;
architecture rtl of reg is
begin
  process (clk, rst) is
  begin
    if rst = '1' then
      q <= (others => '0');
    elsif rising_edge(clk) then
      q <= d;
    end if;
  end process;
end architecture;
";

/// A counter of `width` bits in two registers of different width, with a cell for its carry.
const TOP: &str = "library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity top is
  generic (width : positive := 5);
  port (clk, rst : in std_ulogic;
        count : out std_ulogic_vector(width - 1 downto 0);
        low_is_0, even : out std_ulogic);
end entity;
architecture rtl of top is
  component \\sky130_fd_sc_hd__inv_2\\ is
    port (A : in std_ulogic; Y : out std_ulogic);
  end component;
  signal now, later : std_ulogic_vector(width - 1 downto 0);
begin
  later <= std_ulogic_vector(unsigned(now) + 1);
  low : entity work.reg generic map (n => 2)
    port map (clk, rst, later(1 downto 0), now(1 downto 0));
  high : entity work.reg generic map (n => width - 2)
    port map (clk, rst, later(width - 1 downto 2), now(width - 1 downto 2));
  inv : component \\sky130_fd_sc_hd__inv_2\\ port map (A => now(0), Y => even);
  low_is_0 <= '1' when now(1 downto 0) = \"00\" else '0';
  count <= now;
end architecture;
";

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static SET: OnceLock<LibSet> = OnceLock::new();
    SET.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let cells = std::fs::read_dir(dir.join("cells")).unwrap();
        let mut cells: Vec<_> = cells
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// A context whose design has the VHDL `sources`, each as library, path and text.
fn with(sources: &[(&str, &str, &str)]) -> Ctx {
    let sources = sources.iter();
    let sources = sources.map(|(l, p, t)| ((*l).to_owned(), (*p).to_owned(), (*t).to_owned()));
    of(Rtl::new_vhdl(sources.collect()).unwrap())
}

fn of(rtl: Rtl) -> Ctx {
    let mut c = Collect::standard().ctx(Db::new());
    let mut t = c.db.begin();
    t.set_extension(Arc::new(rtl)).unwrap();
    let _ = t.commit("read");
    c
}

fn add_cells(c: &mut Ctx) {
    let mut t = c.db.begin();
    t.set_libs(sky130().clone()).unwrap();
    let _ = t.commit("libs");
}

fn params(value: Value) -> ElaborateParams {
    serde_json::from_value(value).unwrap()
}

fn run(c: &mut Ctx, value: Value) -> Result<Elaborated, Diagnostic> {
    elaborate(c, &params(value))
}

/// The diagnostics emitted since the last call.
fn emitted(c: &mut Ctx) -> Vec<Diagnostic> {
    let all = c.env.events.take_sorted().0;
    all.into_iter().map(|(_, _, d)| d).collect()
}

/// Each diagnostic as its code, its message, and the file with the text of each place.
fn shown(c: &Ctx, diags: &[Diagnostic]) -> Vec<(String, String, Vec<String>)> {
    let design = c.db.snapshot().design;
    let rtl = design.ext::<Rtl>(&craft_frontend::rtl::RTL);
    let place = |at: &Location| match at {
        Location::Span { file, start, end } => {
            let text = rtl.unwrap().text(file).unwrap();
            let bytes = craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end);
            format!("{file}: {}", &text[bytes])
        }
        other @ Location::Object { .. } => panic!("{other:?}"),
    };
    let one = |d: &Diagnostic| {
        let places = d.locations.iter().map(place).collect();
        (d.code().as_str().to_owned(), d.message.clone(), places)
    };
    diags.iter().map(one).collect()
}

/// Everything that a failed run says, after the check that it changed nothing.
#[track_caller]
fn refused(c: &mut Ctx, value: Value) -> Vec<(String, String, Vec<String>)> {
    let before = c.db.snapshot().epoch;
    let error = run(c, value).unwrap_err();
    assert_eq!(
        c.db.snapshot().epoch,
        before,
        "a failed run changed the design"
    );
    assert!(c.db.snapshot().design.ext::<WordIr>(&WORD).is_none());
    let mut all = vec![error];
    all.extend(emitted(c));
    shown(c, &all)
}

fn said(code: &str, message: &str, places: &[&str]) -> (String, String, Vec<String>) {
    let places = places.iter().map(|p| (*p).to_owned()).collect();
    (code.to_owned(), message.to_owned(), places)
}

fn word(c: &Ctx) -> String {
    let design = c.db.snapshot().design;
    craft_word::print(design.ext::<WordIr>(&WORD).unwrap(), &design)
}

/// The smallest design: what the command stores, and that the recorded request gives the same Word
/// IR again.
#[test]
fn a_design_is_stored_with_its_request() {
    let mut c = with(&[("work", "reg.vhd", REG)]);
    let out = run(&mut c, json!({"top": ["Reg"], "parameters": ["N=3"]})).unwrap();
    assert_eq!((out.modules, out.instances), (1, 0));
    assert_eq!(out.tops, ["reg"]);
    assert!(word(&c).contains("reg \"q[2:0]\""), "{}", word(&c));
    assert_eq!(shown_codes(&mut c), [""; 0]);

    let design = c.db.snapshot().design;
    let golden = design.ext::<WordIr>(&WORD_GOLDEN);
    assert!(golden.is_some());
    let bytes = design.ext::<ElabBundle>(&ELAB_BUNDLE).unwrap().bytes();
    let request = Request::parse(&bytes).unwrap();
    assert_eq!(request.bytes(), bytes);
    let shape: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        shape,
        json!({
            "format": "sc-downto-request",
            "version": 1,
            "sources": [{"library": "work", "path": "reg.vhd", "text": REG}],
            "top": ["Reg"],
            "generics": [{"name": "N", "value": "3"}],
            "options": {"std": "vhdl-2008", "relaxed": true, "translate_off": true},
        })
    );
    let print = |r: &Request| {
        let lowered = r.read(Library::default()).unwrap();
        craft_word::print(&lowered.ir, &design)
    };
    let rtl = design.ext::<Rtl>(&craft_frontend::rtl::RTL).unwrap();
    let generics = [("N".to_owned(), "3".to_owned())];
    let options = craft_frontend::vhdl::VhdlOptions::default();
    let first = Request::new(rtl, &["Reg".to_owned()], &generics, options, true);
    assert_eq!(first, request);
    assert!(print(&request).contains("module \"reg\""));
    assert_eq!(print(&request), print(&first));
}

fn shown_codes(c: &mut Ctx) -> Vec<String> {
    let all = emitted(c);
    all.iter().map(|d| d.code().as_str().to_owned()).collect()
}

#[test]
fn bytes_that_are_no_request_are_refused() {
    let mut c = with(&[("work", "reg.vhd", REG)]);
    run(&mut c, json!({"top": ["reg"]})).unwrap();
    let design = c.db.snapshot().design;
    let bytes = design.ext::<ElabBundle>(&ELAB_BUNDLE).unwrap().bytes();
    let text = String::from_utf8(bytes).unwrap();
    let later = text.replace("\"version\":1", "\"version\":2");
    assert_eq!(
        Request::parse(later.as_bytes()).unwrap_err(),
        "the format `sc-downto-request` of version 2 is not `sc-downto-request` of version 1"
    );
    let other = text.replace("sc-downto-request", "sc-ghdl-request");
    assert!(Request::parse(other.as_bytes()).is_err());
    assert!(Request::parse(&text.as_bytes()[1..]).is_err());
}

/// A hierarchy with two parameter sets of one entity and a library cell goes through the passes
/// after the reading to the netlist, which is proved equal to the Word IR.
#[test]
fn a_hierarchy_with_a_cell_reaches_the_gate_level() {
    let mut c = with(&[("work", "reg.vhd", REG), ("work", "top.vhd", TOP)]);
    add_cells(&mut c);
    let out = run(&mut c, json!({"top": ["top"], "parameters": ["width=7"]})).unwrap();
    assert_eq!((out.modules, out.instances), (4, 3));
    assert_eq!(out.tops, ["top"]);
    let design = c.db.snapshot().design;
    let hierarchy = design.ext::<craft_db::HierRecord>(&craft_db::HIER).unwrap();
    assert_eq!(hierarchy.parameter_sets(), [("reg_1", "reg")]);
    let text = word(&c);
    for part in [
        "inst \"sky130_fd_sc_hd__inv_2\" \"inv\"",
        "library \"sky130_fd_sc_hd__inv_2\"",
        "reg \"q[1:0]\"",
        "reg \"q[4:0]\"",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let reg = Collect::standard();
    let mut call = |id: &str, params: Value| reg.commands[id].run_json(&mut c, params).unwrap();
    call("synthesize", json!({"from": "lower", "to": "map"}));
    let checked = call("synth.check", json!({}));
    let counts = ["registers", "outputs_unproved", "outputs_different"];
    assert_eq!(
        counts.map(|name| checked[name].clone()),
        [7, 0, 0],
        "{checked}"
    );
}

/// An entry of `black_boxes` with the generics of an entity makes its instances the cell, an entry
/// that names nothing is a warning, and a cell that does not fit is an error that changes nothing.
#[test]
fn an_entity_stands_for_the_cell_of_its_entry() {
    let text = "entity delay is
  generic (stages : positive; named : string := \"x\");
  port (A : in bit; X : out bit);
end entity;
architecture empty of delay is
begin
end architecture;
entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
begin
  u : entity work.delay generic map (stages => 4) port map (a, y);
end architecture;
";
    let mut c = with(&[("work", "t.vhd", text)]);
    add_cells(&mut c);
    let entry = |module: &str, stages: u32, cell: &str| {
        let parameters = [format!("stages={stages}")];
        json!({"module": module, "parameters": parameters, "ignore": ["named"], "cell": cell})
    };
    let boxes = |entries: &[Value]| json!({"top": ["t"], "black_boxes": entries});
    let all = refused(
        &mut c,
        boxes(&[entry("delay", 5, "sky130_fd_sc_hd__buf_2")]),
    );
    let message = "module `delay` is a black box, but no black-box entry matches its parameters: \
                   stages=4, named=\"x\"";
    assert_eq!(all, [said("RTL0266", message, &["t.vhd: delay"])]);
    let all = refused(
        &mut c,
        boxes(&[entry("delay", 4, "sky130_fd_sc_hd__inv_2")]),
    );
    let message = "black box `delay` as cell `sky130_fd_sc_hd__inv_2`: port `x` needs the pin \
                   `x[0]`, which the cell lacks";
    assert_eq!(all, [said("RTL0267", message, &["t.vhd: delay"])]);
    let good = entry("delay", 4, "sky130_fd_sc_hd__buf_2");
    let out = run(&mut c, boxes(&[good, entry("gone", 1, "X")])).unwrap();
    assert_eq!((out.modules, out.instances), (2, 1));
    let part = "inst \"sky130_fd_sc_hd__buf_2\" \"u\"";
    assert!(word(&c).contains(part), "{}", word(&c));
    let all = emitted(&mut c);
    let message = "black-box entry `gone` (stages=1) for cell `X` matches no module of the design";
    assert_eq!(shown(&c, &all), [said("RTL0268", message, &[])]);
}

/// Warnings and notes do not fail the run. They come in the order of the sources, whichever part of
/// the reader gives them, and equal ones are one.
#[test]
fn warnings_and_notes_do_not_fail_the_run() {
    let first = "library ieee;
use ieee.std_logic_1164.all;
entity leaf is
  port (a : in std_ulogic; y : out std_ulogic);
end entity;
architecture rtl of leaf is
  type state is (idle, busy, done);
  signal open_bit : std_ulogic;
  signal now : state;
begin
  -- synthesis translate_off
  assert false report \"on\";
  -- synthesis translate_on
  now <= busy after 1 ns when a = '1' else done after 1 ns;
  y <= open_bit when now = done else a;
end architecture;
";
    let second = "library ieee;
use ieee.std_logic_1164.all;
entity t is
  port (a : in std_ulogic; y, z : out std_ulogic);
end entity;
architecture rtl of t is
begin
  -- pragma translate_off
  assert false;
  -- pragma translate_on
  u : entity work.leaf port map (a, y);
  z <= '1' after 1 ns when a = 'X' else '0' after 1 ns;
end architecture;
";
    let mut c = with(&[("work", "z.vhd", first), ("work", "a.vhd", second)]);
    run(&mut c, json!({"top": ["t"]})).unwrap();
    let all = emitted(&mut c);
    assert_eq!(
        shown(&c, &all),
        [
            said(
                "RTL0459",
                "text between a start and an end comment is skipped: 2 regions skipped",
                &[]
            ),
            said(
                "RTL0430",
                "enumeration type `state` uses binary encoding (2 bits, 3 literals)",
                &["z.vhd: state"]
            ),
            said(
                "RTL0455",
                "signal `open_bit` is read and has bits that nothing drives",
                &["z.vhd: open_bit"]
            ),
            said(
                "RTL0301",
                "the delay of an assignment has no effect on the logic (2 uses)",
                &["z.vhd: now <= busy after 1 ns when a = '1' else done after 1 ns;"]
            ),
            said(
                "RTL0457",
                "a comparison with a metavalue is always false",
                &["a.vhd: a = 'X'"]
            ),
        ]
    );
}

/// Equal notes of a construct are one with the number of uses. One that names a type or a signal is
/// of that one, so each has its own, and only a place that two modules share is there once.
#[test]
fn equal_notes_of_different_objects_stay() {
    let part = |name: &str| {
        format!(
            "library ieee;
use ieee.std_logic_1164.all;
entity {name} is
  generic (n : integer := 0);
  port (a : in std_ulogic; y, z, q : out std_ulogic);
end entity;
architecture rtl of {name} is
  type state is (idle, busy, done);
  signal now : state := idle;
  signal s : std_ulogic;
  signal m : std_logic;
  signal r : std_ulogic := '0';
  attribute keep : string;
  attribute keep of m : signal is \"true\";
begin
  m <= a;
  m <= a;
  r <= m when rising_edge(a);
  q <= r;
  now <= busy after 1 ns when a = '1' else done after 1 ns;
  y <= '1' when now = done else '0';
  z <= s;
end architecture;
"
        )
    };
    let (first, second) = (part("first"), part("second"));
    let text = "library ieee;
use ieee.std_logic_1164.all;
entity t is
  port (a : in std_ulogic; y, z, q : out std_ulogic_vector(2 downto 0));
end entity;
architecture rtl of t is
begin
  u : entity work.first port map (a, y(0), z(0), q(0));
  v : entity work.second port map (a, y(1), z(1), q(1));
  w : entity work.second generic map (1) port map (a, y(2), z(2), q(2));
end architecture;
";
    let mut c = with(&[
        ("work", "b.vhd", &first),
        ("work", "a.vhd", &second),
        ("work", "t.vhd", text),
    ]);
    run(&mut c, json!({"top": ["t"]})).unwrap();
    let all = emitted(&mut c);
    let of = |file: &str| {
        let initial = "the initial value of signal `now` has no effect where the signal is driven";
        [
            said(
                "RTL0430",
                "enumeration type `state` uses binary encoding (2 bits, 3 literals)",
                &[&format!("{file}: state")],
            ),
            said("RTL0301", initial, &[&format!("{file}: now")]),
            said(
                "RTL0455",
                "signal `s` is read and has bits that nothing drives",
                &[&format!("{file}: s")],
            ),
            said(
                "RTL0456",
                "bits [0:0] of signal `m` have 2 drivers with the same value",
                &[&format!("{file}: m")],
            ),
            said(
                "RTL0301",
                "no register or latch holds `m`, so its attribute `keep` has no effect",
                &[&format!("{file}: keep")],
            ),
            said(
                "RTL0301",
                "the initial value of `r` has no effect: a register or latch starts unknown",
                &[&format!("{file}: r <= m when rising_edge(a);")],
            ),
        ]
    };
    let delay = said(
        "RTL0301",
        "the delay of an assignment has no effect on the logic (2 uses)",
        &["b.vhd: now <= busy after 1 ns when a = '1' else done after 1 ns;"],
    );
    let mut want = of("b.vhd").to_vec();
    want.push(delay);
    want.extend(of("a.vhd"));
    assert_eq!(shown(&c, &all), want);
}

/// A name that a skipped region declares is unknown, so a refused run says too that there are
/// regions.
#[test]
fn a_refused_run_says_that_regions_are_skipped() {
    let text = |statement: &str| {
        format!(
            "entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
  -- synthesis translate_off
  signal s : bit;
  -- synthesis translate_on
begin
  {statement}
end architecture;
"
        )
    };
    let skipped = said(
        "RTL0459",
        "text between a start and an end comment is skipped: 1 region skipped",
        &[],
    );
    for (statement, code, message, place) in [
        ("y <= s;", "RTL0448", "s is not declared", "t.vhd: s"),
        (
            "y <= a; process is begin wait for 1 ns; end process;",
            "RTL0451",
            "not supported: the process waits for a time (DT0707)",
            "t.vhd: wait for 1 ns;",
        ),
    ] {
        let mut c = with(&[("work", "t.vhd", &text(statement))]);
        let all = refused(&mut c, json!({"top": ["t"]}));
        assert_eq!(all, [said(code, message, &[place]), skipped.clone()]);
    }
}

/// A further place in a package that comes with `downto` is a part of the message.
#[test]
fn a_further_place_in_a_bundled_file_is_named() {
    let text = "library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity t is
  port (y : out unsigned(3 downto 0));
end entity;
architecture rtl of t is
  constant c : unsigned(3 downto 0) := \"1010\" / unsigned'(\"0000\");
begin
  y <= c;
end architecture;
";
    let mut c = with(&[("work", "t.vhd", text)]);
    let all = refused(&mut c, json!({"top": ["t"]}));
    let at = &["t.vhd: \"1010\" / unsigned'(\"0000\")"][..];
    assert_eq!(
        all,
        [
            said(
                "RTL0448",
                "index 4 is outside the index range 3 downto 0, in the call of \"/\"; evaluation \
                 stopped here (in `<ieee>/numeric_std-body.vhdl` of `downto`)",
                at
            ),
            said(
                "RTL0449",
                "assertion violation of severity error: \"NUMERIC_STD.DIVMOD: DIV, MOD, or REM by \
                 zero\", in the call of \"/\"; reported here (in \
                 `<ieee>/numeric_std-body.vhdl` of `downto`)",
                at
            ),
        ]
    );
}

/// An error stops the run with each one, its code of `downto` and every place that it names, in the
/// order of the sources.
#[test]
fn errors_come_with_their_places_and_change_nothing() {
    let bad = "entity b is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of b is
  signal s : bit;
  signal s : bit;
begin
  y <= nowhere;
end architecture;
";
    let top = "entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
begin
  y <= a and 3;
end architecture;
";
    let mut c = with(&[("work", "z.vhd", bad), ("work", "a.vhd", top)]);
    let top = json!({"top": ["t"]});
    let code = "RTL0448";
    assert_eq!(
        refused(&mut c, top.clone()),
        [
            said(
                code,
                "s is already declared in this declarative region; first declared here",
                &["z.vhd: s", "z.vhd: s"]
            ),
            said(code, "nowhere is not declared", &["z.vhd: nowhere"]),
            said(
                code,
                "no visible operator \"and\" accepts bit, universal_integer",
                &["a.vhd: a and 3"]
            ),
        ]
    );
    let error = run(&mut c, top).unwrap_err();
    assert_eq!(error.payload, json!({"downto": "DT0208"}));
}

/// What the lowering has no form for is an error at each place, and so is a directive without its
/// other half.
#[test]
fn refusals_come_with_their_places_and_change_nothing() {
    let text = "library ieee;
use ieee.std_logic_1164.all;
entity t is
  port (a, b, d : in std_ulogic; q : out std_ulogic);
end entity;
architecture rtl of t is
begin
  process (a, b) is
  begin
    if rising_edge(a) then
      q <= d;
    end if;
    if rising_edge(b) then
      q <= not d;
    end if;
  end process;
end architecture;
";
    let mut c = with(&[("work", "t.vhd", text)]);
    let message = "not supported: register with several clocks";
    assert_eq!(
        refused(&mut c, json!({"top": ["t"]})),
        [said("RTL0451", message, &["t.vhd: q <= d;"])]
    );
    let off = format!("{text}-- pragma translate_off\n");
    let mut c = with(&[("work", "t.vhd", &off)]);
    let message = "not supported: translate_off directive without a translate_on after it";
    assert_eq!(
        refused(&mut c, json!({"top": ["t"]})),
        [said(
            "RTL0451",
            message,
            &["t.vhd: -- pragma translate_off"]
        )]
    );
}

/// A package with the default of a parameter that is not static (IEEE 1076-2008 6.5.2), which the
/// relaxed rules take with a warning.
const DEVIATION: &str = "package p is
  impure function seed return integer;
  procedure step (n : integer := seed);
end package;
package body p is
  impure function seed return integer is begin return 1; end function;
  procedure step (n : integer := seed) is begin end procedure;
end package body;
";
/// What `downto` says of [`DEVIATION`].
const NOT_STATIC: &str = "the default expression of an interface object is not static, as seed is \
                          an impure function: it must be static (LRM 6.5.2, 9.4)";

/// A limit of the static evaluation leaves a value unknown, and the error at its use does not say
/// why. The warning that does comes with it, once, where it is in the sources.
#[test]
fn a_refusal_comes_with_the_limit_that_led_to_it() {
    let package = "package p is
  function f (n : integer) return integer;
end package;
package body p is
  function f (n : integer) return integer is
    variable i : integer := 0;
  begin
    while true loop
      i := n;
    end loop;
    return i;
  end function;
end package body;
";
    let text = "entity t is
  port (a, b : in bit; q : out bit; y, z : out integer);
end entity;
architecture rtl of t is
  constant c : integer := work.p.f(1);
begin
  process (a, b) is
  begin
    if a'event and a = '1' then
      q <= '0';
    end if;
    if b'event and b = '1' then
      q <= '1';
    end if;
  end process;
  process is
  begin
    wait for 1 ns;
    y <= 1;
  end process;
  z <= c;
end architecture;
";
    let mut c = with(&[("work", "z.vhd", package), ("work", "a.vhd", text)]);
    let unknown = "the value of constant c is not evaluated (limit) (in work.t(rtl))";
    let limit = "evaluation stopped: more than 10000000 steps, in the call of f";
    let wait = "not supported: the process waits for a time (DT0707)";
    let used = format!(
        "not supported: the design does not know the value of constant c (DT0700): {unknown}"
    );
    assert_eq!(
        refused(&mut c, json!({"top": ["t"]})),
        [
            said(
                "RTL0451",
                "not supported: register with several clocks",
                &["a.vhd: q <= '0';"]
            ),
            said("RTL0449", unknown, &["a.vhd: c"]),
            said("RTL0449", limit, &["a.vhd: work.p.f(1)"]),
            said("RTL0451", wait, &["a.vhd: wait for 1 ns;"]),
            said("RTL0451", &used, &["a.vhd: c"]),
        ]
    );
}

/// The warnings come with every kind of error, here with that of a component that has no cell.
#[test]
fn a_component_without_a_cell_comes_with_the_warnings_before_it() {
    let text = "entity t is
  port (a : in bit; y, z : out bit);
end entity;
architecture rtl of t is
  component cell is port (a : in bit; y : out bit); end component;
begin
  u : cell port map (a => a, y => y);
  v : cell port map (a => a, y => z);
end architecture;
";
    let mut c = with(&[("work", "z.vhd", DEVIATION), ("work", "a.vhd", text)]);
    let message = "black box `cell` as cell `cell`: no library set is loaded";
    // The first error is the one that the command returns, and the others follow in their order.
    assert_eq!(
        refused(&mut c, json!({"top": ["t"]})),
        [
            said("RTL0267", message, &["a.vhd: u"]),
            said("RTL0449", NOT_STATIC, &["z.vhd: seed"]),
            said("RTL0267", message, &["a.vhd: v"]),
        ]
    );
}

/// With the knob `frontend.translate_off` off, a region is refused and not read.
#[test]
fn a_region_is_refused_without_the_knob() {
    let text = format!("-- pragma translate_off\n-- pragma translate_on\n{REG}");
    let mut c = with(&[("work", "reg.vhd", &text)]);
    let knob = "frontend.translate_off".to_owned();
    c.env.knobs.insert(knob, KnobValue::Bool(false));
    let message = "not supported: translate_off directive: not in downto";
    assert_eq!(
        refused(&mut c, json!({"top": ["reg"]})),
        [said(
            "RTL0451",
            message,
            &["reg.vhd: -- pragma translate_off"]
        )]
    );
    let mut c = with(&[("work", "reg.vhd", REG)]);
    let knob = "frontend.translate_off".to_owned();
    c.env.knobs.insert(knob, KnobValue::Bool(false));
    run(&mut c, json!({"top": ["reg"]})).unwrap();
    assert_eq!(shown_codes(&mut c), [""; 0]);
}

/// A top or a generic that is not there, and a value that does not fit.
#[test]
fn a_top_or_a_generic_that_does_not_fit_is_refused() {
    let mut c = with(&[("work", "reg.vhd", REG)]);
    for (params, message) in [
        (json!({"top": ["gone"]}), "no unit work.gone"),
        (json!({"top": ["other.reg"]}), "no unit other.reg"),
        (
            json!({"top": ["reg"], "parameters": ["k=1"]}),
            "the root has no generic k",
        ),
        (
            json!({"top": ["reg"], "parameters": ["n=x"]}),
            "generic n: x is no value of its type",
        ),
        (
            json!({"top": ["reg"], "parameters": ["n=0"]}),
            "generic n=0: value 0 is outside the range 1 to 2147483647 of positive",
        ),
        (
            json!({"top": ["reg"], "parameters": ["n=1", "N=2"]}),
            "generic N has two values",
        ),
    ] {
        assert_eq!(refused(&mut c, params), [said("RTL0452", message, &[])]);
    }
}

/// The checks of the command for its parameters are those of every reader.
#[test]
fn the_parameters_of_the_command_are_checked() {
    let mut c = with(&[("work", "reg.vhd", REG)]);
    for (params, code) in [
        (json!({"top": []}), "RTL0008"),
        (json!({"top": [""]}), "RTL0008"),
        (json!({"top": ["reg"], "parameters": ["n"]}), "RTL0009"),
        (
            json!({"top": ["reg"], "black_boxes": [{"module": "1", "cell": "X"}]}),
            "RTL0011",
        ),
        (
            json!({"top": ["reg"], "black_boxes": [{"module": "a.b.c", "cell": "X"}]}),
            "RTL0011",
        ),
    ] {
        assert_eq!(refused(&mut c, params)[0].0, code);
    }
    let entry = json!({"top": ["reg"], "black_boxes": [{"module": "a.b.c", "cell": "X"}]});
    let message = "black-box entry `a.b.c` for cell `X` needs a module that is `entity` or \
                   `library.entity` and a cell name";
    assert_eq!(refused(&mut c, entry), [said("RTL0011", message, &[])]);
    let mut c = Collect::standard().ctx(Db::new());
    let error = run(&mut c, json!({"top": ["reg"]})).unwrap_err();
    assert_eq!(error.code().as_str(), "RTL0010");
}

/// What the settings ask for and `downto` does not do stops the run.
#[test]
fn a_setting_that_is_not_taken_stops_the_run() {
    let mut c = with(&[("work", "reg.vhd", REG)]);
    let message = "`downto` elaborates one top entity, and `top` names 2: reg, reg2";
    assert_eq!(
        refused(&mut c, json!({"top": ["reg", "reg2"]})),
        [said("RTL0453", message, &[])]
    );
    let knob = "frontend.vhdl_std".to_owned();
    c.env.knobs.insert(knob, KnobValue::Str("vhdl-2019".into()));
    let message = "`downto` reads IEEE Std 1076-2008 only: set `frontend.vhdl_std` to \
                   `vhdl-2008`, not to `vhdl-2019`";
    assert_eq!(
        refused(&mut c, json!({"top": ["reg"]})),
        [said("RTL0453", message, &[])]
    );
}

/// The knob `frontend.vhdl_relaxed` decides what becomes of a form outside the standard: the
/// default of a parameter that is not static (IEEE 1076-2008 6.5.2) is a warning or, with
/// the knob off, an error. An aggregate with `others` in an element of another aggregate (9.3.3.3)
/// is common and has no warning.
#[test]
fn the_relaxed_rules_turn_an_error_into_a_warning() {
    let text = "entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
begin
  y <= a;
end architecture;
";
    let files = [("work", "p.vhd", DEVIATION), ("work", "t.vhd", text)];
    let strict = |files| {
        let mut c = with(files);
        let knob = "frontend.vhdl_relaxed".to_owned();
        c.env.knobs.insert(knob, KnobValue::Bool(false));
        c
    };
    let mut c = with(&files);
    let top = json!({"top": ["t"]});
    let of = |code| said(code, NOT_STATIC, &["p.vhd: seed"]);
    run(&mut c, top.clone()).unwrap();
    let all = emitted(&mut c);
    assert_eq!(shown(&c, &all), [of("RTL0449")]);
    assert_eq!(all[0].payload, json!({"downto": "DT0902"}));
    assert_eq!(refused(&mut strict(&files), top.clone()), [of("RTL0448")]);

    let text = "entity t is
  port (y : out bit_vector(1 downto 0));
end entity;
architecture rtl of t is
  type words is array (0 to 1) of bit_vector(1 downto 0);
  constant ones : words := (others => (others => '1'));
begin
  y <= ones(0);
end architecture;
";
    let files = [("work", "t.vhd", text)];
    let mut c = with(&files);
    run(&mut c, top.clone()).unwrap();
    assert_eq!(shown_codes(&mut c), [""; 0]);
    let all = refused(&mut strict(&files), top);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].0, "RTL0448");
}

/// A variable that a process reads before it assigns it has one warning, however many instances
/// have the process, and an error without the relaxed rules.
#[test]
fn a_variable_that_is_read_early_has_one_warning() {
    let text = "entity leaf is port (a : in bit; q : out bit); end entity;
architecture rtl of leaf is begin
  process (all) variable v : bit; begin q <= v; v := a; end process;
end architecture;
entity t is port (a, b : in bit; x, y : out bit); end entity;
architecture rtl of t is begin
  one : entity work.leaf port map (a, x);
  two : entity work.leaf port map (b, y);
end architecture;
";
    let mut c = with(&[("work", "t.vhd", text)]);
    let top = json!({"top": ["t"]});
    let early = |all: &[(String, String, Vec<String>)], code: &str| {
        assert_eq!(all.len(), 1, "{all:#?}");
        let (found, message, places) = &all[0];
        assert_eq!(found, code);
        assert!(
            message.starts_with("variable v is read before"),
            "{message}"
        );
        assert_eq!(places, &["t.vhd: v", "t.vhd: v := a;"]);
    };
    early(&refused(&mut c, top.clone()), "RTL0448");
    let knob = "frontend.vhdl_relaxed".to_owned();
    c.env.knobs.insert(knob, KnobValue::Bool(true));
    run(&mut c, top).unwrap();
    let all = emitted(&mut c);
    let all = shown(&c, &all);
    assert_eq!(all[0], said("RTL0450", RELAXED, &[]));
    early(&all[1..], "RTL0449");
}

/// A cancel commits nothing, before the reading or after it.
#[test]
fn a_cancelled_run_changes_nothing() {
    let mut c = with(&[("work", "reg.vhd", REG)]);
    c.env.job.cancel();
    assert_eq!(refused(&mut c, json!({"top": ["reg"]}))[0].0, "KRN0003");
}

#[test]
fn a_design_without_vhdl_sources_has_no_top() {
    let mut c = with(&[]);
    assert_eq!(
        refused(&mut c, json!({"top": ["reg"]})),
        [said("RTL0452", "no unit work.reg", &[])]
    );
}

/// Two libraries have an entity of one name in files of one name. The top says which one it means,
/// and without a library it must be clear.
#[test]
fn libraries_keep_their_units_apart() {
    let unit = |op: &str| {
        format!(
            "entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
begin
  y <= {op} a;
end architecture;
"
        )
    };
    let (plain, inverted) = (unit(""), unit("not"));
    let mut c = with(&[
        ("one", "one/t.vhd", &plain),
        ("two", "two/t.vhd", &inverted),
    ]);
    let message = "the top t is in several libraries: one, two; name it as `library.entity`";
    assert_eq!(
        refused(&mut c, json!({"top": ["t"]})),
        [said("RTL0452", message, &[])]
    );
    run(&mut c, json!({"top": ["one.t"]})).unwrap();
    assert!(!word(&c).contains(" not %"), "{}", word(&c));
    run(&mut c, json!({"top": ["Two.T"]})).unwrap();
    assert!(word(&c).contains(" not %"), "{}", word(&c));
}

/// A top without a library is the unit of the only library that has an entity or a configuration of
/// its name, whatever else has the name.
#[test]
fn a_top_without_a_library_is_found_in_the_one_that_has_it() {
    let other = "package reg is end package;
package top is end package;
entity t is end entity;
architecture rtl of t is begin end architecture;
configuration setup of t is for rtl end for; end configuration;
";
    let sources = [
        ("cells", "other.vhd", other),
        ("lib", "reg.vhd", REG),
        ("Lib", "more.vhd", "package more is end package;"),
    ];
    let mut c = with(&sources);
    let message = "no entity or configuration top in the libraries cells, lib";
    // A package that is declared twice is no top either.
    let again = ("cells", "again.vhd", "package top is end package;");
    let twice = [sources[0], again, sources[1], sources[2]];
    assert_eq!(
        refused(&mut with(&twice), json!({"top": ["top"]})),
        [said("RTL0452", message, &[])]
    );
    assert_eq!(
        refused(&mut c, json!({"top": ["top"]})),
        [said("RTL0452", message, &[])]
    );
    // Nor does it hide the entity of its name in another library.
    let again = "package reg is end package;";
    let twice = [sources[0], ("cells", "again.vhd", again), sources[1]];
    let all = refused(&mut with(&twice), json!({"top": ["reg"]}));
    assert!(all.iter().all(|d| d.0 == "RTL0448"), "{all:?}");
    let message = "cells.top is neither an entity nor a configuration";
    assert_eq!(
        refused(&mut c, json!({"top": ["cells.top"]})),
        [said("RTL0452", message, &[])]
    );
    for top in ["reg", "REG", "lib.reg", "setup", "cells.setup"] {
        run(&mut c, json!({"top": [top]})).unwrap();
    }
}

/// An entity with two architectures, each in a file of its own.
const CHOICE: [(&str, &str, &str); 3] = [
    (
        "work",
        "leaf.vhd",
        "entity leaf is
  port (a : in bit; y : out bit);
end entity;
",
    ),
    (
        "work",
        "plain.vhd",
        "architecture plain of leaf is
begin
  y <= a;
end architecture;
",
    ),
    (
        "WORK",
        "inverted.vhd",
        "architecture inverted of leaf is
begin
  y <= not a;
end architecture;
",
    ),
];

/// A top with two instances of the entity of [`CHOICE`].
fn two_leaves(declarations: &str, instance: &str) -> String {
    format!(
        "entity t is
  port (a : in bit; y, z : out bit);
end entity;
architecture rtl of t is
  component leaf is port (a : in bit; y : out bit); end component;
  {declarations}
begin
  u : {instance} port map (a, y);
  v : {instance} port map (a, z);
end architecture;
"
    )
}

/// Where nothing names an architecture it is the one analysed last (IEEE 1076-2008 7.3.3), which
/// the order of the files says, also when another library is between them. A note says so once.
#[test]
fn the_last_of_several_architectures_is_used() {
    let [leaf, plain, inverted] = CHOICE;
    let other = ("other", "p.vhd", "package p is end package;");
    let direct = two_leaves("", "entity work.leaf");
    let bound = two_leaves("", "leaf");
    for (files, last, names) in [
        (
            [leaf, plain, other, inverted],
            "inverted",
            "plain, inverted",
        ),
        ([leaf, inverted, other, plain], "plain", "inverted, plain"),
    ] {
        let message = format!(
            "entity work.leaf has the architectures {names}, and nothing names one: {last} is used, \
             the last one in the order of the sources"
        );
        let note = said("RTL0466", &message, &[&format!("{last}.vhd: {last}")]);
        for (top, text) in [("work.leaf", ""), ("work.t", &direct), ("work.t", &bound)] {
            let mut sources = files.to_vec();
            if !text.is_empty() {
                // The order of the file with the instances does not count.
                sources.insert(1, ("work", "t.vhd", text));
            }
            let mut c = with(&sources);
            run(&mut c, json!({"top": [top]})).unwrap();
            let all = emitted(&mut c);
            assert_eq!(shown(&c, &all), std::slice::from_ref(&note), "{top} {text}");
            let found = word(&c);
            assert_eq!(found.contains(" not %"), last == "inverted", "{found}");

            // The recorded request has the files in this order.
            let design = c.db.snapshot().design;
            let bytes = design.ext::<ElabBundle>(&ELAB_BUNDLE).unwrap().bytes();
            let again = Request::parse(&bytes).unwrap().read(Library::default());
            let golden = design.ext::<WordIr>(&WORD_GOLDEN).unwrap();
            let print = |ir| craft_word::print(ir, &design);
            assert_eq!(print(&again.unwrap().ir), print(golden));
        }
    }
}

/// An entity has one note, also where its instances have different generics.
#[test]
fn the_choice_of_an_architecture_is_said_once() {
    let text = "entity leaf is
  generic (n : integer);
  port (a : in bit_vector(n downto 0); y : out bit_vector(n downto 0));
end entity;
architecture plain of leaf is begin y <= a; end architecture;
architecture inverted of leaf is begin y <= not a; end architecture;
entity t is
  port (a : in bit_vector(1 downto 0); y, z : out bit_vector(1 downto 0));
end entity;
architecture rtl of t is
begin
  z(1) <= a(1);
  u : entity work.leaf generic map (1) port map (a, y);
  v : entity work.leaf generic map (0) port map (a(0 downto 0), z(0 downto 0));
end architecture;
";
    let mut c = with(&[("work", "t.vhd", text)]);
    run(&mut c, json!({"top": ["t"]})).unwrap();
    assert_eq!(shown_codes(&mut c), ["RTL0466"]);
    assert_eq!(word(&c).matches(" not %").count(), 2);
}

/// An architecture that an instance or a configuration names is the one, without a note.
#[test]
fn a_named_architecture_is_used_whatever_the_order_is() {
    let all_plain = "for all : leaf use entity work.leaf(plain);";
    let through = "for all : leaf use configuration work.of_leaf;";
    let of_leaf = "configuration of_leaf of leaf is for plain end for; end configuration;\n";
    let of_t = "configuration of_t of t is for rtl
  for all : leaf use entity work.leaf(plain); end for;
end for; end configuration;\n";
    let bound = two_leaves("", "leaf");
    for (top, text) in [
        ("t", two_leaves("", "entity work.leaf(plain)")),
        ("t", two_leaves("", "configuration work.of_leaf") + of_leaf),
        ("t", two_leaves(all_plain, "leaf")),
        ("t", two_leaves(through, "leaf") + of_leaf),
        ("of_t", bound.clone() + of_t),
        ("of_leaf", of_leaf.to_owned()),
    ] {
        for order in [[0, 1, 2], [0, 2, 1]] {
            let mut sources = order.map(|i| CHOICE[i]).to_vec();
            sources.push(("work", "t.vhd", &text));
            let mut c = with(&sources);
            run(&mut c, json!({"top": [top]})).unwrap();
            assert_eq!(shown_codes(&mut c), [""; 0], "{text}");
            assert!(!word(&c).contains(" not %"), "{text}");
        }
    }
    // A configuration that the design does not use names nothing for it.
    let mut sources = CHOICE.to_vec();
    let text = bound + &of_t.replace("plain", "inverted");
    sources.push(("work", "t.vhd", &text));
    let mut c = with(&sources);
    run(&mut c, json!({"top": ["t"]})).unwrap();
    assert_eq!(shown_codes(&mut c), ["RTL0466"]);
    // What stands for a cell needs no architecture.
    let boxed = json!({"module": "leaf", "cell": "sky130_fd_sc_hd__buf_2"});
    let [leaf, plain, inverted] = CHOICE.map(|(.., text)| {
        let text = text.replace("y : out", "X : out");
        text.replace("y <=", "X <=")
    });
    let text = two_leaves("", "entity work.leaf");
    let mut c = with(&[
        ("work", "leaf.vhd", &leaf),
        ("work", "plain.vhd", &plain),
        ("work", "inverted.vhd", &inverted),
        ("work", "t.vhd", &text),
    ]);
    add_cells(&mut c);
    run(&mut c, json!({"top": ["t"], "black_boxes": [boxed]})).unwrap();
    assert_eq!(shown_codes(&mut c), [""; 0]);
}

/// What is wrong with the sources of the top is their error, at its place.
#[test]
fn a_top_without_one_architecture_is_an_error_of_the_sources() {
    let bare = "library ieee;
entity \\bare\\ is end entity;
configuration setup of \\bare\\ is for rtl end for; end configuration;
";
    let same = "entity same is end entity;
architecture a of same is begin end architecture;
architecture a of same is begin end architecture;
";
    let twice = "entity t is end entity;
architecture a of t is begin end architecture;
";
    let code = "RTL0448";
    let none = "entity work.\\bare\\ has no architecture body (LRM 7.3.3, 14.5.4)";
    let gone = "no architecture work.\\bare\\(rtl)";
    let again = "duplicate design unit work.same(a); also declared here";
    let with_error = |text: &str, top: &str, rule: &str, want: &[(&str, &[&str])]| {
        let mut c = with(&[("work", "a.vhd", text)]);
        let want: Vec<_> = want.iter().map(|(m, at)| said(code, m, at)).collect();
        assert_eq!(refused(&mut c, json!({"top": [top]})), want, "{top}");
        let error = run(&mut c, json!({"top": [top]})).unwrap_err();
        assert_eq!(error.payload, json!({"downto": rule}), "{top}");
    };
    let missing = (gone, &["a.vhd: rtl"][..]);
    let all = [(none, &["a.vhd: \\bare\\"][..]), missing];
    with_error(bare, "\\bare\\", "DT0430", &all);
    with_error(bare, "setup", "DT0202", &[missing]);
    let copies = &["a.vhd: a", "a.vhd: a"][..];
    with_error(same, "same", "DT0201", &[(again, copies), (again, copies)]);

    let mut c = with(&[("work", "z.vhd", twice), ("work", "b.vhd", twice)]);
    let all = refused(&mut c, json!({"top": ["t"]}));
    let entity = "duplicate design unit work.t; also declared here";
    assert_eq!(all[0], said(code, entity, &["z.vhd: t", "b.vhd: t"]));
    assert!(
        all.contains(&said(code, entity, &["b.vhd: t", "z.vhd: t"])),
        "{all:?}"
    );
    assert!(all.iter().all(|(code, ..)| code == "RTL0448"), "{all:?}");
    // So it is when the library is not given and there is another one.
    let mut c = with(&[
        ("work", "z.vhd", twice),
        ("work", "b.vhd", twice),
        ("other", "p.vhd", "package p is end package;"),
    ]);
    assert_eq!(refused(&mut c, json!({"top": ["t"]})), all);
}

/// The notes of the lowering have the code of their kind, and all of them are in the order of the
/// sources: those on the ports of pad wires stand between the others. An entry without a use has
/// no place and is before them.
#[test]
fn every_note_of_the_lowering_is_in_the_order_of_the_sources() {
    let wrap = "library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity wrap is
  port (pin, clk, rst : in std_logic; y, q : out std_logic);
end entity;
architecture rtl of wrap is
  component PAD is port (IO : inout std_logic; Y : out std_logic); end component;
  signal k : std_logic;
begin
  k <= pin;
  u : PAD port map (k, y);
  process (clk, rst) is
  begin
    if rst = '1' then
      q <= 'X';
    elsif rising_edge(clk) then
      q <= not rst;
    end if;
  end process;
end architecture;
";
    let text = "library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity t is
  port (a, b : in std_logic; n : in unsigned(3 downto 0); p : out std_logic;
        x, y, z : out std_logic; q : out unsigned(3 downto 0));
end entity;
architecture rtl of t is
begin
  z <= a;
  z <= a;
  q <= n / \"0000\";
  u : entity work.wrap port map (p, a, b, x, y);
end architecture;
";
    let mut c = with(&[("work", "z.vhd", wrap), ("work", "a.vhd", text)]);
    let mut t = c.db.begin();
    let pad = libs::library(vec![libs::cell("PAD", "IO:p Y:o")]);
    t.set_libs(pad).unwrap();
    let _ = t.commit("libs");
    let gone = json!({"module": "gone", "cell": "X"});
    run(&mut c, json!({"top": ["t"], "black_boxes": [gone]})).unwrap();
    let all = emitted(&mut c);
    let on_pad = |port: &str, module: &str, dir: &str| {
        format!(
            "port `{port}` of module `{module}` is declared {dir} and is on a pad wire (an `inout` \
             pin); it is lowered as an `inout` port"
        )
    };
    let reset = "a bit whose asynchronous value is a metavalue becomes 0";
    assert_eq!(
        shown(&c, &all),
        [
            said(
                "RTL0268",
                "black-box entry `gone` (no parameters) for cell `X` matches no module of the design",
                &[]
            ),
            said("RTL0279", &on_pad("pin", "wrap", "input"), &["z.vhd: pin"]),
            said("RTL0457", reset, &["z.vhd: q <= 'X';"]),
            said("RTL0279", &on_pad("p", "t", "output"), &["a.vhd: p"]),
            said(
                "RTL0456",
                "bits [0:0] of signal `z` have 2 drivers with the same value",
                &["a.vhd: z"]
            ),
            said(
                "RTL0458",
                "the result of a division by 0 is undefined",
                &["a.vhd: n / \"0000\""]
            ),
        ]
    );
}

/// A component without a cell does not wait for the refused constructs, also when the unit that has
/// both is there with two parameter sets.
#[test]
fn a_component_without_a_cell_comes_with_the_refused_constructs() {
    let leaf = "entity leaf is
  generic (n : natural);
  port (a, b, d : in bit; q, y : out bit);
end entity;
architecture rtl of leaf is
  component cell is port (a : in bit; y : out bit); end component;
begin
  u : cell port map (a => a, y => y);
  process (a, b) is
  begin
    if a'event and a = '1' then
      q <= d;
    end if;
    if b'event and b = '1' then
      q <= not d;
    end if;
  end process;
end architecture;
";
    let text = "entity t is
  port (a, b, d : in bit; q, r, y, z : out bit);
end entity;
architecture rtl of t is
  component lone is port (a : in bit; y : out bit); end component;
  signal s : bit;
begin
  v : entity work.leaf generic map (1) port map (a, b, d, q, y);
  w : entity work.leaf generic map (2) port map (a, b, d, r, s);
  x : lone port map (s, z);
end architecture;
";
    let mut c = with(&[("work", "z.vhd", leaf), ("work", "a.vhd", text)]);
    let no_cell = |name: &str, at: &str| {
        let message = format!("black box `{name}` as cell `{name}`: no library set is loaded");
        said("RTL0267", &message, &[at])
    };
    let clocks = "not supported: register with several clocks";
    assert_eq!(
        refused(&mut c, json!({"top": ["t"]})),
        [
            no_cell("cell", "z.vhd: u"),
            said("RTL0451", clocks, &["z.vhd: q <= d;"]),
            no_cell("lone", "a.vhd: x"),
        ]
    );
}

/// An entry of the black boxes names its entity as the top does: without a library when one library
/// has it.
#[test]
fn an_entry_of_the_black_boxes_names_one_entity() {
    let buffer = "entity delay is
  port (A : in bit; X : out bit);
end entity;
architecture rtl of delay is
begin
  X <= A;
end architecture;
";
    let text = "library one, two;
entity t is
  port (a : in bit; y, z : out bit);
end entity;
architecture rtl of t is
begin
  u : entity one.delay port map (a, y);
  v : entity two.delay port map (A => a, X => z);
end architecture;
";
    let of = |two: &str| {
        let mut c = with(&[
            ("two", "two.vhd", two),
            ("one", "one.vhd", buffer),
            ("work", "t.vhd", text),
        ]);
        add_cells(&mut c);
        c
    };
    let cell = "sky130_fd_sc_hd__buf_2";
    let boxes = |names: &[&str]| {
        let all = names.iter().map(|n| json!({"module": n, "cell": cell}));
        json!({"top": ["t"], "black_boxes": all.collect::<Vec<_>>()})
    };
    let message = "black-box entry `delay` names an entity of several libraries: one, two; name it \
                   as `library.entity`";
    // Two entities with other ports cannot be one cell, which is no error beside that of the entry.
    let ports = "port (A : in bit; X : out bit);";
    let other = buffer.replace(ports, "port (X : out bit; A : in bit);");
    assert_eq!(
        refused(&mut of(&other), boxes(&["delay"])),
        [said(
            "RTL0465",
            message,
            &["one.vhd: delay", "two.vhd: delay"]
        )]
    );
    let mut c = of(buffer);
    for (names, modules, cells) in [
        (&["Two.Delay"][..], 3, 1),
        (&["one.delay", "two.delay"], 2, 2),
        // The entry with the library is the one of its entity, and the other one is clear then.
        (&["delay", "one.delay"], 2, 2),
    ] {
        let out = run(&mut c, boxes(names)).unwrap();
        assert_eq!(out.modules, modules, "{names:?}");
        let found = word(&c).matches(&format!("inst \"{cell}\"")).count();
        assert_eq!(found, cells, "{names:?}");
        assert_eq!(shown_codes(&mut c), [""; 0], "{names:?}");
    }
}

/// A buffer with the body `x <= {of}`.
fn part(name: &str, of: &str) -> String {
    format!(
        "entity {name} is
  port (A : in bit; X : out bit);
end entity;
architecture rtl of {name} is
begin
  X <= {of};
end architecture;
"
    )
}

/// A top `t` with the instances `u` and `v` of `of`, and the component declarations `parts`.
fn two_parts(parts: &str, of: [&str; 2]) -> String {
    format!(
        "entity t is
  port (a : in bit; y, z : out bit);
end entity;
architecture rtl of t is
{parts}begin
  u : {} port map (a, y);
  v : {} port map (a, z);
end architecture;
",
        of[0], of[1]
    )
}

/// The parameters of a run with the top `t` and an entry for the cell `buf_2` for each of `names`.
fn buffers(names: &[&str]) -> Value {
    let all = names.iter();
    let all = all.map(|n| json!({"module": n, "cell": "sky130_fd_sc_hd__buf_2"}));
    json!({"top": ["t"], "black_boxes": all.collect::<Vec<_>>()})
}

/// An extended identifier is another name than the basic one with the same characters, so an entry
/// that fits both says nothing of which one is the cell.
#[test]
fn an_entry_takes_no_second_entity_of_its_name() {
    let basic = part("leaf", "A");
    let of = |extended: &str| {
        let other = part(extended, "not A");
        let second = format!("entity work.{extended}");
        let top = two_parts("", ["entity work.leaf", &second]);
        let mut c = with(&[
            ("work", "leaf.vhd", &basic),
            ("work", "other.vhd", &other),
            ("work", "t.vhd", &top),
        ]);
        add_cells(&mut c);
        c
    };
    for (extended, entry) in [
        ("\\leaf\\", "leaf"),
        ("\\leaf\\", "work.leaf"),
        ("\\Leaf\\", "Leaf"),
        ("\\Leaf\\", "work.Leaf"),
    ] {
        let message = format!(
            "black-box entry `{entry}` names the entity work.{extended} and the entity work.leaf, \
             and an entry stands for one of them; give the others another name"
        );
        let other = format!("other.vhd: {extended}");
        assert_eq!(
            refused(&mut of(extended), buffers(&[entry])),
            [said("RTL0465", &message, &[&other, "leaf.vhd: leaf"])],
            "{entry}"
        );
    }
    // An entry that fits one of them takes it, and the other one keeps its body.
    let run_one = |entries: &[&str]| {
        let mut c = of("\\Leaf\\");
        let out = run(&mut c, buffers(entries)).unwrap();
        assert_eq!(shown_codes(&mut c), [""; 0], "{entries:?}");
        let text = word(&c);
        let found = text.matches("inst \"sky130_fd_sc_hd__buf_2\"").count();
        (out.modules, found, text.contains("not"))
    };
    assert_eq!(run_one(&["leaf"]), (3, 1, true));
    assert_eq!(run_one(&["leaf", "Leaf"]), (2, 2, false));
}

/// A library makes an entry clear when the two names are in two of them.
#[test]
fn an_entry_with_a_library_takes_one_of_two_names() {
    let text = two_parts("", ["entity one.leaf", "entity two.\\leaf\\"]);
    let text = format!("library one, two;\n{text}");
    let mut c = with(&[
        ("one", "leaf.vhd", &part("leaf", "A")),
        ("two", "other.vhd", &part("\\leaf\\", "not A")),
        ("work", "t.vhd", &text),
    ]);
    add_cells(&mut c);
    let message = "black-box entry `leaf` names an entity of several libraries: one, two; name it \
                   as `library.entity`";
    assert_eq!(
        refused(&mut c, buffers(&["leaf"])),
        [said(
            "RTL0465",
            message,
            &["leaf.vhd: leaf", "other.vhd: \\leaf\\"]
        )]
    );
    let out = run(&mut c, buffers(&["one.leaf"])).unwrap();
    assert_eq!(out.modules, 3);
    assert!(word(&c).contains("not"), "{}", word(&c));
}

/// A component without an entity is the cell of its entry, and an entity with another name is not.
#[test]
fn an_entry_of_a_component_takes_no_entity_of_another_name() {
    let component = |name: &str| {
        format!("  component {name} is port (A : in bit; X : out bit); end component;\n")
    };
    let other = part("\\leaf\\", "not A");
    let text = two_parts(&component("leaf"), ["leaf", "entity work.\\leaf\\"]);
    let mut c = with(&[("work", "other.vhd", &other), ("work", "t.vhd", &text)]);
    add_cells(&mut c);
    let message = "black-box entry `leaf` names the component leaf and the entity work.\\leaf\\, \
                   and an entry stands for one of them; give the others another name";
    assert_eq!(
        refused(&mut c, buffers(&["leaf"])),
        [said(
            "RTL0465",
            message,
            &["t.vhd: u", "other.vhd: \\leaf\\"]
        )]
    );
    // Two components have no body that an entry could hide.
    let parts = component("leaf") + &component("\\leaf\\");
    let text = two_parts(&parts, ["leaf", "\\leaf\\"]);
    let mut c = with(&[("work", "t.vhd", &text)]);
    add_cells(&mut c);
    run(&mut c, buffers(&["leaf"])).unwrap();
    assert_eq!(shown_codes(&mut c), [""; 0]);
}

/// Entries that differ in the case of the name are entries of one entity, and so are two cases of
/// a parameter in one entry.
#[test]
fn a_name_has_no_case_in_the_entries_of_one_entity() {
    let leaf = part("leaf", "A").replace("  port", "  generic (w, \\W\\ : natural := 1);\n  port");
    let plain = leaf.replace("w, \\W\\", "w");
    let text = two_parts("", ["entity work.leaf"; 2]);
    let of = |leaf: &str| {
        let mut c = with(&[("work", "leaf.vhd", leaf), ("work", "t.vhd", &text)]);
        add_cells(&mut c);
        c
    };
    let entry = |module: &str, parameters: &[&str], ignore: &[&str], size: u32| {
        let cell = format!("sky130_fd_sc_hd__buf_{size}");
        json!({"module": module, "parameters": parameters, "ignore": ignore, "cell": cell})
    };
    let boxes = |all: &[Value]| json!({"top": ["t"], "black_boxes": all});
    let mut c = of(&plain);
    let all = refused(
        &mut c,
        boxes(&[
            entry("Leaf", &["w=1"], &[], 2),
            entry("LEAF", &["w=1"], &[], 4),
        ]),
    );
    let message = "module `Leaf` (w=1) matches black-box entries of the cells \
                   `sky130_fd_sc_hd__buf_2`, `sky130_fd_sc_hd__buf_4`";
    assert_eq!(all, [said("RTL0270", message, &["leaf.vhd: leaf"])]);
    // The generics choose between them.
    let out = run(
        &mut c,
        boxes(&[
            entry("Leaf", &["w=1"], &[], 2),
            entry("LEAF", &["w=2"], &[], 4),
        ]),
    );
    assert_eq!(out.unwrap().modules, 2);
    assert_eq!(shown_codes(&mut c), ["RTL0268"]);

    let message = "black-box entry `leaf` for cell `sky130_fd_sc_hd__buf_2` names the parameter \
                   `w` twice, also as `W`: a name of VHDL has no case";
    for twice in [
        entry("leaf", &["w=1", "W=1"], &[], 2),
        entry("leaf", &["w=1"], &["W"], 2),
    ] {
        let all = refused(&mut of(&plain), boxes(&[twice]));
        assert_eq!(all, [said("RTL0012", message, &["leaf.vhd: leaf"])]);
    }
    // Here they are the names of two generics.
    run(
        &mut of(&leaf),
        boxes(&[entry("leaf", &["w=1", "W=1"], &[], 2)]),
    )
    .unwrap();
}

/// The dot of an entry of the black boxes is the end of a library. So an extended identifier with
/// a dot has no entry, also where its text is equal to one, and the run says that the entry is for
/// nothing.
#[test]
fn a_dot_in_an_extended_identifier_is_no_library_of_an_entry() {
    let text = "library two;
entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
begin
  u : entity two.\\one.delay\\ port map (a, y);
end architecture;
";
    let delay = "entity \\one.delay\\ is
  port (A : in bit; X : out bit);
end entity;
architecture rtl of \\one.delay\\ is
begin
  X <= not A;
end architecture;
";
    let mut c = with(&[("two", "two.vhd", delay), ("work", "t.vhd", text)]);
    add_cells(&mut c);
    let cell = "sky130_fd_sc_hd__buf_2";
    let boxes = json!([{"module": "one.delay", "cell": cell}]);
    let out = run(&mut c, json!({"top": ["t"], "black_boxes": boxes})).unwrap();
    assert_eq!(out.modules, 2);
    assert!(!word(&c).contains(cell), "{}", word(&c));
    let message = format!(
        "black-box entry `one.delay` (no parameters) for cell `{cell}` matches no module of the \
         design"
    );
    let all = emitted(&mut c);
    assert_eq!(shown(&c, &all), [said("RTL0268", &message, &[])]);
}

/// A refused run also names the entries of the black boxes that are for nothing. The unit with the
/// error can hide whether an entry for an entity of the design fits, so that one is not named.
#[test]
fn a_refused_run_names_the_unused_entries() {
    let text = "entity leaf is
  generic (n : integer);
  port (a : in bit; y : out bit);
end entity;
architecture rtl of leaf is begin y <= a; end architecture;
entity t is
  port (a, b, d : in bit; q, y : out bit);
end entity;
architecture rtl of t is
begin
  process (a, b) is
  begin
    if a'event and a = '1' then
      q <= d;
    end if;
    if b'event and b = '1' then
      q <= d;
    end if;
  end process;
  u : entity work.leaf generic map (1) port map (d, y);
end architecture;
";
    let mut c = with(&[("work", "t.vhd", text)]);
    let boxes = json!([
        {"module": "gone", "cell": "X"},
        {"module": "leaf", "parameters": ["n=2"], "cell": "X"},
    ]);
    let all = refused(&mut c, json!({"top": ["t"], "black_boxes": boxes}));
    let codes: Vec<&str> = all.iter().map(|d| d.0.as_str()).collect();
    assert_eq!(codes, ["RTL0266", "RTL0268", "RTL0451"], "{all:?}");
    let message = "black-box entry `gone` (no parameters) for cell `X` matches no module of the \
                   design";
    assert_eq!(all[1], said("RTL0268", message, &[]));
}

/// An entry of a component with an entity names that entity, so a refused run does not call it
/// unused. What a generate statement hides can be of any entry, and then none is.
#[test]
fn a_refused_run_names_no_entry_that_may_have_a_use() {
    let parts = "  component leaf is port (A : in bit; X : out bit); end component;
  component lone is port (A : in bit; X : out bit); end component;
  signal s : bit;
";
    let text = two_parts(parts, ["leaf", "lone"]);
    let refusal = "begin\n  process is begin wait for 1 ns; s <= a; end process;\n  u :";
    let text = text.replace("begin\n  u :", refusal);
    let leaf = part("leaf", "A");
    let sources = [("work", "leaf.vhd", &*leaf), ("work", "t.vhd", &*text)];
    let codes = |all: Vec<(String, String, Vec<String>)>| -> Vec<String> {
        let of = |d: (String, String, Vec<String>)| match d.0.as_str() {
            "RTL0268" => d.1.split('`').nth(1).unwrap().to_owned(),
            _ => d.0,
        };
        all.into_iter().map(of).collect()
    };
    let mut c = with(&sources);
    add_cells(&mut c);
    assert_eq!(
        codes(refused(&mut c, buffers(&["leaf", "lone", "gone"]))),
        ["RTL0451", "gone"]
    );

    let package = "package p is
  function f (n : integer) return integer;
end package;
package body p is
  function f (n : integer) return integer is
    variable i : integer := 0;
  begin
    while true loop
      i := n;
    end loop;
    return i;
  end function;
end package body;
";
    let text = "entity t is
  port (a : in bit; y : out bit);
end entity;
architecture rtl of t is
begin
  g : if work.p.f(1) = 1 generate
    u : entity work.leaf port map (a, y);
  end generate;
end architecture;
";
    let mut c = with(&[
        ("work", "p.vhd", package),
        ("work", "leaf.vhd", &leaf),
        ("work", "t.vhd", text),
    ]);
    let all = codes(refused(&mut c, buffers(&["leaf", "gone"])));
    assert!(
        all.iter().all(|d| d.starts_with("RTL04")),
        "an entry is called unused: {all:?}"
    );
}

/// The unused entries also come when a cell or a pad is all that is wrong.
#[test]
fn a_cell_or_a_pad_that_is_wrong_hides_no_unused_entry() {
    let unused = "black-box entry `gone` (no parameters) for cell `sky130_fd_sc_hd__buf_2` matches \
                  no module of the design";
    let parts = "  component lone is port (A : in bit; X : out bit); end component;\n";
    let cell = two_parts(parts, ["lone", "lone"]);
    let pad = "library ieee; use ieee.std_logic_1164.all;
entity t is
  port (p : inout std_logic; y : out std_logic);
end entity;
architecture rtl of t is
begin
  y <= not p;
end architecture;
";
    for (text, code) in [(&*cell, "RTL0267"), (pad, "RTL0272")] {
        let mut c = with(&[("work", "t.vhd", text)]);
        add_cells(&mut c);
        let all = refused(&mut c, buffers(&["gone"]));
        // The first error is that of the command.
        assert_eq!(all[0].0, code, "{all:?}");
        assert_eq!(all[1], said("RTL0268", unused, &[]), "{all:?}");
        assert!(all[2..].iter().all(|d| d.0 == code), "{all:?}");
    }
}

/// The name of a top can be an extended identifier, and a dot in it is no end of a library.
#[test]
fn the_top_can_be_an_extended_identifier() {
    let text = REG.replace("entity reg is", "entity \\A.b\\ is");
    let text = text.replace("of reg is", "of \\A.b\\ is");
    let mut c = with(&[("lib", "t.vhd", &text)]);
    for top in ["\\A.b\\", "lib.\\A.b\\"] {
        run(&mut c, json!({"top": [top]})).unwrap();
    }
    assert_eq!(refused_top(&mut c, "\\a.b\\"), "RTL0452");
}

fn refused_top(c: &mut Ctx, top: &str) -> String {
    let error = run(c, json!({"top": [top]})).unwrap_err();
    error.code().as_str().to_owned()
}

/// A syntax error that hides the top is what the run says, not that the top is missing.
#[test]
fn a_syntax_error_in_the_top_is_not_a_missing_top() {
    let text = REG.replace("entity reg is", "entity reg iz");
    let mut c = with(&[("work", "reg.vhd", &text)]);
    let all = refused(&mut c, json!({"top": ["reg"]}));
    assert_eq!(all[0].0, "RTL0448", "{all:?}");
}

/// `read` takes UTF-8 only, and a source that has letters beyond ASCII has its places in bytes.
#[test]
fn places_are_bytes_of_the_utf8_text() {
    let text = "-- \u{e9}\u{2192}\nentity t is\n  port (y : out bit);\nend entity;
architecture rtl of t is\nbegin\n  y <= nowhere;\nend architecture;\n";
    let mut c = with(&[("work", "t.vhd", text)]);
    let all = refused(&mut c, json!({"top": ["t"]}));
    assert_eq!(all[0].2, ["t.vhd: nowhere"]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.vhd");
    std::fs::write(&path, b"-- \xe9\nentity t is end entity;\n").unwrap();
    let reg = Collect::standard();
    let mut c = reg.ctx(Db::new());
    let params = json!({"sources": [path], "roots": [format!("T={}", dir.path().display())]});
    let error = reg.commands["read"].run_json(&mut c, params).unwrap_err();
    assert_eq!(error.code().as_str(), "RTL0001", "{error:?}");
}

/// A design with `SystemVerilog` beside its VHDL needs both readers.
#[test]
fn a_design_with_systemverilog_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (sv, vhd) = (dir.path().join("t.sv"), dir.path().join("reg.vhd"));
    std::fs::write(&sv, "module t; endmodule\n").unwrap();
    std::fs::write(&vhd, REG).unwrap();
    let reg = Collect::standard();
    let mut c = reg.ctx(Db::new());
    let params = json!({"sources": [sv, vhd], "compilation_unit": "single", "roots": [format!("T={}", dir.path().display())]});
    reg.commands["read"].run_json(&mut c, params).unwrap();
    let message = "`downto` does not take a design with SystemVerilog or Verilog sources";
    assert_eq!(
        refused(&mut c, json!({"top": ["reg"]})),
        [said("RTL0453", message, &[])]
    );
}
