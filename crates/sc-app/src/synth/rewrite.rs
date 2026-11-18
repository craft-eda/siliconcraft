//! Region rewrites: the two users of a scoped round (`scoped::rewrite_round`) and the gain
//! sizing of the cells a round touched.
//!
//! A [`RegionRewrite`] says which gates a round starts from (seeds), how far the regions grow
//! around them (halo), how a region is covered and whether the round sizes the cells it
//! touched. [`CriticalRemap`] is the remap of the epsilon-critical region (Singh et al. 1988):
//! the gates within epsilon of the worst slack, grown by the halo, covered for delay and then
//! for area under the required times (Kukimoto et al. 1998), with cells that have two outputs
//! as candidates beside single-output cells. [`AreaRemap`] is the area recovery under required
//! times (Chen and Chu 2004): the gates the critical set leaves out, never a cell with two
//! outputs, no halo.
//!
//! [`size_by_gain`] picks, for the cells of a round, the smallest member of the family that
//! keeps the gain of its net at or below the target (Sutherland, Sproull and Harris 1999).
//! It is serial and edit-sized: it visits the cells the round created and the drivers of the
//! leaf nets of its regions, never the design.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_buffer::Sizes;
use sc_core::id::{InstId, LibCellId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::library::PinDirection;
use sc_db::{Design, LibSet, MasterRef, Txn};
use sc_synth::net_region::{GateInst, NetRegion, NetView};
use sc_synth::{
    Critical, MapOpts, MatchLib, ModuleTimes, RegionCover, RegionRun, TimerError, cover_region,
    critical_epsilon,
};

/// How a scoped round chooses its seeds and covers its regions.
pub(crate) trait RegionRewrite: Sync {
    /// The name of the rewrite, for messages.
    fn name(&self) -> &'static str;
    /// The seeds of the round per module, in the order of `gates`, and the notes of choosing
    /// them. `slack_ps` is the slack of each gate in module, then instance order; `worst` is
    /// the least finite one.
    fn seeds(
        &self,
        d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        worst: Option<f64>,
    ) -> (Vec<Vec<InstId>>, Vec<Diagnostic>);
    /// The levels of fan-in gates the regions grow by.
    fn halo(&self) -> u32;
    /// The cover of one region.
    ///
    /// # Errors
    /// The errors of `cover_region`.
    fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: MapOpts,
    ) -> Result<RegionCover, Diagnostic>;
    /// Whether the round sizes the cells it touched (gain sizing).
    fn sizes(&self) -> bool;
}

/// How the critical gates are picked: the knobs `map.critical*` and what the epsilon of
/// `wns_range` is read from.
#[derive(Clone, Debug)]
pub(crate) struct Selector {
    /// `map.critical`.
    pub mode: String,
    /// `map.critical_slack`.
    pub slack_ps: f64,
    /// `map.critical_percent`.
    pub percent: f64,
    /// `map.critical_range`.
    pub range: f64,
    /// Whether `map.critical_range` was given.
    pub range_given: bool,
    /// The name of the timing model, for the note of the epsilon.
    pub model: String,
    /// The measured timer error of the model, when there is one.
    pub measured: Option<TimerError>,
}

impl Selector {
    /// The selector for the worst slack `worst`, and the note about its epsilon. A worst slack
    /// that is met picks no gate and has no epsilon.
    pub(crate) fn critical(&self, worst: Option<f64>) -> (Critical, Option<Diagnostic>) {
        let mut note = None;
        let epsilon = match (self.mode.as_str(), worst) {
            ("wns_range", Some(wns)) if wns < 0.0 => {
                let (eps, n) = critical_epsilon(
                    wns,
                    self.range,
                    self.range_given,
                    self.measured.as_ref(),
                    &self.model,
                );
                note = n;
                eps
            }
            _ => 0.0,
        };
        #[allow(
            clippy::expect_used,
            reason = "the knob registry keeps map.critical to its values"
        )]
        let c = Critical::from_knobs(&self.mode, self.slack_ps, epsilon, self.percent)
            .expect("a selector of the knob");
        (c, note)
    }
}

/// Whether the cell of `i` has more than one output pin.
fn two_outputs(d: &Design, i: InstId) -> bool {
    let (MasterRef::LibCell(c), Some(libs)) = (*d.insts.master.get(i.raw()), d.libs.as_deref())
    else {
        return false;
    };
    libs.master(c)
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .count()
        > 1
}

fn flat_ids(gates: &[(ModuleId, Vec<GateInst>)]) -> Vec<u32> {
    gates
        .iter()
        .flat_map(|(_, g)| g.iter().map(|x| x.inst.raw()))
        .collect()
}

/// The remap of the critical region: the gates `select` picks grown by `halo`; the delay cover
/// and then the area cover under the required times, with groups (the cover chooses per node
/// between a cell with two outputs and single-output cells); the round sizes what it touched.
pub(crate) struct CriticalRemap<'a> {
    pub run: RegionRun<'a>,
    pub select: Selector,
    pub halo: u32,
    pub sizing: bool,
}

impl RegionRewrite for CriticalRemap<'_> {
    fn name(&self) -> &'static str {
        "critical"
    }

    fn seeds(
        &self,
        _d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        worst: Option<f64>,
    ) -> (Vec<Vec<InstId>>, Vec<Diagnostic>) {
        let (critical, note) = self.select.critical(worst);
        let picked = critical.pick(slack_ps, &flat_ids(gates));
        let mut at = 0;
        let mut out = Vec::with_capacity(gates.len());
        for (_, g) in gates {
            out.push(
                g.iter()
                    .enumerate()
                    .filter(|(k, _)| picked[at + k])
                    .map(|(_, x)| x.inst)
                    .collect(),
            );
            at += g.len();
        }
        (out, note.into_iter().collect())
    }

    fn halo(&self) -> u32 {
        self.halo
    }

    fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: MapOpts,
    ) -> Result<RegionCover, Diagnostic> {
        cover_region(
            &r.ir, r.module, &r.nets, &r.region, &r.outputs, times, lib, &opts, &self.run,
        )
    }

    fn sizes(&self) -> bool {
        self.sizing
    }
}

/// The area recovery: the gates the selector leaves out (the ones in `only` when given), never
/// a cell with two outputs, halo 0, no groups, no sizing.
pub(crate) struct AreaRemap<'a> {
    pub run: RegionRun<'a>,
    pub select: Selector,
    pub only: Option<&'a BTreeSet<InstId>>,
}

impl RegionRewrite for AreaRemap<'_> {
    fn name(&self) -> &'static str {
        "noncritical"
    }

    fn seeds(
        &self,
        d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        worst: Option<f64>,
    ) -> (Vec<Vec<InstId>>, Vec<Diagnostic>) {
        let (critical, note) = self.select.critical(worst);
        let picked = critical.pick(slack_ps, &flat_ids(gates));
        let mut at = 0;
        let mut out = Vec::with_capacity(gates.len());
        for (_, g) in gates {
            out.push(
                g.iter()
                    .enumerate()
                    .filter(|(k, x)| {
                        !picked[at + k]
                            && !two_outputs(d, x.inst)
                            && self.only.is_none_or(|o| o.contains(&x.inst))
                    })
                    .map(|(_, x)| x.inst)
                    .collect(),
            );
            at += g.len();
        }
        (out, note.into_iter().collect())
    }

    fn halo(&self) -> u32 {
        0
    }

    fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: MapOpts,
    ) -> Result<RegionCover, Diagnostic> {
        cover_region(
            &r.ir, r.module, &r.nets, &r.region, &r.outputs, times, lib, &opts, &self.run,
        )
    }

    fn sizes(&self) -> bool {
        false
    }
}

/// The smallest member of `family` (in area order, with the input gain capacitance of each)
/// whose gain `load_ff / cin` is at most `target`, else the largest; `None` for an empty family
/// (Sutherland, Sproull and Harris 1999).
#[must_use]
pub(crate) fn pick_drive(
    family: &[(LibCellId, f64)],
    load_ff: f64,
    target: f64,
) -> Option<LibCellId> {
    family
        .iter()
        .find(|(_, cin)| *cin > 0.0 && load_ff / cin <= target)
        .or_else(|| family.last())
        .map(|f| f.0)
}

/// The input gain capacitance of a cell: the smallest positive capacitance of its inputs.
fn gain_cin(libs: &LibSet, c: LibCellId) -> f64 {
    let m = libs.master(c);
    m.pins
        .iter()
        .position(|p| p.direction == PinDirection::Output)
        .map_or(0.0, |k| m.gain_cap_ff(u16::try_from(k).unwrap_or(0)))
}

/// The family of `cell` in area order with the input gain capacitance of each: the smaller
/// cells, the cell itself and the larger ones. Empty when the cell has no family of the sizing.
fn family_of(libs: &LibSet, sizes: &Sizes, cell: LibCellId) -> Vec<(LibCellId, f64)> {
    let smaller: Vec<LibCellId> = sizes.smaller(cell).collect();
    let mut out: Vec<(LibCellId, f64)> = Vec::new();
    if smaller.is_empty() && sizes.larger(cell).next().is_none() {
        return out;
    }
    out.extend(smaller.iter().rev().map(|&c| (c, gain_cin(libs, c))));
    out.push((cell, gain_cin(libs, cell)));
    out.extend(sizes.larger(cell).map(|c| (c, gain_cin(libs, c))));
    out
}

/// The nets and loads a round's sizing reads: the pins on each net after the splices and the
/// load of the ports on a net.
pub(crate) struct RoundView<'a> {
    pub nets: &'a NetView,
    pub port_load: &'a (dyn Fn(NetId) -> f64 + Sync),
}

/// The pins of `d` of instance `i` with their net, direction and name.
fn pins_of_inst(d: &Design, i: InstId) -> Vec<(sc_core::id::PinId, Option<NetId>, String)> {
    d.pins_of(i)
        .into_iter()
        .map(|p| {
            (
                p,
                *d.pins.net.get(p.raw()),
                d.name(*d.pins.port.get(p.raw())).to_owned(),
            )
        })
        .collect()
}

/// The direction and input capacitance of the pin `name` of the cell `c`.
fn pin_info(libs: &LibSet, c: LibCellId, name: &str) -> Option<(PinDirection, f64)> {
    libs.master(c)
        .pins
        .iter()
        .find(|p| p.name == name)
        .map(|p| (p.direction, p.cap_ff))
}

/// The load of net `n` in fF: the input capacitance of the live pins on it, as the masters are
/// now in `d`, and the load of its ports.
fn net_load(d: &Design, libs: &LibSet, view: &RoundView<'_>, n: NetId) -> f64 {
    let mut load = (view.port_load)(n);
    for &p in view.nets.pins_on(n) {
        if !*d.pins.alive.get(p.raw()) {
            continue;
        }
        let i = *d.pins.inst.get(p.raw());
        if let MasterRef::LibCell(c) = *d.insts.master.get(i.raw())
            && let Some((PinDirection::Input, cap)) =
                pin_info(libs, c, d.name(*d.pins.port.get(p.raw())))
        {
            load += cap;
        }
    }
    load
}

/// The output nets of `i`.
fn output_nets(d: &Design, libs: &LibSet, i: InstId) -> Vec<NetId> {
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return Vec::new();
    };
    pins_of_inst(d, i)
        .into_iter()
        .filter_map(|(_, n, name)| {
            n.filter(|_| matches!(pin_info(libs, c, &name), Some((PinDirection::Output, _))))
        })
        .collect()
}

/// The drivers of `nets` that are combinational gates of the module: one pass over the pins
/// on each net.
pub(crate) fn drivers_of(
    d: &Design,
    view: &NetView,
    nets: &[NetId],
    is_gate: &dyn Fn(InstId) -> bool,
) -> Vec<InstId> {
    let Some(libs) = d.libs.as_deref() else {
        return Vec::new();
    };
    let mut out: BTreeSet<InstId> = BTreeSet::new();
    for &n in nets {
        if n.raw() >= d.nets.len() {
            continue;
        }
        for &p in view.pins_on(n) {
            if !*d.pins.alive.get(p.raw()) {
                continue;
            }
            let i = *d.pins.inst.get(p.raw());
            if let MasterRef::LibCell(c) = *d.insts.master.get(i.raw())
                && matches!(
                    pin_info(libs, c, d.name(*d.pins.port.get(p.raw()))),
                    Some((PinDirection::Output, _))
                )
                && is_gate(i)
            {
                out.insert(i);
            }
        }
    }
    out.into_iter().collect()
}

/// The level of each created cell: one more than the deepest created cell that drives one of
/// its inputs. Iterative.
fn levels(d: &Design, libs: &LibSet, created: &[InstId]) -> BTreeMap<u32, u32> {
    let mut driver: BTreeMap<u32, u32> = BTreeMap::new();
    for &c in created {
        for n in output_nets(d, libs, c) {
            driver.insert(n.raw(), c.raw());
        }
    }
    let inputs = |c: u32| -> Vec<u32> {
        let i = InstId::new(c);
        let MasterRef::LibCell(cell) = *d.insts.master.get(c) else {
            return Vec::new();
        };
        pins_of_inst(d, i)
            .into_iter()
            .filter(|(_, _, name)| {
                matches!(pin_info(libs, cell, name), Some((PinDirection::Input, _)))
            })
            .filter_map(|(_, n, _)| n.and_then(|n| driver.get(&n.raw()).copied()))
            .collect()
    };
    let mut level: BTreeMap<u32, u32> = BTreeMap::new();
    for &c in created {
        let mut stack = vec![(c.raw(), false)];
        while let Some((x, expanded)) = stack.pop() {
            if level.contains_key(&x) {
                continue;
            }
            let ins = inputs(x);
            if expanded || ins.iter().all(|y| level.contains_key(y)) {
                let l = ins
                    .iter()
                    .filter_map(|y| level.get(y))
                    .max()
                    .map_or(0, |m| m + 1);
                level.insert(x, l);
            } else {
                stack.push((x, true));
                // A loop cannot be in a netlist the regions were read from; the depth guard
                // keeps a damaged one from running for ever.
                if stack.len() > 2 * created.len() + 2 {
                    level.insert(x, 0);
                    continue;
                }
                stack.extend(
                    ins.into_iter()
                        .filter(|y| !level.contains_key(y))
                        .map(|y| (y, false)),
                );
            }
        }
    }
    level
}

/// Sizes cells in the open transaction `t`: each cell of `created` takes [`pick_drive`] of its
/// family at `target` (larger or smaller), each driver of `drivers` (a leaf net's driver outside
/// the regions) the same pick only when it is larger than the cell it has. The load of a net is
/// the input capacitance of its live pins as the masters are now, plus the load of its ports,
/// so a pick changes the load its drivers see. The created cells go in reverse topological
/// order of the cover (deepest first), then the drivers in instance order. Returns the number
/// of cells whose master changed.
///
/// Serial and edit-sized: the cells of one round, the pins on their nets; deterministic.
///
/// # Errors
/// The errors of the transaction.
pub(crate) fn size_by_gain(
    t: &mut Txn<'_>,
    view: &RoundView<'_>,
    sizes: &Sizes,
    created: &[InstId],
    drivers: &[InstId],
    target: f64,
) -> Result<u32, Diagnostic> {
    let Some(libs) = t.design().libs.clone() else {
        return Ok(0);
    };
    let level = levels(t.design(), &libs, created);
    let mut order: Vec<InstId> = created.to_vec();
    order.sort_by(|a, b| level.get(&b.raw()).cmp(&level.get(&a.raw())).then(a.cmp(b)));
    let mut resized = 0u32;
    let mut step = |t: &mut Txn<'_>, i: InstId, grow_only: bool| -> Result<(), Diagnostic> {
        let d = t.design();
        if !d.insts.is_alive(i) {
            return Ok(());
        }
        let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
            return Ok(());
        };
        let load = output_nets(d, &libs, i)
            .into_iter()
            .map(|n| net_load(d, &libs, view, n))
            .fold(0.0, f64::max);
        let family = family_of(&libs, sizes, cur);
        let Some(pick) = pick_drive(&family, load, target) else {
            return Ok(());
        };
        let area = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        if pick == cur || (grow_only && area(pick) <= area(cur)) {
            return Ok(());
        }
        t.set_master(i, MasterRef::LibCell(pick))
            .map_err(Diagnostic::from)?;
        resized += 1;
        Ok(())
    };
    for &i in &order {
        step(t, i, false)?;
    }
    for &i in drivers {
        if !created.contains(&i) {
            step(t, i, true)?;
        }
    }
    Ok(resized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> LibCellId {
        LibCellId::new(n)
    }

    #[test]
    fn pick_drive_takes_the_smallest_drive_at_or_below_the_gain_target() {
        let family = [(id(0), 1.0), (id(1), 2.0), (id(2), 4.0)];
        assert_eq!(pick_drive(&family, 3.0, 4.0), Some(id(0)));
        assert_eq!(pick_drive(&family, 7.0, 4.0), Some(id(1)));
        // 20 / 4 = 5 is above the target: the largest.
        assert_eq!(pick_drive(&family, 20.0, 4.0), Some(id(2)));
        assert_eq!(pick_drive(&[], 1.0, 4.0), None);
    }

    use std::sync::{Arc, OnceLock};

    use sc_db::{Db, LoadedLib};
    use sc_libbuild::{LibInputs, SourceFile, build};

    fn sky130() -> &'static LibSet {
        static S: OnceLock<LibSet> = OnceLock::new();
        S.get_or_init(|| {
            let dir = sc_io::testdata::sky130_hd();
            let file = |p: &std::path::Path| SourceFile {
                bytes: std::fs::read(p).unwrap(),
                path: p.display().to_string(),
            };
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

    /// `u1 = nand2_1(a, b)` drives `u2 = inv_1(n1)`, which drives `fanout` inverters `inv_4`.
    fn chain(fanout: usize) -> (Db, InstId, InstId) {
        let libs = sky130();
        let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libs.clone()).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let a = t.add_net("a", top).unwrap();
        let b = t.add_net("b", top).unwrap();
        let n1 = t.add_net("n1", top).unwrap();
        let n2 = t.add_net("n2", top).unwrap();
        let put = |t: &mut Txn<'_>, name: &str, c: &str, pins: &[(&str, NetId)]| {
            let i = t.add_inst(name, top, MasterRef::LibCell(cell(c))).unwrap();
            for &(p, n) in pins {
                let pin = t.add_pin(i, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
            i
        };
        let u1 = put(&mut t, "g0", "nand2_1", &[("A", a), ("B", b), ("Y", n1)]);
        let u2 = put(&mut t, "g1", "inv_1", &[("A", n1), ("Y", n2)]);
        for k in 0..fanout {
            let o = t.add_net(&format!("o{k}"), top).unwrap();
            put(&mut t, &format!("s{k}"), "inv_4", &[("A", n2), ("Y", o)]);
        }
        let _ = t.commit("chain");
        (db, u1, u2)
    }

    #[test]
    fn sizing_follows_reverse_topological_order_and_updates_loads() {
        let libs = sky130();
        let (mut db, u1, u2) = chain(12);
        let snap = db.snapshot();
        let view = NetView::new(&snap.design);
        let sizes = Sizes::new(libs, |_| false);
        let rv = RoundView {
            nets: &view,
            port_load: &|_| 0.0,
        };
        let mut t = db.begin();
        let n = size_by_gain(&mut t, &rv, &sizes, &[u1, u2], &[], 4.0).unwrap();
        let master = |t: &Txn<'_>, i: InstId| match *t.design().insts.master.get(i.raw()) {
            MasterRef::LibCell(c) => c,
            MasterRef::Module(_) => unreachable!(),
        };
        // By hand: the 12 sinks load `n2` with 12 times the pin capacitance of `inv_4`; `u2`
        // takes the smallest inverter whose gain on that load is at most 4 (else the largest).
        let inv4 = libs.cell("sky130_fd_sc_hd__inv_4").unwrap();
        let load2 = 12.0
            * libs
                .master(inv4)
                .pins
                .iter()
                .find(|p| p.name == "A")
                .unwrap()
                .cap_ff;
        let fam2 = family_of(libs, &sizes, libs.cell("sky130_fd_sc_hd__inv_1").unwrap());
        let want2 = pick_drive(&fam2, load2, 4.0).unwrap();
        assert_eq!(master(&t, u2), want2);
        // `u1` sees the capacitance of the new `u2`, not of the `inv_1` it was made with.
        let load1 = libs
            .master(want2)
            .pins
            .iter()
            .find(|p| p.name == "A")
            .unwrap()
            .cap_ff;
        let fam1 = family_of(libs, &sizes, libs.cell("sky130_fd_sc_hd__nand2_1").unwrap());
        let want1 = pick_drive(&fam1, load1, 4.0).unwrap();
        assert_eq!(master(&t, u1), want1);
        let moved = u32::from(want2 != libs.cell("sky130_fd_sc_hd__inv_1").unwrap())
            + u32::from(want1 != libs.cell("sky130_fd_sc_hd__nand2_1").unwrap());
        assert_eq!(n, moved);
        assert!(
            want2 != libs.cell("sky130_fd_sc_hd__inv_1").unwrap(),
            "the load needs a larger inverter"
        );
    }

    #[test]
    fn a_driver_outside_the_region_only_grows() {
        let libs = sky130();
        // `u1` drives one pin of `inv_1`: its pick would be the smallest nand2, below its size.
        let (mut db, u1, u2) = chain(0);
        let snap = db.snapshot();
        let view = NetView::new(&snap.design);
        let sizes = Sizes::new(libs, |_| false);
        let rv = RoundView {
            nets: &view,
            port_load: &|_| 0.0,
        };
        let mut t = db.begin();
        let big = libs.cell("sky130_fd_sc_hd__nand2_4").unwrap();
        t.set_master(u1, MasterRef::LibCell(big)).unwrap();
        let n = size_by_gain(&mut t, &rv, &sizes, &[u2], &[u1], 4.0).unwrap();
        assert_eq!(
            *t.design().insts.master.get(u1.raw()),
            MasterRef::LibCell(big)
        );
        // `u2` has no load, so it is the smallest of its family and is not changed either.
        assert_eq!(n, 0);
    }
}
