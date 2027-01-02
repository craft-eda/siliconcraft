//! The sizing model of a checkpoint: the reading side of `bench timing-correlate --placed DIR
//! --bound`.
//!
//! `read_size_input` is a hidden harness entry point (as [`super::regions::read`]). It loads a
//! checkpoint, builds the timer of the repair steps (`correlate`, the Steiner wire, the kit RC of
//! the run's `--set` lines), and turns the data nets of the placed netlist into a
//! [`sc_size::Network`]: every cell with the size group of `sc_buffer::Sizes` (a group the model
//! cannot bound falls back to the cell alone, counted in `notes`), every net with the RC tree of
//! `Timer::net_parasitics`, the input ports with the arrival and slew of the timer. It also returns
//! the timer's late arrival and slew of every pin of the network and the slack of every endpoint,
//! so the caller can compare the model with the timer per stage and per endpoint.
//!
//! Work and memory: one timer, then linear in pins; the network holds one `Cell` per instance of a
//! data net and one `Wire` per net. Serial (it reads the timer pin by pin); the
//! per-pin reads of the timer are the cost.

use std::collections::BTreeMap;
use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::hier_name::split_pin;
use craft_core::id::LibCellId;
use craft_db::{DesignPlacement, PlacementView};
use sc_buffer::Sizes;
use sc_size::network::{Cell, NONE, Net, Network, Pin, Source, Timing, Wire};
use sc_size::{Group, Member};
use sc_synth::DontUse;
use sc_timing::{El, Estimator, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

/// The latest late arrival of a vertex over all scenarios, per edge.
fn late_arrival(t: &mut Timer, v: VertexId) -> Result<[f64; 2], Diagnostic> {
    let mut best = [f64::NAN; 2];
    for i in 0..t.scenarios().len() {
        let sc = Scenario(u16::try_from(i).unwrap_or(u16::MAX));
        for (_, a) in t.arrival(v, sc)? {
            for (b, &x) in best.iter_mut().zip(&a[El::Late.idx()]) {
                if x.is_finite() && (b.is_nan() || x > *b) {
                    *b = x;
                }
            }
        }
    }
    Ok(best)
}

/// One endpoint of the timer.
#[derive(Clone, Debug)]
pub struct EndpointRow {
    /// The flat name of the endpoint pin or port.
    pub name: String,
    /// Its pin in the network, [`NONE`] when no data net reaches it.
    pub pin: u32,
    /// The late setup slack of the timer in ps.
    pub slack: f64,
}

/// What the reading found.
#[derive(Clone, Debug)]
pub struct SizeInput {
    /// The network, with the cells at their current sizes.
    pub network: Network,
    /// The flat name of every pin of the network.
    pub names: Vec<String>,
    /// The timer's late arrival and slew at every pin of the network.
    pub timer: Timing,
    /// The endpoints of the timer.
    pub endpoints: Vec<EndpointRow>,
    /// Counts and codes of what the model could not take: `(what, count)` in the order met.
    pub notes: Vec<(String, usize)>,
    /// The cells whose group has more than one cell in the model.
    pub sizable_cells: usize,
    /// The cells that fell back to a group of themselves, or are left out.
    pub fixed_cells: usize,
    /// The library cells of the cells of a group of one, with their counts, most frequent first
    /// (ties by name).
    pub fixed_by_master: Vec<(String, usize)>,
}

struct Groups<'a> {
    libs: &'a craft_db::LibSet,
    sizes: Sizes,
    by_key: BTreeMap<Vec<u32>, Option<u32>>,
    built: Vec<Group>,
    notes: Vec<(String, usize)>,
    fixed: std::collections::BTreeSet<String>,
}

impl Groups<'_> {
    fn note(&mut self, what: String) {
        match self.notes.iter_mut().find(|n| n.0 == what) {
            Some(n) => n.1 += 1,
            None => self.notes.push((what, 1)),
        }
    }

    fn build(&mut self, ids: &[u32]) -> Result<Group, Diagnostic> {
        let ms: Vec<Member<'_>> = ids
            .iter()
            .map(|&id| Member {
                id,
                master: self.libs.master(LibCellId::new(id)),
            })
            .collect();
        let lib = self.libs.lib_of(LibCellId::new(ids[0])).0;
        let dm = self.libs.libs[lib].library.design_rules.max_transition_ps;
        Group::build(&ms, dm)
    }

    /// The group of library cell `c`: its family, else the cell alone, else none.
    fn of(&mut self, c: LibCellId) -> Option<u32> {
        let mut ids: Vec<u32> = self.sizes.group(c).iter().map(|g| g.1.raw()).collect();
        if !ids.contains(&c.raw()) {
            ids.push(c.raw());
        }
        ids.sort_unstable();
        if let Some(g) = self.by_key.get(&ids) {
            return *g;
        }
        let g = match self.build(&ids) {
            Ok(g) => Some(g),
            Err(d) => {
                self.note(format!(
                    "{}: group of {} cells, fell back",
                    d.code().as_str(),
                    ids.len()
                ));
                let alone = [c.raw()];
                match self.build(&alone) {
                    Ok(g) => Some(g),
                    Err(d) => {
                        self.note(format!("{}: cell alone, left out", d.code().as_str()));
                        None
                    }
                }
            }
        };
        let idx = g.map(|g| {
            self.built.push(g);
            u32::try_from(self.built.len() - 1).unwrap_or(NONE)
        });
        self.by_key.insert(ids, idx);
        idx
    }
}

/// Reads the checkpoint `ckpt` into the sizing network.
///
/// `sets` are `NAME=VALUE` knobs (the timer knobs, the wire RC and `synth.dont_use` of the run).
///
/// # Errors
/// What the load or the timer report.
#[doc(hidden)]
#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "one pass that builds the network; pin and net counts are far below 2^32"
)]
pub fn read_size_input(
    host: &crate::Host<'_>,
    ckpt: &Path,
    scratch: &Path,
    sets: &[String],
) -> Result<SizeInput, Diagnostic> {
    let ctx = (host.load)(ckpt, scratch, sets)?;
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let dont_use = DontUse::from_knobs(&ctx.env.knobs).map_err(|mut d| d.remove(0))?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let committed = DesignPlacement::of(ctx.db.id(), &snap);
    let at: &dyn PlacementView = &committed;
    let (mut t, _) = Timer::new_placed(
        &snap,
        at,
        &mut Estimator::new(),
        &tk,
        &wk,
        None,
        &ctx.env.job,
    )?;
    t.update_full(&ctx.env.job)?;
    let para = t.net_parasitics(at)?.ok_or_else(|| {
        Diagnostic::new(sc_timing::codes::NO_LIBRARY, "the timer has no wire model")
    })?;
    let by_net: BTreeMap<u32, &sc_timing::para::NetParasitics> =
        para.nets.iter().map(|n| (n.net, n)).collect();
    let mut g = Groups {
        libs,
        sizes: Sizes::new(libs, |n| dont_use.matches(n)),
        by_key: BTreeMap::new(),
        built: Vec::new(),
        notes: Vec::new(),
        fixed: std::collections::BTreeSet::new(),
    };
    let mut pin_of: BTreeMap<u32, u32> = BTreeMap::new();
    let mut cell_of: BTreeMap<String, u32> = BTreeMap::new();
    let mut verts: Vec<VertexId> = Vec::new();
    let mut pins: Vec<Pin> = Vec::new();
    let mut cells: Vec<Cell> = Vec::new();
    let mut cell_lib: Vec<LibCellId> = Vec::new();
    let mut nets: Vec<Net> = Vec::new();
    let mut sources: Vec<Source> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for n in 0..t.net_count() {
        let Some(d) = t.net_driver(n) else { continue };
        if t.graph().nets.sinks.row(n as usize).is_empty()
            || t.graph().nets.tie[n as usize]
            || t.clock_net().is_member(d)
            || t.clock_net().in_ideal_net(d)
        {
            continue;
        }
        let Some(np) = by_net.get(&n) else {
            g.note("net without a wire model, left out".to_owned());
            continue;
        };
        let port_load = t.net_port_load_ff(n);
        let mut port_given = false;
        let mut ids = Vec::with_capacity(np.pins.len());
        let mut usable = true;
        for (i, &v) in np.pins.iter().enumerate() {
            if let Some(&p) = pin_of.get(&v.0) {
                ids.push(p);
                continue;
            }
            let name = t.name(v);
            let (pin, cell) = if let Some((lib, mp)) = t.vertex_cell_pin(v) {
                {
                    let Some((inst, _)) = split_pin(&name) else {
                        usable = false;
                        break;
                    };
                    let ci = if let Some(&c) = cell_of.get(inst) {
                        c
                    } else {
                        {
                            let Some(gi) = g.of(lib) else {
                                g.fixed.insert(inst.to_owned());
                                usable = false;
                                break;
                            };
                            let grp = &g.built[gi as usize];
                            let size = grp.index_of(lib.raw()).unwrap_or(0);
                            let np_ = libs.master(lib).pins.len();
                            let c = u32::try_from(cells.len()).unwrap_or(NONE);
                            cells.push(Cell {
                                group: gi,
                                size: u32::try_from(size).unwrap_or(0),
                                pins: vec![NONE; np_],
                            });
                            cell_lib.push(lib);
                            cell_of.insert(inst.to_owned(), c);
                            c
                        }
                    };
                    (
                        Pin {
                            cell: ci,
                            pin: mp,
                            port_load_ff: 0.0,
                        },
                        ci,
                    )
                }
            } else {
                {
                    let load = if i > 0 && !port_given {
                        port_given = true;
                        port_load
                    } else {
                        0.0
                    };
                    (
                        Pin {
                            cell: NONE,
                            pin: 0,
                            port_load_ff: load,
                        },
                        NONE,
                    )
                }
            };
            let id = u32::try_from(pins.len()).unwrap_or(NONE);
            if cell != NONE {
                cells[cell as usize].pins[usize::from(pin.pin)] = id;
            }
            pins.push(pin);
            names.push(name);
            verts.push(v);
            pin_of.insert(v.0, id);
            ids.push(id);
        }
        if !usable {
            g.note("net with a cell left out, left out".to_owned());
            continue;
        }
        let rc = &np.rc;
        let wire = Wire {
            parent: rc.parent.clone(),
            r: rc.r.clone(),
            c: rc.c.clone(),
            node: (0..ids.len()).map(|i| rc.node[i]).collect(),
        };
        nets.push(Net {
            driver: ids[0],
            sinks: ids[1..].to_vec(),
            wire,
        });
    }
    // The timer's values at every pin, and the sources.
    let mut timer = Timing {
        arrival: Vec::with_capacity(pins.len()),
        slew: Vec::with_capacity(pins.len()),
    };
    for (p, &v) in verts.iter().enumerate() {
        let a = late_arrival(&mut t, v)?;
        let s = t.slew(v, Scenario(0))?[El::Late.idx()];
        timer.arrival.push(a);
        timer.slew.push(s);
        if pins[p].cell == NONE && nets.iter().any(|n| n.driver == p as u32) {
            sources.push(Source {
                pin: p as u32,
                arrival: a,
                slew: s,
            });
        }
    }
    let slacks = t.endpoint_slacks(Scenario::WORST, El::Late)?;
    let mut endpoints = Vec::new();
    for (i, s) in slacks {
        let v = t.endpoints()[i].vertex;
        endpoints.push(EndpointRow {
            name: t.name(v),
            pin: pin_of.get(&v.0).copied().unwrap_or(NONE),
            slack: s,
        });
    }
    let sizable_cells = cells
        .iter()
        .filter(|c| g.built[c.group as usize].ids.len() > 1)
        .count();
    let fixed_cells = g.fixed.len() + cells.len() - sizable_cells;
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    for (c, lib) in cells.iter().zip(&cell_lib) {
        if g.built[c.group as usize].ids.len() == 1 {
            *by.entry(libs.master(*lib).name.clone()).or_default() += 1;
        }
    }
    let mut fixed_by_master: Vec<(String, usize)> = by.into_iter().collect();
    fixed_by_master.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(SizeInput {
        network: Network {
            groups: g.built,
            cells,
            pins,
            nets,
            sources,
        },
        names,
        timer,
        endpoints,
        notes: g.notes,
        sizable_cells,
        fixed_cells,
        fixed_by_master,
    })
}
