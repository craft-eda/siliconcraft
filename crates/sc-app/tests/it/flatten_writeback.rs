//! The hierarchy written back from a flat design that was edited after the flatten: the
//! written Verilog, read again and flattened, is the flat design (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_cmd_base::BuildId;
use craft_core::id::{InstId, NetId};
use craft_core::names::NameLookup;
use craft_db::{Db, Design, LibSet, LoadedLib, MasterRef, PortDir};
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::{Value, json};

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn ctx(reg: &Registry) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = craft_api::knob::KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    t.set_libs(sky130().clone()).unwrap();
    let _ = t.commit("setup");
    c
}

fn call(reg: &Registry, c: &mut Ctx, cmd: &str, params: Value) -> Result<Value, Diagnostic> {
    reg.command(cmd).unwrap().run_json(c, params)
}

const HIER_V: &str = "
module stage (clk, d, q);
  input clk;
  input d;
  output q;
  wire n0;
  sky130_fd_sc_hd__buf_1 b0 (.A(d), .X(n0));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(n0), .CLK(clk), .Q(q));
endmodule

module pair (clk, d, q);
  input clk;
  input [1:0] d;
  output [1:0] q;
  stage s0 (.clk(clk), .d(d[0]), .q(q[0]));
  stage s1 (.clk(clk), .d(d[1]), .q(q[1]));
endmodule

module top (clk, d, q, y);
  input clk;
  input [3:0] d;
  output [3:0] q;
  output y;
  wire m0;
  pair p0 (.clk(clk), .d(d[1:0]), .q(q[1:0]));
  pair p1 (.clk(clk), .d(d[3:2]), .q(q[3:2]));
  sky130_fd_sc_hd__nor2_1 u_nor (.A(q[0]), .B(q[3]), .Y(m0));
  sky130_fd_sc_hd__inv_1 u_inv (.A(m0), .Y(y));
endmodule
";

/// Reads `file` into a new context and flattens it.
fn read_flat(reg: &Registry, file: &Path) -> Ctx {
    let mut c = ctx(reg);
    call(reg, &mut c, "io.read_verilog", json!({"files": [file]})).unwrap();
    call(reg, &mut c, "design.flatten", json!({})).unwrap();
    c
}

/// Every module of the design as text lines: cells with their masters and connected pins,
/// nets with bit and constant, ports and buses, kept modules included.
fn view(d: &Design) -> BTreeMap<String, Vec<String>> {
    craft_db::view::view(
        d,
        craft_db::view::ViewOpts {
            sorted: true,
            // The reader adds every pin of a cell; a cell added by hand has the pins it was
            // given. An unconnected pin is not written.
            connected_only: true,
        },
    )
}

#[test]
fn an_edited_flat_design_is_written_as_a_hierarchy_that_flattens_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hier.v");
    std::fs::write(&src, HIER_V).unwrap();
    let reg = registry();
    let mut c = read_flat(&reg, &src);

    // Without edits the written text is the text that was read.
    let plain = dir.path().join("plain.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": plain, "hierarchy": "recorded"}),
    )
    .unwrap();
    let mut a = ctx(&reg);
    call(&reg, &mut a, "io.read_verilog", json!({"files": [src]})).unwrap();
    let original = dir.path().join("original.v");
    call(
        &reg,
        &mut a,
        "io.write_verilog",
        json!({"out": original, "hierarchy": "stored"}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&plain).unwrap(),
        std::fs::read_to_string(&original).unwrap()
    );

    // Edits: a buffer and its net inside p0/s1; one cell of p1/s0 resized; a port on the top.
    let flat = c.db.snapshot().design;
    let find_net = |name: &str| {
        (0..flat.nets.len())
            .find(|&n| *flat.nets.alive.get(n) && flat.net_name(n) == name)
            .map_or_else(|| panic!("no net {name}"), NetId::new)
    };
    let find_cell = |name: &str| {
        (0..flat.insts.len())
            .find(|&i| *flat.insts.alive.get(i) && flat.inst_name(i) == name)
            .map_or_else(|| panic!("no cell {name}"), InstId::new)
    };
    let libs = flat.libs.as_deref().unwrap();
    let buf1 = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__buf_1").unwrap());
    let buf2 = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__buf_2").unwrap());
    let top = flat.top.unwrap();
    let mut t = c.db.begin();
    let s1 = craft_db::TopScopes::of(&flat).by_path()["p0/s1"];
    let w = t.add_net(s1, "w", top).unwrap();
    let buf = t.add_inst(s1, "buf", top, buf1).unwrap();
    let pin = t.add_pin(buf, "A").unwrap();
    t.connect(pin, Some(find_net("p0/s1/n0"))).unwrap();
    let pin = t.add_pin(buf, "X").unwrap();
    t.connect(pin, Some(w)).unwrap();
    // The flop's D pin moves to the new net.
    let f0 = find_cell("p0/s1/f0");
    let d_pin = flat
        .pins_of(f0)
        .into_iter()
        .find(|&p| flat.name(*flat.pins.port.get(p.raw())) == "D")
        .unwrap();
    t.connect(d_pin, Some(w)).unwrap();
    t.set_master(find_cell("p1/s0/b0"), buf2).unwrap();
    let spare = t.add_net(craft_db::ROOT_SCOPE, "spare", top).unwrap();
    let port = t.add_port(top, "spare", None, PortDir::Input).unwrap();
    t.connect_port(port, Some(spare)).unwrap();
    let _ = t.commit("edit");
    let edited = c.db.snapshot().design;

    let written = dir.path().join("written.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": written, "hierarchy": "recorded"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&written).unwrap();
    // The three scopes that changed have modules of their own.
    for module in ["module stage_1 ", "module stage_2 ", "module pair_1 "] {
        assert!(text.contains(module), "{module}\n{text}");
    }
    let back = read_flat(&reg, &written);
    let want = view(&edited);
    let got = view(&back.db.snapshot().design);
    assert_eq!(got, want);
    let top = &got["top"];
    assert!(top.contains(&"inst p0/s1/buf sky130_fd_sc_hd__buf_1 A=p0/s1/n0,X=p0/s1/w".to_owned()));
    assert!(
        top.iter()
            .any(|l| l.starts_with("inst p1/s0/b0 sky130_fd_sc_hd__buf_2 "))
    );
    assert!(top.contains(&"port spare Input -> spare".to_owned()));
}

#[test]
fn write_hierarchy_without_a_flatten_is_db0025() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hier.v");
    std::fs::write(&src, HIER_V).unwrap();
    let mut c = ctx(&reg);
    call(&reg, &mut c, "io.read_verilog", json!({"files": [src]})).unwrap();
    let e = call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": dir.path().join("x.v"), "hierarchy": "recorded"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0025");
    assert_eq!(
        e.message,
        "the design has no recorded hierarchy; run design.flatten first"
    );
    assert!(!dir.path().join("x.v").exists());
}

#[test]
fn a_kept_block_is_written_as_it_is_and_the_scopes_around_it_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hier.v");
    std::fs::write(&src, HIER_V).unwrap();
    let reg = registry();
    let kept = |c: &mut Ctx| {
        call(&reg, c, "design.block", json!({"module": "stage"})).unwrap();
    };
    let mut c = ctx(&reg);
    call(&reg, &mut c, "io.read_verilog", json!({"files": [src]})).unwrap();
    kept(&mut c);
    call(&reg, &mut c, "design.flatten", json!({})).unwrap();
    let flat = c.db.snapshot().design;
    // Four instances of `stage` stay cells of the flat view, with the module as master.
    let modules: Vec<_> = view(&flat).into_keys().collect();
    assert_eq!(modules, ["stage", "top"]);
    let written = dir.path().join("written.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": written, "hierarchy": "recorded"}),
    )
    .unwrap();
    let mut back = ctx(&reg);
    call(
        &reg,
        &mut back,
        "io.read_verilog",
        json!({"files": [written]}),
    )
    .unwrap();
    kept(&mut back);
    call(&reg, &mut back, "design.flatten", json!({})).unwrap();
    assert_eq!(view(&back.db.snapshot().design), view(&flat));
}

/// The blake3 hash of `text`: the bytes of the written Verilog are pinned by it. The values were
/// taken from the writer before the scope of a cell was a column of the design, so a change of
/// the bytes is a change of the written output.
fn pinned(text: &str, want: &str) {
    let got = blake3::hash(text.as_bytes()).to_hex().to_string();
    assert_eq!(got, want, "the written Verilog changed:\n{text}");
}

fn write_v(reg: &Registry, c: &mut Ctx, hierarchy: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.v");
    call(
        reg,
        c,
        "io.write_verilog",
        json!({"out": out, "hierarchy": hierarchy}),
    )
    .unwrap();
    std::fs::read_to_string(out).unwrap()
}

/// A flattened design with a block: the stored and the recorded writer give the same bytes as
/// before the scope was a column.
#[test]
fn the_bytes_of_a_flattened_design_with_a_block_are_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hier.v");
    std::fs::write(&src, HIER_V).unwrap();
    let reg = registry();
    let mut c = ctx(&reg);
    call(&reg, &mut c, "io.read_verilog", json!({"files": [src]})).unwrap();
    call(&reg, &mut c, "design.block", json!({"module": "stage"})).unwrap();
    call(&reg, &mut c, "design.flatten", json!({})).unwrap();
    pinned(&write_v(&reg, &mut c, "stored"), PIN_BLOCK_STORED);
    pinned(&write_v(&reg, &mut c, "recorded"), PIN_BLOCK_RECORDED);
}

/// `io.write_verilog hierarchy=recorded` after a buffer is added inside a block.
#[test]
fn the_bytes_of_the_recorded_hierarchy_after_a_buffer_in_a_block_are_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hier.v");
    std::fs::write(&src, HIER_V).unwrap();
    let reg = registry();
    let mut c = read_flat(&reg, &src);
    let flat = c.db.snapshot().design;
    let libs = flat.libs.as_deref().unwrap();
    let buf1 = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__buf_1").unwrap());
    let top = flat.top.unwrap();
    let net_in = (0..flat.nets.len())
        .find(|&n| *flat.nets.alive.get(n) && flat.net_name(n) == "p0/s1/n0")
        .map(NetId::new)
        .unwrap();
    let mut t = c.db.begin();
    let at = craft_db::TopScopes::of(&flat).by_path()["p0/s1"];
    let w = t.add_net(at, "w", top).unwrap();
    let buf = t.add_inst(at, "buf", top, buf1).unwrap();
    let pin = t.add_pin(buf, "A").unwrap();
    t.connect(pin, Some(net_in)).unwrap();
    let pin = t.add_pin(buf, "X").unwrap();
    t.connect(pin, Some(w)).unwrap();
    let _ = t.commit("buffer");
    pinned(&write_v(&reg, &mut c, "recorded"), PIN_BUFFER_RECORDED);
}

const PIN_BLOCK_STORED: &str = "f55b9211c6de6b7e4d7744f50a0c3154d9e290bfef0f28bd1380c81792c742e3";
const PIN_BLOCK_RECORDED: &str = "dd93cc5a2c03bc78e400cd6265ae523861fa75fc44e2ddb302a371c791b92c31";
const PIN_BUFFER_RECORDED: &str =
    "d715c18569868235e9739c92071b8cdd4521d1d4073121df14e0e8ff9aa5aa68";

/// An instance whose name holds a `/` (an escaped identifier of a netlist that kept an old
/// hierarchy path) is a scope of several levels: the recorded writer gives it back as the
/// escaped identifier, and the written netlist flattens to the same design.
#[test]
fn an_instance_name_with_a_divider_is_written_back_as_an_escaped_identifier() {
    const SLASH_V: &str = "module leaf (input a, output y);
  sky130_fd_sc_hd__inv_1 g (.A(a), .Y(y));
endmodule

module top (input a, output y);
  wire m;
  leaf \\u_core/alu (.a(a), .y(m));
  leaf u2 (.a(m), .y(y));
endmodule
";
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("slash.v");
    std::fs::write(&src, SLASH_V).unwrap();
    let reg = registry();
    let mut c = read_flat(&reg, &src);
    let flat = c.db.snapshot().design;
    let cells: Vec<String> = (0..flat.insts.len())
        .filter(|&i| *flat.insts.alive.get(i))
        .map(|i| flat.inst_name(i).into_owned())
        .collect();
    assert!(cells.contains(&"u_core/alu/g".to_owned()), "{cells:?}");
    let text = write_v(&reg, &mut c, "recorded");
    assert!(text.contains("\\u_core/alu "), "{text}");
    let written = dir.path().join("written.v");
    std::fs::write(&written, &text).unwrap();
    let back = read_flat(&reg, &written);
    assert_eq!(view(&back.db.snapshot().design), view(&flat));
}
