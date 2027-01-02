//! The designs of `cargo xtask bench timing`: the sky130 library set, the generated layered
//! netlist and the corpus variant `ibex.minimal` placed in process.
//!
//! The generated netlist is the largest generator the repository has. A layered random
//! netlist of sky130 cells: one cell in ten a flop on one clock, the other cells gates in
//! `DEPTH` levels. A gate reads nets of the level before it (a few from lower levels), at
//! indices near its own, so connected cells are near each other on a raster that covers the
//! die at every level. The sizes follow `cells`; the seed fixes every choice.
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::NetId;
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_libbuild::{LibInputs, SourceFile, build};

/// Combinational cells: name, input pins, output pin.
const GATES: [(&str, &[&str], &str); 7] = [
    ("sky130_fd_sc_hd__inv_1", &["A"], "Y"),
    ("sky130_fd_sc_hd__buf_1", &["A"], "X"),
    ("sky130_fd_sc_hd__nand2_1", &["A", "B"], "Y"),
    ("sky130_fd_sc_hd__nor2_1", &["A", "B"], "Y"),
    ("sky130_fd_sc_hd__and2_1", &["A", "B"], "X"),
    ("sky130_fd_sc_hd__xor2_1", &["A", "B"], "X"),
    ("sky130_fd_sc_hd__a21oi_1", &["A1", "A2", "B1"], "Y"),
];

/// The levels of gates between the launching and the capturing flops.
const DEPTH: usize = 20;
/// The input ports (`in0` ...).
const INPUTS: usize = 200;
/// The output ports (`out0` ...).
const OUTPUTS: usize = 100;
/// How far, in indices of the level before, a second or third input may be from the first.
const SPREAD: usize = 8;
/// The clock period in ps: a path of the levels takes about this long, so some endpoints fail.
const PERIOD_PS: u32 = 2400;

/// The sky130 `hd` library set at the `tt_025C_1v80` corner, built from `SC_SKY130_HD`.
///
/// # Errors
/// `SC_SKY130_HD` not set, a file that cannot be read, or a library that does not build.
pub fn sky130() -> Result<LibSet> {
    let dir = std::env::var_os("SC_SKY130_HD")
        .map(std::path::PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop`)")?;
    let file = |p: &Path| -> Result<SourceFile> {
        Ok(SourceFile {
            bytes: std::fs::read(p).with_context(|| format!("cannot read {}", p.display()))?,
            path: p.display().to_string(),
        })
    };
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"))?,
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef"))?,
        cell_lefs: cells.iter().map(|p| file(p)).collect::<Result<Vec<_>>>()?,
    };
    let built = build(&inputs, "bench").map_err(|d| {
        anyhow::anyhow!(
            "lib build: {}",
            d.first().map_or("", |x| x.message.as_str())
        )
    })?;
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).map_err(|e| anyhow::anyhow!("library set: {e:?}"))
}

/// A splitmix64 stream (Steele, Lea, Flood, OOPSLA 2014).
#[derive(Debug, Clone)]
pub struct Rng(pub u64);

impl Rng {
    /// The next 64 bits.
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `n` (`n` > 0).
    pub fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n.max(1) as u64)).unwrap_or(0)
    }
}

/// The position of cell `k` of `n` on a raster that covers the die of `side` dbu.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "positions of a raster inside a die of a few mm"
)]
fn raster(k: usize, n: usize, side: i32) -> Point {
    let cols = ((n as f64).sqrt().ceil() as usize).max(1);
    let rows = n.div_ceil(cols).max(1);
    let px = f64::from(side) / cols as f64;
    let py = f64::from(side) / rows as f64;
    Point {
        x: ((k % cols) as f64 * px) as i32,
        y: ((k / cols) as f64 * py) as i32,
    }
}

/// A generated layered netlist of `cells` library cells from `seed`, placed, with a clock, I/O
/// delays and loads, in a new database with `libs`.
///
/// # Errors
/// A library without the cells of the generator.
#[allow(clippy::too_many_lines, reason = "one netlist, built in order")]
#[allow(
    clippy::cast_precision_loss,
    clippy::similar_names,
    reason = "the die side from the cell count; level0 and levels are the nets by level"
)]
pub fn synthetic(libs: &LibSet, cells: usize, seed: u64) -> Result<Db> {
    let gate_ids: Vec<_> = GATES
        .iter()
        .map(|g| libs.cell(g.0).with_context(|| format!("no cell {}", g.0)))
        .collect::<Result<_>>()?;
    let flop = libs
        .cell("sky130_fd_sc_hd__dfxtp_1")
        .context("no dfxtp_1")?;
    let dbu = i64::from(libs.dbu_per_micron());
    // About 20 um2 per cell at half utilisation.
    let side_um = (cells as f64 * 20.0).sqrt().ceil();
    #[allow(clippy::cast_possible_truncation, reason = "a die of a few mm")]
    let side = (side_um * dbu as f64) as i32;
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let top = t.add_module("top");
    t.set_top(Some(top)).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut rng = Rng(seed);
    let port = |t: &mut craft_db::Txn<'_>, name: &str, dir: PortDir, net: NetId, at: Point| {
        let p = t.add_port(top, name, None, dir)?;
        t.connect_port(p, Some(net))?;
        let pin = t.add_io_pin(p)?;
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )?;
        t.place_io_pin(pin, at, Orient::N, PlaceStatus::Placed)?;
        Ok::<_, craft_db::DbError>(pin)
    };
    let e = |x: craft_db::DbError| anyhow::anyhow!("{x:?}");
    let clk_net = t.add_net(craft_db::ROOT_SCOPE, "n_clk", top).map_err(e)?;
    port(&mut t, "clk", PortDir::Input, clk_net, Point { x: 0, y: 0 }).map_err(e)?;
    // Level 0: the input ports and the outputs of the flops.
    let flops = cells / 10;
    let gates = cells - flops;
    let mut level0: Vec<NetId> = Vec::with_capacity(INPUTS + flops);
    for i in 0..INPUTS {
        let n = t
            .add_net(craft_db::ROOT_SCOPE, &format!("n_in{i}"), top)
            .map_err(e)?;
        let y = i32::try_from(i * usize::try_from(side)? / INPUTS)?;
        port(
            &mut t,
            &format!("in{i}"),
            PortDir::Input,
            n,
            Point { x: 0, y },
        )
        .map_err(e)?;
        level0.push(n);
    }
    let mut flop_q: Vec<NetId> = Vec::with_capacity(flops);
    for i in 0..flops {
        let q = t
            .add_net(craft_db::ROOT_SCOPE, &format!("nq{i}"), top)
            .map_err(e)?;
        flop_q.push(q);
        level0.push(q);
    }
    let mut levels: Vec<Vec<NetId>> = vec![level0];
    let per = (gates / DEPTH).max(1);
    let mut made = 0_usize;
    for l in 1..=DEPTH {
        let n = if l == DEPTH {
            gates - made
        } else {
            per.min(gates - made)
        };
        let mut outs: Vec<NetId> = Vec::with_capacity(n);
        for k in 0..n {
            let kind = rng.below(GATES.len());
            let inst = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("g{made}"),
                    top,
                    MasterRef::LibCell(gate_ids[kind]),
                )
                .map_err(e)?;
            let below = &levels[l - 1];
            let base = k * below.len() / n.max(1);
            for (j, p) in GATES[kind].1.iter().enumerate() {
                // The first input is the cover index, so the nets of the level before are
                // used; the others are near it, 1 in 20 from a lower level.
                let src = if j > 0 && rng.below(20) == 0 {
                    &levels[rng.below(l)]
                } else {
                    below
                };
                let idx = if j == 0 {
                    base.min(src.len() - 1)
                } else {
                    let off = rng.below(2 * SPREAD + 1);
                    (base + off).saturating_sub(SPREAD).min(src.len() - 1)
                };
                let pin = t.add_pin(inst, p).map_err(e)?;
                t.connect(pin, Some(src[idx])).map_err(e)?;
            }
            let out = t
                .add_net(craft_db::ROOT_SCOPE, &format!("n{made}"), top)
                .map_err(e)?;
            let pin = t.add_pin(inst, GATES[kind].2).map_err(e)?;
            t.connect(pin, Some(out)).map_err(e)?;
            t.place(inst, raster(k, n, side), Orient::N, PlaceStatus::Placed)
                .map_err(e)?;
            outs.push(out);
            made += 1;
        }
        levels.push(outs);
    }
    let last = &levels[DEPTH];
    for (i, &q) in flop_q.iter().enumerate() {
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("f{i}"),
                top,
                MasterRef::LibCell(flop),
            )
            .map_err(e)?;
        let idx = (i * last.len() / flops.max(1) + rng.below(SPREAD + 1)).min(last.len() - 1);
        for (p, n) in [("CLK", clk_net), ("D", last[idx]), ("Q", q)] {
            let pin = t.add_pin(inst, p).map_err(e)?;
            t.connect(pin, Some(n)).map_err(e)?;
        }
        t.place(inst, raster(i, flops, side), Orient::N, PlaceStatus::Placed)
            .map_err(e)?;
    }
    for i in 0..OUTPUTS {
        let n = last[rng.below(last.len())];
        let y = i32::try_from(i * usize::try_from(side)? / OUTPUTS)?;
        port(
            &mut t,
            &format!("out{i}"),
            PortDir::Output,
            n,
            Point { x: side, y },
        )
        .map_err(e)?;
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {PERIOD_PS} -waveform {{0 {}}} [get_ports clk]\n\
         set_input_delay 100 -clock clk [get_ports in*]\n\
         set_input_transition 30 [get_ports in*]\n\
         set_output_delay 150 -clock clk [get_ports out*]\n\
         set_load 10 [get_ports out*]\n",
        PERIOD_PS / 2
    );
    t.add_constraints("bench.sdc", "default", read_sdc(&sdc, "bench.sdc")?)
        .map_err(e)?;
    let _ = t.commit("netlist");
    Ok(db)
}

/// The commands of SDC `text`.
///
/// # Errors
/// An SDC that does not read.
pub fn read_sdc(text: &str, name: &str) -> Result<Vec<craft_db::constraints::Constraint>> {
    match sc_io::sdc::read(text.as_bytes(), name) {
        Ok((cmds, _)) => Ok(cmds),
        Err(d) => bail!("{name}: {d:?}"),
    }
}

/// The corpus variant of the timer benches.
pub const IBEX_VARIANT: &str = "ibex.minimal";

/// The corpus variant `ibex.minimal` on sky130, read from the netlist of the synthesis stage of
/// ORFS (`pnr::synth_run`) with the constraint file of that run, then floorplanned, placed and
/// legalised in process by the commands of the flow `bench/flows/timing-correlate.toml`.
///
/// # Errors
/// A failed synthesis stage, or a command that fails.
pub fn ibex(root: &Path, libs: &LibSet) -> Result<Db> {
    let run = crate::pulp::pnr::synth_run(root, crate::pulp::kit::Kit::SKY130, IBEX_VARIANT)?;
    let (netlist, sdc) = (run.netlist, run.sdc);
    let reg =
        sc_app::Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false))
            .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let _ = t.commit("libs");
    let mut ctx = craft_kernel::Ctx::new(db);
    for k in reg.knobs() {
        ctx.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    let steps: [(&str, serde_json::Value); 5] = [
        ("io.read_verilog", serde_json::json!({ "files": [netlist] })),
        ("io.read_sdc", serde_json::json!({ "files": [sdc] })),
        (
            "floorplan.init",
            serde_json::json!({ "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 5.0,
                "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"] }),
        ),
        ("place.global", serde_json::json!({ "init": "center" })),
        ("place.legalize", serde_json::json!({ "scope": "all" })),
    ];
    for (id, params) in steps {
        reg.command(id)
            .with_context(|| format!("{id} is not registered"))?
            .run_json(&mut ctx, params)
            .map_err(|d| anyhow::anyhow!("{id}: {}", d.message))?;
    }
    Ok(ctx.db)
}
