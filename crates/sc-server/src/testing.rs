//! Fixtures for the tests of this crate and of `craft-cli` (feature `testing`): a small checkpoint
//! and a private run directory.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::must_use_candidate,
    clippy::missing_panics_doc,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "test fixtures"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{FootprintId, LayerId, LibCellId};
use craft_db::library::{
    DelayKind, DesignRules, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass,
    MasterPin, PinDirection, PinThresholds, PinUse, RouteRules, Shape, Symmetry, Thresholds,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus};

use crate::{Config, Options, Stop};

/// The library, written to `dir/t.sclib`, where the checkpoint will find it again.
fn libset(dir: &Path) -> LibSet {
    libset_of(dir, bare_master(), Vec::new())
}

fn bare_master() -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: "BUF".into(),
        class: MasterClass::Core,
        size: Point { x: 100, y: 200 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

fn libset_of(dir: &Path, master: Master, layers: Vec<Layer>) -> LibSet {
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers,
        sites: Vec::new(),
        masters: vec![master],
        families: Vec::new(),
        footprints: vec![Footprint {
            members: vec![LibCellId::new(0)],
        }],
    };
    let path = dir.join("t.sclib");
    let meta = craft_db::library::format::Meta {
        tool_version: "test".into(),
        input_paths: Vec::new(),
    };
    let bytes = craft_db::library::format::encode(&library, [0; 32], &meta).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let digest = library.digest().unwrap();
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: path.display().to_string(),
            digest,
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// The design of [`write_checkpoint`] as a database, for a test that adds to it before it writes
/// the checkpoint.
pub fn fixture_db(dir: &Path) -> Db {
    fixture_with_layers(dir, Vec::new())
}

fn fixture_with_layers(dir: &Path, layers: Vec<Layer>) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_of(dir, bare_master(), layers)).unwrap();
    let top = t.add_module("top");
    let sub = t.add_module("sub");
    t.set_top(Some(top)).unwrap();
    let n0 = t.add_net(craft_db::ROOT_SCOPE, "n0", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
    let cell = MasterRef::LibCell(LibCellId::new(0));
    let u0 = t.add_inst(craft_db::ROOT_SCOPE, "u0", top, cell).unwrap();
    let u1 = t.add_inst(craft_db::ROOT_SCOPE, "u1", top, cell).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "sub0", top, MasterRef::Module(sub))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "leaf0", sub, cell)
        .unwrap();
    for (inst, pin, net) in [(u0, "a", n0), (u1, "a", n0), (u1, "b", n1)] {
        let p = t.add_pin(inst, pin).unwrap();
        t.connect(p, Some(net)).unwrap();
    }
    t.place(u0, Point { x: 100, y: 200 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    t.place(u1, Point { x: 500, y: 200 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    t.set_die(Some(Rect::new(
        Point { x: 0, y: 0 },
        Point {
            x: 10_000,
            y: 10_000,
        },
    )))
    .unwrap();
    let _ = t.commit("fixture");
    db
}

/// top: nets n0, n1; instances u0 (100, 200), u1 (500, 200) placed, sub0 (module `sub`);
/// module `sub` holds leaf0. Pins u0.a, u1.a -> n0 and u1.b -> n1. Die 10000 x 10000.
pub fn write_checkpoint(dir: &Path) -> PathBuf {
    let db = fixture_db(dir);
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let path = dir.join("in.sckpt");
    craft_db::checkpoint::write(&db, hash, "test", facts, &path).unwrap();
    path
}

fn wired_pin(name: &str, direction: PinDirection, shapes: Vec<Rect>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction,
        use_: PinUse::Signal,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        function: None,
        three_state: None,
        shapes: shapes
            .into_iter()
            .map(|rect| Shape {
                mask: None,
                layer: LayerId::new(0),
                rect,
            })
            .collect(),
        thresholds: PinThresholds::default(),
        max_fanout: None,
        fanout_load: None,
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

fn tech_layer(name: &str, kind: LayerKind) -> Layer {
    Layer {
        masks: None,
        name: name.into(),
        kind,
        direction: (kind == LayerKind::Routing).then_some(Direction::Horizontal),
        pitch: Point { x: 100, y: 100 },
        offset: Point { x: 0, y: 0 },
        width: 20,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

/// The cell of the wired fixtures: BUF, 100 x 200, with `a`, `n` (no shapes) and `z`.
fn wired_cell() -> Master {
    let mut master = bare_master();
    master.pins = vec![
        wired_pin("a", PinDirection::Input, vec![rect(10, 80, 30, 100)]),
        wired_pin("n", PinDirection::Input, Vec::new()),
        wired_pin("z", PinDirection::Output, vec![rect(70, 80, 90, 100)]),
    ];
    master
}

/// The layers of the wired fixtures: M1 (0), V1 (1, cut), M2 (2).
fn wired_layers() -> Vec<Layer> {
    vec![
        tech_layer("M1", LayerKind::Routing),
        tech_layer("V1", LayerKind::Cut),
        tech_layer("M2", LayerKind::Routing),
    ]
}

/// The design of [`write_wired_checkpoint`]: connectivity, pins with shapes and routing. Layers M1 (0), V1 (1), M2 (2); cell
/// BUF (100 x 200) with the pins `a` (input, centre (20, 90)), `n` (no shapes) and `z` (output,
/// centre (80, 90)). Net ids: nin 0, n0 1, nbig 2, nu 3.
///
/// - `u0` (100, 200) N: a on nin, z on n0. `u1` (500, 200) N: a on n0, z on nbig.
///   `u2` (900, 200) FN: a on n0, n on nu. `u3` to `u8` at x = 1300 + 400 i, y 200: a on nbig.
///   `u9` is not placed: a on nu. Instance ids are the numbers.
/// - The input port `pi` is on nin; its I/O pin is at (0, 150) with the shape (-5, -5, 5, 5).
/// - n0 is routed: a wire on M1 and one on M2, a special wire on M2 and a via. nbig has one wire.
///   Die 10000 x 10000.
pub fn wired_db(dir: &Path) -> Db {
    use craft_db::PlaceStatus::{Placed, Unplaced};
    use craft_db::route_tables::{RouteKind, Seg, Via, ViaRef};
    use craft_db::tables::PortDir;
    let (master, layers) = (wired_cell(), wired_layers());
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_of(dir, master, layers)).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let nets: Vec<_> = ["nin", "n0", "nbig", "nu"]
        .iter()
        .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
        .collect();
    let cell = MasterRef::LibCell(LibCellId::new(0));
    let inst = |t: &mut craft_db::Txn<'_>, name: &str, at: Option<(i32, Orient)>| {
        let i = t.add_inst(craft_db::ROOT_SCOPE, name, top, cell).unwrap();
        match at {
            Some((x, o)) => t.place(i, Point { x, y: 200 }, o, Placed).unwrap(),
            None => t
                .place(i, Point { x: 0, y: 0 }, Orient::N, Unplaced)
                .unwrap(),
        }
        i
    };
    let u0 = inst(&mut t, "u0", Some((100, Orient::N)));
    let u1 = inst(&mut t, "u1", Some((500, Orient::N)));
    let u2 = inst(&mut t, "u2", Some((900, Orient::FN)));
    let loads: Vec<_> = (0..6)
        .map(|i| {
            inst(
                &mut t,
                &format!("u{}", 3 + i),
                Some((1300 + 400 * i, Orient::N)),
            )
        })
        .collect();
    let u9 = inst(&mut t, "u9", None);
    let wire = |t: &mut craft_db::Txn<'_>, i, pin: &str, net| {
        let p = t.add_pin(i, pin).unwrap();
        t.connect(p, Some(net)).unwrap();
    };
    wire(&mut t, u0, "a", nets[0]);
    wire(&mut t, u0, "z", nets[1]);
    wire(&mut t, u1, "a", nets[1]);
    wire(&mut t, u1, "z", nets[2]);
    wire(&mut t, u2, "a", nets[1]);
    wire(&mut t, u2, "n", nets[3]);
    for l in loads {
        wire(&mut t, l, "a", nets[2]);
    }
    wire(&mut t, u9, "a", nets[3]);
    let pi = t.add_port(top, "pi", None, PortDir::Input).unwrap();
    t.connect_port(pi, Some(nets[0])).unwrap();
    let io = t.add_io_pin(pi).unwrap();
    t.set_io_pin_shape(io, None, rect(-5, -5, 5, 5)).unwrap();
    t.place_io_pin(io, Point { x: 0, y: 150 }, Orient::N, Placed)
        .unwrap();
    // Ports without a net: one with no I/O pin, one with an unplaced and then a placed I/O pin.
    t.add_port(top, "po", None, PortDir::Output).unwrap();
    let two = t.add_port(top, "two", None, PortDir::Output).unwrap();
    t.add_io_pin(two).unwrap();
    let placed = t.add_io_pin(two).unwrap();
    t.set_io_pin_shape(placed, None, rect(0, 0, 10, 10))
        .unwrap();
    t.place_io_pin(placed, Point { x: 50, y: 60 }, Orient::N, Placed)
        .unwrap();
    let (m1, v1, m2) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
    let p = |x, y| Point { x, y };
    t.add_seg(Seg::wire(nets[1], m1, p(0, 0), p(200, 0), 20))
        .unwrap();
    t.add_seg(Seg::wire(nets[1], m2, p(200, 0), p(200, 300), 20))
        .unwrap();
    t.add_seg(Seg::wire(nets[2], m1, p(2000, 0), p(2500, 0), 20))
        .unwrap();
    let special = Seg {
        kind: RouteKind::Special,
        ..Seg::wire(nets[1], m2, p(500, 500), p(700, 500), 40)
    };
    t.add_seg(special).unwrap();
    let def = t
        .add_via_def(
            "v12",
            m1,
            v1,
            m2,
            vec![
                craft_db::library::Shape::unmasked(m1, rect(-5, -5, 5, 5)),
                craft_db::library::Shape::unmasked(v1, rect(-3, -3, 3, 3)),
                craft_db::library::Shape::unmasked(m2, rect(-5, -5, 5, 5)),
            ],
            None,
        )
        .unwrap();
    t.add_via(Via {
        mask: craft_core::mask::ViaMask::NONE,
        net: nets[1],
        via: ViaRef::Design(def),
        at: p(200, 0),
        orient: Orient::N,
        kind: RouteKind::Regular,
        status: craft_db::route_tables::RouteStatus::Routed,
        shape: craft_db::route_tables::RouteShape::None,
    })
    .unwrap();
    t.set_die(Some(rect(0, 0, 10_000, 10_000))).unwrap();
    let _ = t.commit("fixture");
    db
}

/// [`fixture_db`] with the layers M1, V1 and M2 and two wide wires of the net `n0` on M1 and M2
/// (3 000 DBU long and 400 wide), so a tile has wires on two routing layers.
pub fn layered_fixture_db(dir: &Path) -> Db {
    use craft_db::route_tables::Seg;
    let mut db = fixture_with_layers(dir, wired_layers());
    let mut t = db.begin();
    let net = t
        .add_net(craft_db::ROOT_SCOPE, "nw", craft_core::id::ModuleId::new(0))
        .unwrap();
    let p = |x, y| Point { x, y };
    t.add_seg(Seg::wire(
        net,
        LayerId::new(0),
        p(1000, 2000),
        p(4000, 2000),
        400,
    ))
    .unwrap();
    t.add_seg(Seg::wire(
        net,
        LayerId::new(2),
        p(4000, 2000),
        p(4000, 5000),
        400,
    ))
    .unwrap();
    let _ = t.commit("wires");
    db
}

/// [`wired_db`] written as a checkpoint `dir/wired.sckpt`.
pub fn write_wired_checkpoint(dir: &Path) -> PathBuf {
    let db = wired_db(dir);
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let path = dir.join("wired.sckpt");
    craft_db::checkpoint::write(&db, hash, "test", facts, &path).unwrap();
    path
}

/// A flattened design with a recorded hierarchy, written to `dir/hier.sckpt`: `top` holds `u0`
/// and the hierarchies `blk` (module `B`: `b0` to `b3`) and `rest` (module `R`: `r0` to `r3`).
/// Every cell is BUF (100 x 200), placed in instance order at x = 300 i, y = 1000. Die 10000 x
/// 10000.
pub fn write_hier_checkpoint(dir: &Path) -> PathBuf {
    write_hier_checkpoint_with(dir, 4)
}

/// [`write_hier_checkpoint`] with `per` cells in each of `blk` and `rest`. The cells are placed
/// in instance order in rows of 100: cell `k` at x = 300 (k mod 100), y = 1000 + 400 (k div
/// 100). The die holds them (at least 10000 x 10000). With more than 24 000 cells in all, the
/// coarse levels of the hierarchy layer are rasters.
pub fn write_hier_checkpoint_with(dir: &Path, per: usize) -> PathBuf {
    hier_checkpoint(dir, per, [300, 400], false)
}

/// [`write_hier_checkpoint`] with a third level: `blk` holds the hierarchy `inner` (module `I`:
/// `i0` to `i3`), so the hierarchy has the levels `top`, `blk` and `rest`, `inner`.
pub fn write_deep_hier_checkpoint(dir: &Path) -> PathBuf {
    hier_checkpoint(dir, 4, [300, 400], true)
}

/// [`write_hier_checkpoint_with`] with the cells side by side (a pitch of 100 x 200, the size of a
/// cell), so a bin inside a hierarchy is covered whole.
pub fn write_hier_checkpoint_packed(dir: &Path, per: usize) -> PathBuf {
    hier_checkpoint(dir, per, [100, 200], false)
}

fn hier_checkpoint(dir: &Path, per: usize, [px, py]: [i32; 2], deep: bool) -> PathBuf {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset(dir)).unwrap();
    let cell = MasterRef::LibCell(LibCellId::new(0));
    let (top, b, r) = (t.add_module("top"), t.add_module("B"), t.add_module("R"));
    t.set_top(Some(top)).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "u0", top, cell).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "blk", top, MasterRef::Module(b))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "rest", top, MasterRef::Module(r))
        .unwrap();
    for i in 0..per {
        t.add_inst(craft_db::ROOT_SCOPE, &format!("b{i}"), b, cell)
            .unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, &format!("r{i}"), r, cell)
            .unwrap();
    }
    if deep {
        let i = t.add_module("I");
        t.add_inst(craft_db::ROOT_SCOPE, "inner", b, MasterRef::Module(i))
            .unwrap();
        for k in 0..per {
            t.add_inst(craft_db::ROOT_SCOPE, &format!("i{k}"), i, cell)
                .unwrap();
        }
    }
    let cells = i32::try_from((if deep { 3 } else { 2 }) * per + 1).unwrap();
    t.set_die(Some(Rect::new(
        Point { x: 0, y: 0 },
        Point {
            x: 10_000.max(px * cells.min(100)),
            y: 10_000.max(1000 + py * (cells / 100 + 1)),
        },
    )))
    .unwrap();
    let _ = t.commit("hier");
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("flat");
    let rows: Vec<u32> = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| {
                *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            })
            .collect()
    };
    let mut t = db.begin();
    for (k, row) in rows.into_iter().enumerate() {
        let k = i32::try_from(k).unwrap();
        t.place(
            craft_core::id::InstId::new(row),
            Point {
                x: px * (k % 100),
                y: 1000 + py * (k / 100),
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let _ = t.commit("placed");
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let path = dir.join("hier.sckpt");
    craft_db::checkpoint::write(&db, hash, "test", facts, &path).unwrap();
    path
}

/// A 0700 run directory under `base`.
pub fn run_dir(base: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let run = base.join(name);
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    run
}

/// Options of a read-only server over `checkpoint` in the run directory `run`.
#[must_use]
pub fn options(checkpoint: &Path, run: &Path) -> Options {
    Options {
        checkpoint: checkpoint.to_owned(),
        run: run.to_owned(),
        tool_version: "test".to_owned(),
        hermetic: false,
        build_threads: 2,
        on_demand: false,
        config: Config::default(),
        live: None,
    }
}

/// A running server.
pub struct Running {
    /// The socket.
    pub sock: PathBuf,
    /// The content id at the start.
    pub cid: String,
    /// True when the pyramid was reused.
    pub reused: bool,
    stop: Arc<Stop>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    /// Stops the server and waits for it.
    pub fn stop(&mut self) {
        self.stop.stop();
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Prepares a server and serves it on its own thread until the result is dropped or stopped.
pub fn start(opts: &Options) -> Running {
    let ready = crate::prepare(opts).unwrap();
    let cid = ready.state.content_id();
    let reused = ready.reused;
    let stop = Arc::new(Stop::default());
    let s2 = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("test-server".into())
        .spawn(move || {
            let note: crate::NoteFn = std::sync::Arc::new(|_| {});
            ready.serve(&s2, &note).unwrap();
        })
        .unwrap();
    Running {
        sock: opts.run.join("session.sock"),
        cid,
        reused,
        stop,
        thread: Some(thread),
    }
}

/// A placed design with `rows` rows of cells of several widths and `width` DBU across, one macro,
/// pins with shapes, nets that chain the cells and some blockages, written to `dir/demo.sckpt`
/// (its library is `dir/demo.sclib`). A demonstration for the viewers; the layout is made up.
#[doc(hidden)]
pub fn write_demo_checkpoint(dir: &Path, rows: i32, width: i32) -> PathBuf {
    use craft_core::id::LayerId;
    use craft_db::library::{
        Direction, Layer as TechLayer, LayerKind, MasterPin, PinDirection, PinThresholds, PinUse,
        Shape, Site, SiteClass,
    };
    let pin = |name: &str, direction, x: i32| MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction,
        use_: PinUse::Signal,
        cap_ff: 1.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        function: None,
        three_state: None,
        shapes: vec![Shape {
            mask: None,
            layer: LayerId::new(0),
            rect: Rect::new(Point { x, y: 60 }, Point { x: x + 20, y: 140 }),
        }],
        thresholds: PinThresholds::default(),
        max_fanout: None,
        fanout_load: None,
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    };
    let mut masters = Vec::new();
    let mut base = None;
    for (name, w, h) in [
        // Sorted by name, as a library requires.
        ("AOI", 400, 200),
        ("BIGMACRO", 12_000, 8_000),
        ("DFF", 700, 200),
        ("INV", 100, 200),
        ("NAND", 200, 200),
        ("NOR", 300, 200),
    ] {
        let mut m = Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: name.into(),
            class: if name == "BIGMACRO" {
                MasterClass::Block
            } else {
                MasterClass::Core
            },
            size: Point { x: w, y: h },
            site: None,
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: false,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins: vec![
                pin("A", PinDirection::Input, 20),
                pin("Z", PinDirection::Output, w - 60),
            ],
            obstructions: Vec::new(),
            seq: None,
            arcs: Vec::new(),
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: craft_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: craft_db::library::MasterLowPower::default(),
        };
        if base.is_none() {
            base = Some(m.clone());
        }
        m.name = name.into();
        masters.push(m);
    }
    let cells = u32::try_from(masters.len()).unwrap();
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "demo".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: vec![TechLayer {
            masks: None,
            name: "met1".into(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 340, y: 340 },
            offset: Point { x: 170, y: 170 },
            width: 140,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }],
        sites: vec![Site {
            name: "unit".into(),
            class: SiteClass::Core,
            size: Point { x: 100, y: 200 },
            symmetry: Symmetry::default(),
        }],
        masters,
        families: Vec::new(),
        footprints: vec![Footprint {
            members: (0..cells).map(LibCellId::new).collect(),
        }],
    };
    let lib_path = dir.join("demo.sclib");
    let meta = craft_db::library::format::Meta {
        tool_version: "demo".into(),
        input_paths: Vec::new(),
    };
    std::fs::write(
        &lib_path,
        craft_db::library::format::encode(&library, [0; 32], &meta).unwrap(),
    )
    .unwrap();
    let digest = library.digest().unwrap();
    let libs = LibSet::from_libraries(
        "demo",
        vec![LoadedLib {
            path: lib_path.display().to_string(),
            digest,
            library: Arc::new(library),
        }],
    )
    .unwrap();

    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let height = rows * 200;
    t.set_die(Some(Rect::new(
        Point { x: 0, y: 0 },
        Point {
            x: width,
            y: height,
        },
    )))
    .unwrap();
    // The macro sits in the middle; no cell is put under it.
    let macro_box = Rect::new(
        Point {
            x: width / 2 - 6_000,
            y: height / 2 - 4_000,
        },
        Point {
            x: width / 2 + 6_000,
            y: height / 2 + 4_000,
        },
    );
    let mac = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "core_macro",
            top,
            MasterRef::LibCell(LibCellId::new(1)),
        )
        .unwrap();
    t.place(mac, macro_box.lo, Orient::N, PlaceStatus::Fixed)
        .unwrap();
    for (i, (x0, y0, x1, y1)) in [
        (width / 8, height / 8, width / 8 + 6_000, height / 8 + 3_000),
        (
            width * 3 / 4,
            height / 5,
            width * 3 / 4 + 8_000,
            height / 5 + 2_000,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let _ = i;
        t.add_blockage(
            craft_db::BlockageKind::Placement,
            Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 }),
            0.0,
            None,
        )
        .unwrap();
    }
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    let mut previous: Option<craft_core::id::PinId> = None;
    let mut count = 0u32;
    for r in 0..rows {
        t.add_row(
            &format!("row{r}"),
            "unit",
            Point { x: 0, y: r * 200 },
            if r % 2 == 0 { Orient::N } else { Orient::FS },
            u32::try_from(width / 100).unwrap(),
            Point { x: 100, y: 0 },
        );
        let y = r * 200;
        let mut x = 0;
        while x < width - 800 {
            x += i32::try_from(next(3)).unwrap() * 100;
            let (which, w) = [
                (3u32, 100),
                (3, 100),
                (4, 200),
                (4, 200),
                (4, 200),
                (5, 300),
                (5, 300),
                (0, 400),
                (2, 700),
            ][usize::try_from(next(9)).unwrap()];
            let cell = LibCellId::new(which);
            let under_macro = x + w > macro_box.lo.x
                && x < macro_box.hi.x
                && y + 200 > macro_box.lo.y
                && y < macro_box.hi.y;
            if !under_macro && next(100) < 82 {
                let inst = t
                    .add_inst(
                        craft_db::ROOT_SCOPE,
                        &format!("u{count}"),
                        top,
                        MasterRef::LibCell(cell),
                    )
                    .unwrap();
                count += 1;
                let a = t.add_pin(inst, "A").unwrap();
                let z = t.add_pin(inst, "Z").unwrap();
                t.place(
                    inst,
                    Point { x, y },
                    if r % 2 == 0 { Orient::N } else { Orient::FS },
                    PlaceStatus::Placed,
                )
                .unwrap();
                if let Some(prev) = previous {
                    let net = t
                        .add_net(craft_db::ROOT_SCOPE, &format!("n{count}"), top)
                        .unwrap();
                    t.connect(prev, Some(net)).unwrap();
                    t.connect(a, Some(net)).unwrap();
                }
                previous = Some(z);
            }
            x += w;
        }
    }
    let _ = t.commit("demo");
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let path = dir.join("demo.sckpt");
    craft_db::checkpoint::write(&db, hash, "demo", facts, &path).unwrap();
    path
}

/// One net `big` of `loads` + 1 pins: `u0.z` drives and `u1` to `u<loads>` read on `a`, on a grid
/// of 1000 cells per row (pitch 200 x 400). Every second load has a wire on M1 at its pin and
/// every fifth a via at its pin, all on `big`. Net 0 is `big`. Die 10000000 x 10000000.
pub fn big_net_db(dir: &Path, loads: u32) -> Db {
    use craft_db::PlaceStatus::Placed;
    use craft_db::route_tables::{RouteKind, RouteShape, RouteStatus, Seg, Via, ViaRef};
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_of(dir, wired_cell(), wired_layers()))
        .unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = t.add_net(craft_db::ROOT_SCOPE, "big", top).unwrap();
    let cell = MasterRef::LibCell(LibCellId::new(0));
    let (m1, v1, m2) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
    let def = t
        .add_via_def(
            "v12",
            m1,
            v1,
            m2,
            vec![
                craft_db::library::Shape::unmasked(m1, rect(-5, -5, 5, 5)),
                craft_db::library::Shape::unmasked(v1, rect(-3, -3, 3, 3)),
                craft_db::library::Shape::unmasked(m2, rect(-5, -5, 5, 5)),
            ],
            None,
        )
        .unwrap();
    for i in 0..=loads {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, &format!("u{i}"), top, cell)
            .unwrap();
        let (x, y) = (i64::from(i % 1000) * 200, i64::from(i / 1000) * 400);
        let (x, y) = (i32::try_from(x).unwrap(), i32::try_from(y).unwrap());
        t.place(inst, Point { x, y }, Orient::N, Placed).unwrap();
        let pin = t.add_pin(inst, if i == 0 { "z" } else { "a" }).unwrap();
        t.connect(pin, Some(net)).unwrap();
        // The pin `a` is at (x + 20, y + 90).
        if i % 2 == 1 {
            let (from, to) = (
                Point {
                    x: x + 10,
                    y: y + 90,
                },
                Point {
                    x: x + 30,
                    y: y + 90,
                },
            );
            t.add_seg(Seg::wire(net, m1, from, to, 20)).unwrap();
        }
        if i % 5 == 1 {
            t.add_via(Via {
                mask: craft_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Design(def),
                at: Point {
                    x: x + 20,
                    y: y + 90,
                },
                orient: Orient::N,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
    }
    t.set_die(Some(rect(0, 0, 10_000_000, 10_000_000))).unwrap();
    let _ = t.commit("fixture");
    db
}

/// [`big_net_db`] written as a checkpoint `dir/big.sckpt`.
#[doc(hidden)]
pub fn write_big_net_checkpoint(dir: &Path, loads: u32) -> PathBuf {
    let db = big_net_db(dir, loads);
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let path = dir.join("big.sckpt");
    craft_db::checkpoint::write(&db, hash, "test", facts, &path).unwrap();
    path
}
