//! Gain mode: the fitted line of an arc at its actual stage gain, unclamped, with an ideal
//! buffer tree on a net whose gain exceeds the target.
//!
//! Gain-based synthesis holds the stage gain at a target so that delay does not depend on load,
//! and lets buffering and sizing realise it later (R. Otten, R. Brayton, "Planning for
//! Performance", DAC 1998; B. Hu, Y. Watanabe, A. Kondratyev, M. Marek-Sadowska, "Gain-Based
//! Technology Mapping for Discrete-Size Cell Libraries", DAC 2003). An arc whose gain
//! `H = C_load / C_in` is at most the target `h` has the delay of its fitted plane at `H`,
//! without a clamp: `p + g*H` at the input slew. A net that sizing can still
//! bring to the target is timed so, unbuffered, at its real gain, also above the target: a net
//! is an ideal tree only when its load is above `h` times the gain unit `C_max` of the largest
//! cell of the sizing family of its driver (`ArcRec::family_cap_ff`; the cell's own `C_in`
//! without a family; the driving cell of a port has no tree). Then the driver drives the root
//! of an ideal buffer tree at gain `h`, and the tree adds `ceil(log_h(C / C_max)) - 1` stages
//! of the reference buffer at gain `h`, each at the reference slew of its library; the output
//! slew is the slew plane of the reference buffer at `h`. This is the `ceil(log_h(C / C_in))` stages
//! of logical effort
//! (I. Sutherland, B. Sproull, D. Harris, *Logical Effort*, Morgan Kaufmann, 1999) with the
//! root as large as the family allows. The delay and the output slew of a net never fall as its
//! load rises: above the threshold a net costs at least the driver unbuffered at the threshold
//! load, `fit(h * C_max / C_in)`, and its slew is at least the slew of that driver, so no local
//! move gains from the step between the two regimes and a path through the net never speeds up
//! as its load grows. The price is a pessimistic slew for a large tree. An arc without a fit
//! reads its tables, and a fixed-delay library gives its delay. The output
//! slew is the plane `f + g*H + k*s` at the input slew clipped to the sampled range of the fit.
//!
//! A flop arc (clock edge, clear, preset) has the clock pin as its gain unit, which says
//! nothing about its drive, so it has no tree of its own: it reads its own tables, as correlate
//! mode does, and where a tree is faster (the load is above `h` times the input capacitance of
//! the largest buffer of the family of the reference buffer, `GainModel::root_cap_ff`) it takes
//! the tree: the table at that load of the root and the stages after it. The regime is chosen
//! by the delay alone; in the tree regime the slew is the largest of the stage slew, the slew
//! of the root and the table slew at the crossover load (`flop_arc`).

use craft_api::diag::Diagnostic;
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{ArcKind, Master, Repeater};

use super::nldm::{delay_args, lookup_vars, table_arc};
use super::packed::{ArcRec, PackedLib};
use super::{ArcOut, DelayCalc};
use crate::codes::{GAIN_BUFFER, GAIN_BUFFER_CHOSEN};
use crate::types::Rf;

/// The most buffer stages of a tree; a gain above `h^MAX_STAGES` gets this many.
pub const MAX_STAGES: u32 = craft_db::library::MAX_TREE_STAGES;

/// One stage of the reference buffer at the target gain, for one output edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufferStage {
    /// The delay of the stage in ps: the buffer's fitted plane at the target gain and the
    /// reference slew of its library.
    pub delay_ps: f64,
    /// The output slew of the stage in ps: the buffer's slew plane at the target gain.
    pub slew_ps: f64,
}

/// What gain mode needs besides the arc: the target gain and the reference buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct GainModel {
    /// The target stage gain `h`, above 1.
    pub target: f64,
    /// The name of the reference buffer, for messages.
    pub buffer: String,
    /// One stage of the reference buffer by output edge (`Rf` index).
    pub stage: [BufferStage; 2],
    /// The input capacitance of the largest cell of the sizing family of the reference buffer
    /// in fF: the root of the tree of a flop output, which has no sizing family on its clock
    /// pin. 0 when the library has none.
    pub root_cap_ff: f64,
}

impl GainModel {
    /// The number of buffer stages of the ideal tree for gain `h_raw`: 0 at or below the
    /// target, else `k - 1` for the smallest `k` with `target^k >= h_raw`, at most
    /// [`MAX_STAGES`]. The powers are exact products, so a gain that is a power of the target
    /// gives the whole number.
    #[must_use]
    pub fn buffer_stages(&self, h_raw: f64) -> u32 {
        craft_db::library::ideal_tree_stages(h_raw, self.target)
    }
}

/// Whether `m` is a buffer: [`Master::repeater`] that copies its input.
fn is_buffer(m: &Master) -> bool {
    m.repeater().is_some_and(|r| r.kind == Repeater::Buffer)
}

/// The reference buffer of gain mode: the cell named `name`, which must be a buffer, or with
/// an empty name the buffer of the smallest area (a cell without an area after those with
/// one), ties by name, skipping cells marked `dont_use`. The note `TIM0307` names the cell
/// chosen by that rule. The timer passes an empty name.
///
/// # Errors
/// `TIM0308` when the named cell does not exist or is no buffer, or when the library set has
/// no buffer.
pub fn reference_buffer(
    libs: &LibSet,
    name: &str,
) -> Result<(LibCellId, Option<Diagnostic>), Diagnostic> {
    if !name.is_empty() {
        let id = libs.cell(name).ok_or_else(|| {
            Diagnostic::new(
                GAIN_BUFFER,
                format!("the reference buffer `{name}` is no cell of the library set"),
            )
        })?;
        if !is_buffer(libs.master(id)) {
            return Err(Diagnostic::new(
                GAIN_BUFFER,
                format!("the reference buffer `{name}` is no buffer"),
            ));
        }
        return Ok((id, None));
    }
    let mut best: Option<(LibCellId, f64, &str)> = None;
    for i in 0..libs.cell_count() {
        let id = LibCellId::new(i);
        let m = libs.master(id);
        if m.dont_use || !is_buffer(m) {
            continue;
        }
        let area = m.area_um2.unwrap_or(f64::INFINITY);
        let better = match best {
            None => true,
            Some((_, a, n)) => area
                .total_cmp(&a)
                .then_with(|| m.name.as_str().cmp(n))
                .is_lt(),
        };
        if better {
            best = Some((id, area, m.name.as_str()));
        }
    }
    let (id, _, n) = best.ok_or_else(|| {
        Diagnostic::new(
            GAIN_BUFFER,
            "gain mode needs a reference buffer and the library set has none",
        )
    })?;
    let note = Diagnostic::new(
        GAIN_BUFFER_CHOSEN,
        format!("gain mode uses `{n}` as the reference buffer: the smallest buffer by area"),
    );
    Ok((id, Some(note)))
}

/// The gain model at target gain `target` with the reference buffer `buffer`: one stage of
/// the buffer per output edge, at gain `target` and the reference slew of the buffer's library
/// (0 when the library has none). A stage is the largest over the buffer's combinational
/// arcs; an arc without a fit reads its tables at the load `target` times its input
/// capacitance.
#[must_use]
pub fn gain_model(libs: &LibSet, packed: &PackedLib, target: f64, buffer: LibCellId) -> GainModel {
    let (lib, _) = libs.lib_of(buffer);
    let slew = libs.libs[lib]
        .library
        .ref_slew
        .as_ref()
        .map_or(0.0, |r| r.ps);
    let mut stage = [BufferStage {
        delay_ps: 0.0,
        slew_ps: 0.0,
    }; 2];
    for a in packed
        .arcs_of(buffer)
        .iter()
        .filter(|a| a.kind == ArcKind::Combinational)
    {
        for out in Rf::ALL {
            let load = target * a.from_cap_ff;
            // Below the target the gain mode is the unclamped fit, so a stage at the target
            // itself has no tree.
            let r = Gain.arc(packed, a, slew, load, out);
            if let Some(r) = r {
                let s = &mut stage[out.idx()];
                s.delay_ps = s.delay_ps.max(r.delay);
                s.slew_ps = s.slew_ps.max(r.slew);
            }
        }
    }
    let root_cap_ff = packed
        .arcs_of(buffer)
        .iter()
        .filter(|a| a.kind == ArcKind::Combinational)
        .map(|a| a.family_cap_ff.max(a.from_cap_ff))
        .fold(0.0, f64::max);
    GainModel {
        target,
        buffer: libs.master(buffer).name.clone(),
        stage,
        root_cap_ff,
    }
}

/// The tree regime of gain mode, for a caller whose timer runs in another mode: the load in fF
/// above which gain mode prices a net that a cell drives as an ideal buffer tree. A cell with a
/// combinational arc that gain mode prices by its fit (no fixed delay) enters the regime at
/// `target` times the smallest family unit of those arcs ([`PackedLib::set_family_caps`], the
/// rule of [`PackedLib::tree_unit_ff`]); a register, whose output arcs have the clock pin as
/// their unit, at `target` times [`GainModel::root_cap_ff`], the load from which `flop_arc`
/// may take a tree (it takes it only where that is faster than its table, so this bound is
/// necessary, not sufficient). The threshold is per cell, the smallest over its output pins.
/// Memory: one number per library cell, and a copy of the packed library while it is built.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeRegime {
    /// The target gain.
    pub target: f64,
    /// The threshold load of each library cell in fF, indexed by `LibCellId`; 0 for a cell
    /// that has no tree (no combinational arc with a unit and no register arc).
    thresholds: Vec<f64>,
}

impl TreeRegime {
    /// The regime at target gain `target`, from the packed library `packed` of a timer of any
    /// mode (its family units are set on a copy) and the reference buffer of gain mode.
    ///
    /// # Errors
    /// `TIM0308` when the library set has no buffer.
    pub fn new(libs: &LibSet, packed: &PackedLib, target: f64) -> Result<Self, Diagnostic> {
        let (buffer, _) = reference_buffer(libs, "")?;
        let mut p = packed.clone();
        p.set_family_caps(libs);
        let root = gain_model(libs, &p, target, buffer).root_cap_ff;
        let thresholds = (0..p.cells.len())
            .map(|i| {
                let id = LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX));
                // The arcs gain mode can price as a tree: combinational, with a fit and no fixed
                // delay (`Gain::eval`); the smallest unit enters the regime first.
                let unit = p
                    .arcs_of(id)
                    .iter()
                    .filter(|a| {
                        a.kind == ArcKind::Combinational
                            && a.family_cap_ff > 0.0
                            && a.unit_ps.is_none()
                            && p.fit_of(a).is_some()
                    })
                    .map(|a| a.family_cap_ff)
                    .fold(0.0, |m: f64, c| if m == 0.0 || c < m { c } else { m });
                if unit > 0.0 {
                    target * unit
                } else if p
                    .arcs_of(id)
                    .iter()
                    .any(|a| matches!(a.kind, ArcKind::RisingEdge | ArcKind::FallingEdge))
                {
                    target * root
                } else {
                    0.0
                }
            })
            .collect();
        Ok(Self { target, thresholds })
    }

    /// The load in fF above which a net that `cell` drives is a tree in gain mode, `None` for
    /// a cell that has no tree.
    #[must_use]
    pub fn threshold_ff(&self, cell: LibCellId) -> Option<f64> {
        self.thresholds
            .get(cell.raw() as usize)
            .copied()
            .filter(|&t| t > 0.0)
    }
}

/// The delay calculator of gain mode. It reads [`PackedLib::gain`]; without one it is
/// the fit at the actual gain, without a clamp and without trees.
#[derive(Clone, Copy, Debug)]
pub struct Gain;

impl Gain {
    /// The arc in gain mode, with the ideal tree of `tree` above its target.
    fn eval(
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
        tree: Option<&GainModel>,
    ) -> Option<ArcOut> {
        if a.unit_ps.is_some() {
            return table_arc(lib, a, in_slew, load_ff, out);
        }
        let Some(f) = lib.fit_of(a) else {
            return table_arc(lib, a, in_slew, load_ff, out);
        };
        let (fit, slew) = match out {
            Rf::Rise => (f.rise.as_ref(), f.rise_slew.as_ref()),
            Rf::Fall => (f.fall.as_ref(), f.fall_slew.as_ref()),
        };
        let fit = fit?;
        // The input slew of the output slew plane, clipped to the sampled range of the fit.
        let slew_in = slew_input(fit, in_slew);
        let h_raw = if a.from_cap_ff > 0.0 {
            load_ff / a.from_cap_ff
        } else {
            0.0
        };
        let flop = matches!(
            a.kind,
            ArcKind::RisingEdge | ArcKind::FallingEdge | ArcKind::Clear | ArcKind::Preset
        );
        if let Some(g) = tree
            && flop
            && let Some(r) = flop_arc(lib, a, in_slew, load_ff, out, g)
        {
            return Some(r);
        }
        if let Some(g) = tree.filter(|_| !flop) {
            // A net is a tree only when sizing cannot reach the target gain: the load is above
            // the target times the gain unit of the largest cell of the family of the driver.
            let h_tree = if a.family_cap_ff > 0.0 {
                load_ff / a.family_cap_ff
            } else {
                h_raw
            };
            let n = g.buffer_stages(h_tree);
            if n > 0 {
                let stage = g.stage[out.idx()];
                let tree = fit.delay_ps(g.target, in_slew) + f64::from(n) * stage.delay_ps;
                // The driver is not the root of the tree: above the threshold the net costs at
                // least what the driver has unbuffered at the threshold load
                // `target * family_cap_ff`, so the delay does not fall as the load rises. The
                // slew follows the same rule: the larger of the stage slew and the slew of the
                // driver at the threshold, so a path through the net does not speed up either.
                // A driver that is the largest of its family, or has none, has the threshold
                // at the target gain itself.
                let unit = a.family_cap_ff.max(a.from_cap_ff);
                let (at_threshold, slew_at_threshold) = if a.from_cap_ff > 0.0 {
                    let gain_thr = g.target * unit / a.from_cap_ff;
                    let slew_thr = match slew {
                        Some(line) => line.slew_ps(gain_thr, slew_in),
                        None => lookup_vars(
                            a.slew[out.idx()].as_ref()?,
                            &lib.data,
                            delay_args(in_slew, g.target * unit),
                        ),
                    };
                    (fit.delay_ps(gain_thr, in_slew), slew_thr)
                } else {
                    (0.0, 0.0)
                };
                let r = super::finish(ArcOut {
                    delay: tree.max(at_threshold),
                    slew: stage.slew_ps.max(slew_at_threshold),
                });
                return Some(r);
            }
        }
        let slew_ps = match slew {
            Some(s) => s.slew_ps(h_raw, slew_in),
            None => lookup_vars(
                a.slew[out.idx()].as_ref()?,
                &lib.data,
                delay_args(in_slew, load_ff),
            ),
        };
        let r = super::finish(ArcOut {
            delay: fit.delay_ps(h_raw, in_slew),
            slew: slew_ps,
        });
        Some(r)
    }
}

/// The input slew that the output slew plane of `fit` reads: `in_slew` clipped to the sampled
/// range of the delay fit, which the transition samples share.
pub(super) fn slew_input(fit: &craft_db::library::Fit, in_slew: f64) -> f64 {
    fit.clip_slew(in_slew)
}

/// A flop arc in gain mode: its table, the one of correlate mode, as the fit would extrapolate
/// its plane past the sampled gains and the clock pin is no unit of gain. A load above the root
/// of a tree (the largest buffer of the reference family at the target gain) may be buffered,
/// which costs the table at the load of the root and the stages after it. The regime is chosen
/// by the delay alone: the flop takes the faster of the table and the tree, so it is never
/// slower than its table and a net of many sinks is a tree. In the tree regime the slew is the
/// largest of the stage slew, the slew of the root and the table slew at the crossover load,
/// the load at which the table has the delay of the tree (found by bisection on the table,
/// whose delay does not fall with the load), so the slew belongs to the delay and is not mixed
/// from the other regime. `None` for an arc without its tables.
#[allow(clippy::many_single_char_names, reason = "the names of the bisection")]
fn flop_arc(
    lib: &PackedLib,
    a: &ArcRec,
    in_slew: f64,
    load_ff: f64,
    out: Rf,
    g: &GainModel,
) -> Option<ArcOut> {
    let direct = table_arc(lib, a, in_slew, load_ff, out)?;
    let n = if g.root_cap_ff > 0.0 {
        g.buffer_stages(load_ff / g.root_cap_ff)
    } else {
        0
    };
    let mut r = direct;
    if n > 0
        && let Some(root) = table_arc(lib, a, in_slew, g.target * g.root_cap_ff, out)
    {
        let stage = g.stage[out.idx()];
        let tree = root.delay + f64::from(n) * stage.delay_ps;
        if tree < direct.delay {
            // The crossover: the load in `[0, load_ff]` at which the table delay is `tree`.
            let (mut lo, mut hi) = (0.0, load_ff);
            for _ in 0..48 {
                let mid = f64::midpoint(lo, hi);
                match table_arc(lib, a, in_slew, mid, out) {
                    Some(t) if t.delay < tree => lo = mid,
                    _ => hi = mid,
                }
            }
            let at = table_arc(lib, a, in_slew, hi, out)?;
            r = ArcOut {
                delay: tree,
                slew: stage.slew_ps.max(root.slew).max(at.slew),
            };
        }
    }
    Some(super::finish(r))
}

impl DelayCalc for Gain {
    fn arc(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
    ) -> Option<ArcOut> {
        Gain::eval(lib, a, in_slew, load_ff, out, lib.gain.as_ref())
    }

    fn arc_no_tree(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
    ) -> Option<ArcOut> {
        Gain::eval(lib, a, in_slew, load_ff, out, None)
    }

    fn check(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        data_slew: f64,
        clk_slew: f64,
        data: Rf,
    ) -> Option<f64> {
        super::nldm::check(lib, a, data_slew, clk_slew, data)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use craft_db::library::{FnVar, Function, MasterPin, PinDirection, Sense, TableVar};

    use super::super::testlib::{a_y, arc, constant, fit, fitted, master, nldm, one, pin, table};
    use super::super::{DelayMode, calc};
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * b.abs().max(1.0)
    }

    /// `INV` with the fit `d = 10 + 3h + 0.2s`, slew `7 + 2h`, gains 0.5 to 4.25, `C_in` 2 fF.
    fn inv_lib() -> (LibSet, PackedLib) {
        let m = master(
            "INV",
            a_y(2.0),
            vec![arc(
                Sense::Negative,
                None,
                nldm(constant(1.0), constant(1.0)),
                Some(fitted(fit(10.0, 3.0, 0.2, 0.5, 4.25), 7.0, 2.0)),
            )],
        );
        let set = one(vec![m]);
        let (p, _) = PackedLib::build(&set).unwrap();
        (set, p)
    }

    fn model(target: f64) -> GainModel {
        let stage = BufferStage {
            delay_ps: 30.0,
            slew_ps: 9.0,
        };
        GainModel {
            target,
            buffer: "BUF".to_owned(),
            stage: [stage; 2],
            root_cap_ff: 8.0,
        }
    }

    /// A net of the buffered-net model never has the ideal tree: the fit at the actual gain, the
    /// same query as without a gain model, against `102` of the tree in the test below.
    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "the names of the hand test above"
    )]
    fn a_buffered_net_has_no_ideal_tree() {
        let (set, mut p) = inv_lib();
        let id = set.cell("INV").unwrap();
        let a = p.arcs_of(id)[0].clone();
        p.gain = Some(model(4.0));
        let g = calc(DelayMode::Gain);
        let r = g.arc_no_tree(&p, &a, 100.0, 100.0, Rf::Rise).unwrap();
        assert!(near(r.delay, 180.0) && near(r.slew, 107.0), "{r:?}");
        // The other mode has no tree to skip: the same as its plain query.
        let e = calc(DelayMode::Correlate);
        let (x, y) = (
            e.arc(&p, &a, 100.0, 100.0, Rf::Rise).unwrap(),
            e.arc_no_tree(&p, &a, 100.0, 100.0, Rf::Rise).unwrap(),
        );
        assert_eq!(x.delay.to_bits(), y.delay.to_bits());
    }

    #[test]
    fn stages_of_the_ideal_tree() {
        let g = model(4.0);
        // At or below the target: no tree. 16 = 4^2: driver plus one buffer stage.
        for (h, n) in [
            (0.0, 0),
            (4.0, 0),
            (4.000_001, 1),
            (16.0, 1),
            (16.000_001, 2),
            (64.0, 2),
        ] {
            assert_eq!(g.buffer_stages(h), n, "gain {h}");
        }
        assert_eq!(g.buffer_stages(f64::NAN), 0);
        assert_eq!(g.buffer_stages(f64::INFINITY), MAX_STAGES);
    }

    #[test]
    fn gain_mode_is_the_unclamped_fit_plus_the_tree() {
        let (set, mut p) = inv_lib();
        let id = set.cell("INV").unwrap();
        let a = p.arcs_of(id)[0].clone();
        let g = calc(DelayMode::Gain);
        // Without a model: the fit at the actual gain, no clamp. Load 100 fF over 2 fF is
        // gain 50: d = 10 + 150 + 20 = 180, slew = 7 + 100 = 107.
        let r = g.arc(&p, &a, 100.0, 100.0, Rf::Rise).unwrap();
        assert!(near(r.delay, 180.0) && near(r.slew, 107.0), "{r:?}");
        p.gain = Some(model(4.0));
        // (load, delay, slew) by hand at input slew 100 (0.2 * 100 = 20):
        // gain 2: 10 + 6 + 20 = 36, slew 11;
        // gain 4, the target, no tree: 10 + 12 + 20 = 42, slew 15;
        // gain 0, below the fit range: 10 + 0 + 20 = 30, slew 7;
        // gain 8: driver at 4 (42) and one stage (30) = 72, slew the larger of the stage (9) and
        // the driver at the target (15);
        // gain 50: 4^3 >= 50, driver and two stages: 42 + 60 = 102, slew 15 the same way.
        for (load, d, s) in [
            (4.0, 36.0, 11.0),
            (8.0, 42.0, 15.0),
            (0.0, 30.0, 7.0),
            (16.0, 72.0, 15.0),
            (100.0, 102.0, 15.0),
        ] {
            for out in Rf::ALL {
                let r = g.arc(&p, &a, 100.0, load, out).unwrap();
                assert!(near(r.delay, d) && near(r.slew, s), "load {load}: {r:?}");
            }
        }
    }

    /// A driver whose family has a larger cell: the delay does not fall as the load rises
    /// across the threshold `target * family_cap_ff`, where the net becomes a tree. The
    /// threshold is `4 * 8 = 32` fF; just below it the driver (2 fF) is unbuffered at gain 15.95
    /// (`10 + 47.85 + 20`), just above it the tree alone would give `42 + 30 = 72`.
    #[test]
    fn the_delay_does_not_fall_across_the_tree_threshold() {
        let (set, mut p) = inv_lib();
        let id = set.cell("INV").unwrap();
        let mut a = p.arcs_of(id)[0].clone();
        a.family_cap_ff = 8.0;
        p.gain = Some(model(4.0));
        let g = calc(DelayMode::Gain);
        for out in Rf::ALL {
            let below = g.arc(&p, &a, 100.0, 31.9, out).unwrap();
            let above = g.arc(&p, &a, 100.0, 32.1, out).unwrap();
            assert!(
                above.delay >= below.delay,
                "below {below:?}, above {above:?}"
            );
            // The unbuffered delay of the driver at the threshold load: gain 16.
            assert!(near(above.delay, 10.0 + 48.0 + 20.0), "{above:?}");
            // Far above the threshold the tree is the larger one: 4^3 * 8 >= 400, two stages.
            let far = g.arc(&p, &a, 100.0, 400.0, out).unwrap();
            assert!(near(far.delay, 42.0 + 60.0), "{far:?}");
        }
        // The output slew does not fall across the threshold either: the slew plane of the
        // driver at gain 16 is 39 ps, the stage slew 9 ps.
        for out in Rf::ALL {
            let below = g.arc(&p, &a, 100.0, 31.9, out).unwrap();
            let above = g.arc(&p, &a, 100.0, 32.1, out).unwrap();
            assert!(above.slew >= below.slew, "below {below:?}, above {above:?}");
            assert!(near(above.slew, 7.0 + 32.0), "{above:?}");
        }
        // A sweep of the load never lowers the delay, the slew, or a path of two arcs: the
        // driver and a downstream arc of the same cell at a fixed load, which reads the slew.
        // Both for a driver with a larger cell in its family and for one that is the largest of
        // its family (the unit of the family is its own), with an input-slew term in the slew.
        for f in &mut p.fits {
            for s in [&mut f.rise_slew, &mut f.fall_slew].into_iter().flatten() {
                s.k = 0.1;
            }
        }
        let own = p.arcs_of(id)[0].clone();
        assert!(near(own.family_cap_ff, own.from_cap_ff));
        for driver in [&a, &own] {
            let (mut d_last, mut s_last, mut p_last) = (0.0, 0.0, 0.0);
            for k in 0..2000 {
                let load = f64::from(k) * 0.25;
                let r = g.arc(&p, driver, 100.0, load, Rf::Rise).unwrap();
                let next = g.arc(&p, driver, r.slew, 8.0, Rf::Rise).unwrap();
                let path = r.delay + next.delay;
                let family = driver.family_cap_ff;
                assert!(
                    r.delay >= d_last,
                    "family {family}, load {load}: delay {} after {d_last}",
                    r.delay
                );
                assert!(
                    r.slew >= s_last,
                    "family {family}, load {load}: slew {} after {s_last}",
                    r.slew
                );
                assert!(
                    path >= p_last,
                    "family {family}, load {load}: path {path} after {p_last}"
                );
                (d_last, s_last, p_last) = (r.delay, r.slew, path);
            }
        }
    }

    /// A flop arc (clock edge) has the clock pin as its gain unit, so the tree regime of the
    /// combinational arcs would give it a constant delay above a few fF. It reads its table and
    /// rises with the load; where a tree is faster (the load is above 4 * 8 = 32 fF here: the
    /// largest buffer of the reference family at the target gain) it takes the table at 32 fF
    /// plus the stages of the tree.
    #[test]
    #[allow(clippy::many_single_char_names, reason = "the names of the hand cases")]
    fn a_flop_arc_reads_its_table_up_to_the_root_of_the_tree() {
        // `d = 10 + 2*C` and slew `5 + C/2` for every input slew.
        let tab = |a: f64, b: f64| {
            table(
                TableVar::InputSlewPs,
                &[20.0, 500.0],
                TableVar::LoadFf,
                &[0.0, 100.0],
                &[a, a + 100.0 * b, a, a + 100.0 * b],
            )
        };
        let m = master(
            "FF",
            a_y(2.0),
            vec![arc(
                Sense::Positive,
                None,
                nldm(tab(10.0, 2.0), tab(5.0, 0.5)),
                Some(fitted(fit(10.0, 3.0, 0.2, 0.5, 4.25), 7.0, 2.0)),
            )],
        );
        let set = one(vec![m]);
        let (mut p, _) = PackedLib::build(&set).unwrap();
        let mut a = p.arcs_of(set.cell("FF").unwrap())[0].clone();
        a.kind = ArcKind::RisingEdge;
        a.family_cap_ff = 8.0;
        p.gain = Some(model(4.0));
        let g = calc(DelayMode::Gain);
        let mut last = 0.0;
        for load in [5.0, 10.0, 20.0, 32.0] {
            let r = g.arc(&p, &a, 100.0, load, Rf::Rise).unwrap();
            assert!(near(r.delay, 10.0 + 2.0 * load), "load {load}: {r:?}");
            assert!(near(r.slew, 5.0 + 0.5 * load), "load {load}: {r:?}");
            assert!(r.delay > last);
            last = r.delay;
        }
        // Just above 32 fF the table (74.2 ps) is faster than a stage after the root (104 ps):
        // the table regime, with the slew of the table (21.05 ps), not mixed with the tree's.
        let r = g.arc(&p, &a, 100.0, 32.1, Rf::Rise).unwrap();
        assert!(near(r.delay, 74.2) && near(r.slew, 21.05), "{r:?}");
        // 100 fF over the 8 fF root is gain 12.5: 4^2 >= 12.5, one stage after the root buffer
        // at its 32 fF (74 + 30 = 104 ps), against 210 ps of the table; 200 fF is gain 25 and
        // two stages (134 ps), against 410 ps. The slew is the largest of the stage (9 ps), the
        // root (21 ps) and the table at the crossover load, where the table has the delay of the
        // tree: `10 + 2 L = 104` at 47 fF (28.5 ps) and `= 134` at 62 fF (36 ps).
        for (load, d, sl) in [(100.0, 104.0, 28.5), (200.0, 134.0, 36.0)] {
            let r = g.arc(&p, &a, 100.0, load, Rf::Rise).unwrap();
            assert!(near(r.delay, d), "load {load}: {r:?}");
            assert!((r.slew - sl).abs() < 1e-9, "load {load}: {r:?}");
            assert!(r.delay > last);
            last = r.delay;
        }
        // A sweep of the load: the delay and the slew never fall.
        let (mut d_last, mut s_last) = (0.0, 0.0);
        for k in 0..800 {
            let r = g.arc(&p, &a, 100.0, f64::from(k) * 0.5, Rf::Rise).unwrap();
            assert!(
                r.delay >= d_last && r.slew >= s_last - 1e-9,
                "load {k}: {r:?}"
            );
            (d_last, s_last) = (r.delay, r.slew);
        }
    }

    /// The output slew is the plane `f + g*h + k*s`: `7 + 2h + 0.1 s` here, at the input slew
    /// clipped to the sampled range of the fit (20 to 500 ps).
    #[test]
    fn the_output_slew_follows_the_input_slew() {
        let (set, mut p) = inv_lib();
        let id = set.cell("INV").unwrap();
        let a = p.arcs_of(id)[0].clone();
        for f in &mut p.fits {
            for s in [&mut f.rise_slew, &mut f.fall_slew].into_iter().flatten() {
                s.k = 0.1;
            }
        }
        let g = calc(DelayMode::Gain);
        // Load 8 fF over 2 fF: gain 4.
        for (s_in, want) in [
            (100.0, 25.0),
            (200.0, 35.0),
            (1000.0, 65.0),
            (1.0, 7.0 + 8.0 + 2.0),
        ] {
            for out in Rf::ALL {
                let r = g.arc(&p, &a, s_in, 8.0, out).unwrap();
                assert!(near(r.slew, want), "input slew {s_in}: {r:?}");
            }
        }
    }

    fn with_fn(mut p: MasterPin, input: u16) -> MasterPin {
        p.function = Some(Function::TruthTable {
            vars: vec![FnVar::Pin(input)],
            bits: 0b10,
        });
        p
    }

    /// A buffer `name` of `area` with the fit `d = p + g*h` at every slew, slew plane `5 + h`,
    /// `C_in` 1 fF.
    fn buffer(name: &str, area: f64, p: f64, g: f64) -> Master {
        let mut m = master(
            name,
            vec![
                pin("A", PinDirection::Input, 1.0, None, None),
                with_fn(pin("Y", PinDirection::Output, 0.0, None, None), 0),
            ],
            vec![arc(
                Sense::Positive,
                None,
                nldm(constant(1.0), constant(1.0)),
                Some(fitted(fit(p, g, 0.0, 0.5, 4.25), 5.0, 1.0)),
            )],
        );
        m.area_um2 = Some(area);
        m
    }

    #[test]
    fn the_reference_buffer_is_the_smallest_usable_one_tim0307_tim0308() {
        let mut du = buffer("BUF_DU", 0.5, 1.0, 1.0);
        du.dont_use = true;
        // An inverter: its function is not the input.
        let mut inv = buffer("INV", 0.1, 1.0, 1.0);
        inv.pins[1].function = Some(Function::TruthTable {
            vars: vec![FnVar::Pin(0)],
            bits: 0b01,
        });
        let set = one(vec![
            buffer("BUF_DU", 0.5, 1.0, 1.0),
            buffer("BUF_X1", 1.0, 20.0, 2.0),
            buffer("BUF_X2", 2.0, 15.0, 1.0),
            inv,
        ]);
        let set = {
            // Mark BUF_DU dont_use in the set (masters are in name order).
            let mut libs = set;
            let lib = std::sync::Arc::make_mut(&mut libs.libs[0].library);
            lib.masters[0] = du;
            libs
        };
        let (id, note) = reference_buffer(&set, "").unwrap();
        assert_eq!(set.master(id).name, "BUF_X1");
        let note = note.unwrap();
        assert_eq!(*note.code(), GAIN_BUFFER_CHOSEN);
        assert!(note.message.contains("`BUF_X1`"), "{}", note.message);
        // A named buffer wins without a note, dont_use or not.
        let (named, none_note) = reference_buffer(&set, "BUF_DU").unwrap();
        assert_eq!(set.master(named).name, "BUF_DU");
        assert!(none_note.is_none());
        for (name, text) in [("INV", "no buffer"), ("NOPE", "no cell")] {
            let e = reference_buffer(&set, name).unwrap_err();
            assert_eq!(*e.code(), GAIN_BUFFER);
            assert!(e.message.contains(text), "{}", e.message);
        }
        let bare = one(vec![master("INV", a_y(1.0), vec![])]);
        let e = reference_buffer(&bare, "").unwrap_err();
        assert_eq!(*e.code(), GAIN_BUFFER);
        // The stage of BUF_X1 at gain 4: 20 + 8 = 28 ps, slew 5 + 4 = 9 ps.
        let (p, _) = PackedLib::build(&set).unwrap();
        let g = gain_model(&set, &p, 4.0, set.cell("BUF_X1").unwrap());
        for s in g.stage {
            assert!(near(s.delay_ps, 28.0) && near(s.slew_ps, 9.0), "{s:?}");
        }
        assert_eq!(g.buffer, "BUF_X1");
    }

    /// `set_family_caps`: each arc takes the gain unit of the same arc of the largest cell of
    /// its family (at least its own). Before the call, in any mode but gain, the unit is the
    /// cell's own.
    #[test]
    fn the_family_cap_is_the_unit_of_the_largest_cell_of_the_family() {
        let mut x4 = buffer("BUF_X4", 4.0, 10.0, 1.0);
        x4.pins[0].cap_ff = 4.0;
        let set = one(vec![
            buffer("BUF_X1", 1.0, 20.0, 2.0),
            buffer("BUF_X2", 2.0, 15.0, 1.0),
            x4,
        ]);
        let (mut p, _) = PackedLib::build(&set).unwrap();
        let (x1, x2, x4) = (
            set.cell("BUF_X1").unwrap(),
            set.cell("BUF_X2").unwrap(),
            set.cell("BUF_X4").unwrap(),
        );
        assert!(near(p.arcs_of(x1)[0].family_cap_ff, 1.0));
        assert!(near(p.tree_unit_ff(x1), 1.0));
        p.set_family_caps(&set);
        for c in [x1, x2, x4] {
            assert!(near(p.arcs_of(c)[0].family_cap_ff, 4.0), "{c:?}");
            assert!(near(p.tree_unit_ff(c), 4.0));
        }
        // The own unit of the smaller cell is unchanged.
        assert!(near(p.arcs_of(x1)[0].from_cap_ff, 1.0));
        // The root of a tree of a flop output is the unit of the largest buffer of the family.
        let g = gain_model(&set, &p, 4.0, x1);
        assert!(near(g.root_cap_ff, 4.0), "{}", g.root_cap_ff);
    }

    /// The tree regime for a timer of another mode: the packed library without the family units
    /// gives the threshold of gain mode, `target` times the unit of the largest cell of the
    /// family (16 fF here, not the 4 fF of `BUF_X1` alone), and leaves the library as it was.
    #[test]
    fn the_tree_regime_starts_at_the_target_times_the_unit_of_the_family() {
        let mut x4 = buffer("BUF_X4", 4.0, 10.0, 1.0);
        x4.pins[0].cap_ff = 4.0;
        let set = one(vec![
            buffer("BUF_X1", 1.0, 20.0, 2.0),
            buffer("BUF_X2", 2.0, 15.0, 1.0),
            x4,
        ]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let before = p.clone();
        let r = TreeRegime::new(&set, &p, 4.0).unwrap();
        for name in ["BUF_X1", "BUF_X2", "BUF_X4"] {
            let t = r.threshold_ff(set.cell(name).unwrap()).unwrap();
            assert!(near(t, 16.0), "{name}: {t}");
        }
        assert_eq!(p, before);
        // At another target the threshold follows it.
        let r = TreeRegime::new(&set, &p, 3.0).unwrap();
        assert!(near(
            r.threshold_ff(set.cell("BUF_X1").unwrap()).unwrap(),
            12.0
        ));
    }
}
