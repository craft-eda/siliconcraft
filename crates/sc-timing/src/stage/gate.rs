//! Gate queries of a repair search: the arcs of a cell into an output pin read at one input slew
//! and one lumped load, the intrinsic delay and the drive resistance of an output pin, and the
//! target slews and loads of the buffer list. They are the numbers the legacy setup repair of
//! the published resizer reads \[@openroad-rsz-setup-code\] (`gateDelay`, `intrinsicDelay`,
//! `driveResistance`, `findBufferTargetSlews`, `findTargetLoad`), taken from the Liberty tables
//! of the cell in the delay mode of the timer. Pure functions of the packed library, so they run
//! in parallel.

use craft_core::id::LibCellId;
use craft_db::library::{ArcKind, TableVar};

use super::StageCalc;
use crate::delay::{ArcRec, TableRef, calc, out_edges};
use crate::types::Rf;

/// Whether an arc is a timing check (it has no delay into an output pin).
fn is_check(k: ArcKind) -> bool {
    !matches!(
        k,
        ArcKind::Combinational
            | ArcKind::RisingEdge
            | ArcKind::FallingEdge
            | ArcKind::Clear
            | ArcKind::Preset
            | ArcKind::ThreeStateEnable
            | ArcKind::ThreeStateDisable
    )
}

/// The input edges an arc times: a clock-to-output arc its clock edge, every other both.
fn in_edges(a: &ArcRec) -> &'static [Rf] {
    match a.kind {
        ArcKind::RisingEdge => &[Rf::Rise],
        ArcKind::FallingEdge => &[Rf::Fall],
        _ => &Rf::ALL,
    }
}

impl StageCalc<'_> {
    /// The arcs of `cell` into `out_pin` that are no timing check, with the input edge and the
    /// output edge each one times, for the output edge `out_rf` (`None`: both).
    fn gate_arcs(
        &self,
        cell: LibCellId,
        out_pin: u16,
        out_rf: Option<Rf>,
    ) -> impl Iterator<Item = (&ArcRec, Rf, Rf)> {
        let arcs: &[ArcRec] = if (cell.raw() as usize) < self.lib.cells.len() {
            self.lib.arcs_of(cell)
        } else {
            &[]
        };
        arcs.iter()
            .filter(move |a| a.to_pin == out_pin && !is_check(a.kind))
            .flat_map(move |a| {
                in_edges(a).iter().flat_map(move |&i| {
                    out_edges(a.sense, i)
                        .iter()
                        .copied()
                        .filter(move |&o| out_rf.is_none_or(|r| r == o))
                        .map(move |o| (a, i, o))
                })
            })
    }

    /// The delay in ps of `cell` into `out_pin` for the output edge `out_rf` (`None`: the larger
    /// edge) at the load `load_ff`: the largest over its arcs, each read at the slew of its
    /// input edge `in_slew_ps` (index 0 rise, 1 fall). `None` when no arc has a table.
    #[must_use]
    pub fn gate_delay_ps(
        &self,
        cell: LibCellId,
        out_pin: u16,
        out_rf: Option<Rf>,
        in_slew_ps: [f64; 2],
        load_ff: f64,
    ) -> Option<f64> {
        let c = calc(self.mode);
        self.gate_arcs(cell, out_pin, out_rf)
            .filter_map(|(a, i, o)| c.arc(self.lib, a, in_slew_ps[i.idx()], load_ff, o))
            .map(|r| r.delay)
            .reduce(f64::max)
    }

    /// The output slew in ps of `cell` into `out_pin` at the load `load_ff`: the largest over its
    /// arcs (no timing check), each read at the input slew `in_slew_ps` on both input edges
    /// (`findBufferLoadLimitImpliedByDriverSlew` of the published resizer reads it so). `None`
    /// when no arc has a table.
    #[must_use]
    pub fn gate_slew_ps(
        &self,
        cell: LibCellId,
        out_pin: u16,
        in_slew_ps: f64,
        load_ff: f64,
    ) -> Option<f64> {
        let c = calc(self.mode);
        self.gate_arcs(cell, out_pin, None)
            .filter_map(|(a, _, o)| c.arc(self.lib, a, in_slew_ps, load_ff, o))
            .map(|r| r.slew)
            .reduce(f64::max)
    }

    /// The output slew in ps of `cell` into `out_pin` at the load `load_ff`: the largest over
    /// its arcs (no timing check), each read at the slew of its input edge `in_slew_ps` (index 0
    /// rise, 1 fall). `None` when no arc has a table.
    #[must_use]
    pub fn gate_slew_edges_ps(
        &self,
        cell: LibCellId,
        out_pin: u16,
        in_slew_ps: [f64; 2],
        load_ff: f64,
    ) -> Option<f64> {
        let c = calc(self.mode);
        self.gate_arcs(cell, out_pin, None)
            .filter_map(|(a, i, o)| c.arc(self.lib, a, in_slew_ps[i.idx()], load_ff, o))
            .map(|r| r.slew)
            .reduce(f64::max)
    }

    /// The output slew in ps of every arc of `cell` (no timing check, every output pin) at the
    /// load `load_ff`: each arc reads the slew `in_slew_ps(from_pin)` of its input pin, per input
    /// edge (index 0 rise, 1 fall); an arc whose input has no slew (NaN) is left out
    /// (`checkDriverArcSlew` of the published resizer).
    #[must_use]
    pub fn arc_slews_ps(
        &self,
        cell: LibCellId,
        in_slew_ps: impl Fn(u16) -> [f64; 2],
        load_ff: f64,
    ) -> Vec<f64> {
        let c = calc(self.mode);
        let n_pins = if (cell.raw() as usize) < self.lib.cells.len() {
            self.lib.pins_of(cell).len()
        } else {
            0
        };
        let mut out = Vec::new();
        for out_pin in 0..n_pins {
            let Ok(out_pin) = u16::try_from(out_pin) else {
                break;
            };
            for (a, i, o) in self.gate_arcs(cell, out_pin, None) {
                let slew = in_slew_ps(a.from_pin)[i.idx()];
                if slew.is_nan() {
                    continue;
                }
                if let Some(r) = c.arc(self.lib, a, slew, load_ff, o) {
                    out.push(r.slew);
                }
            }
        }
        out
    }

    /// The delay in ps of the arcs of `cell` from `from_pin` into `out_pin` for the input edge
    /// `in_rf` and the output edge `out_rf` at slew 0 and load 0 (the intrinsic delay of the
    /// arc); the largest over the arcs with different conditions. `None` for no such arc.
    #[must_use]
    pub fn intrinsic_arc_ps(
        &self,
        cell: LibCellId,
        from_pin: u16,
        out_pin: u16,
        in_rf: Rf,
        out_rf: Rf,
    ) -> Option<f64> {
        let c = calc(self.mode);
        self.gate_arcs(cell, out_pin, Some(out_rf))
            .filter(|(a, i, _)| a.from_pin == from_pin && *i == in_rf)
            .filter_map(|(a, _, o)| c.arc(self.lib, a, 0.0, 0.0, o))
            .map(|r| r.delay)
            .reduce(f64::max)
    }

    /// The intrinsic delay in ps of `out_pin` for the output edge `out_rf` (`None`: both): the
    /// largest delay of its arcs at slew 0 and load 0 that is above 0; 0 for none.
    #[must_use]
    pub fn intrinsic_pin_ps(&self, cell: LibCellId, out_pin: u16, out_rf: Option<Rf>) -> f64 {
        let c = calc(self.mode);
        self.gate_arcs(cell, out_pin, out_rf)
            .filter_map(|(a, _, o)| c.arc(self.lib, a, 0.0, 0.0, o))
            .map(|r| r.delay)
            .filter(|d| *d > 0.0)
            .fold(0.0, f64::max)
    }

    /// The drive resistance of `out_pin` for the output edge `out_rf` (`None`: both) in ps per
    /// fF: for each arc the output slew at input slew 0 and the largest load of its slew table,
    /// over that load; the largest over the arcs above 0; 0 for none.
    #[must_use]
    pub fn drive_resistance_pin(&self, cell: LibCellId, out_pin: u16, out_rf: Option<Rf>) -> f64 {
        let c = calc(self.mode);
        let mut best = 0.0_f64;
        for (a, _, o) in self.gate_arcs(cell, out_pin, out_rf) {
            let Some(t) = a.slew[o.idx()].as_ref() else {
                continue;
            };
            let (cap, slew) = match self.max_load(t) {
                Some(cap) => (
                    cap,
                    c.arc(self.lib, a, 0.0, cap, o).map(|r| r.slew.max(0.0)),
                ),
                None => (1.0, Some(0.0)),
            };
            if let Some(s) = slew {
                best = best.max(s / cap);
            }
        }
        best
    }

    /// The largest point of the load axis of `t`.
    fn max_load(&self, t: &TableRef) -> Option<f64> {
        [(t.var1, &t.i1), (t.var2, &t.i2)]
            .into_iter()
            .find(|(v, _)| *v == Some(TableVar::LoadFf))
            .and_then(|(_, r)| {
                self.lib.data[r.start as usize..r.end as usize]
                    .last()
                    .copied()
            })
    }

    /// The input capacitance in fF of pin `pin` of `cell` for the edge `rf`.
    #[must_use]
    pub fn in_cap_ff(&self, cell: LibCellId, pin: u16, rf: Rf) -> f64 {
        self.lib.pin_cap_ff(cell, pin, rf)
    }

    /// The target slews of the buffers `buffers` (rise, fall) in ps: for each arc of each
    /// buffer the output slew at a load of `factor` times the input capacitance of the edge it
    /// is entered on, first from slew 0 and then from that slew; the mean over the arcs of each
    /// output edge. 0 for an edge no arc gives.
    #[must_use]
    pub fn target_slews(&self, buffers: &[LibCellId], factor: f64) -> [f64; 2] {
        let c = calc(self.mode);
        let (mut sum, mut n) = ([0.0_f64; 2], [0_u32; 2]);
        for &b in buffers {
            let Some(bt) = self.buffer_timing(b) else {
                continue;
            };
            for (a, i, o) in self.gate_arcs(b, bt.out_pin, None) {
                if a.from_pin != bt.in_pin {
                    continue;
                }
                let load = self.lib.pin_cap_ff(b, bt.in_pin, i) * factor;
                let Some(first) = c.arc(self.lib, a, 0.0, load, o) else {
                    continue;
                };
                let Some(second) = c.arc(self.lib, a, first.slew, load, o) else {
                    continue;
                };
                sum[o.idx()] += second.slew;
                n[o.idx()] += 1;
            }
        }
        [0, 1].map(|k| {
            if n[k] > 0 {
                sum[k] / f64::from(n[k])
            } else {
                0.0
            }
        })
    }

    /// The target load of `cell` in fF: the mean over its arcs (no timing check) of the load at
    /// which the output slew of the arc equals the target slew of its output edge, read from the
    /// target slew of its input edge; a bisection to 1% from 0 to 1 pF, doubling the upper end
    /// while the slew stays below the target. 0 for an arc whose slew at no load is above the
    /// target and for a cell with no arc.
    #[must_use]
    pub fn target_load_ff(&self, cell: LibCellId, target: [f64; 2]) -> f64 {
        let c = calc(self.mode);
        let n_pins = self.lib.pins_of(cell).len();
        let (mut sum, mut n) = (0.0_f64, 0_u32);
        for out_pin in 0..n_pins {
            let Ok(out_pin) = u16::try_from(out_pin) else {
                break;
            };
            for (a, i, o) in self.gate_arcs(cell, out_pin, None) {
                n += 1;
                let (tin, tout) = (target[i.idx()], target[o.idx()]);
                let diff = |load: f64| -> Option<f64> {
                    Some(c.arc(self.lib, a, tin, load, o)?.slew.max(0.0) - tout)
                };
                let Some(d1) = diff(0.0) else {
                    continue;
                };
                if d1 > 0.0 {
                    continue;
                }
                let (mut lo, mut hi) = (0.0_f64, 1000.0_f64);
                let Some(mut d2) = diff(hi) else {
                    continue;
                };
                while (lo - hi).abs() > lo.max(hi) * 0.01 {
                    if d2 < 0.0 {
                        lo = hi;
                        hi *= 2.0;
                        let Some(d) = diff(hi) else {
                            break;
                        };
                        d2 = d;
                    } else {
                        let mid = f64::midpoint(lo, hi);
                        let Some(d3) = diff(mid) else {
                            break;
                        };
                        if d3 < 0.0 {
                            lo = mid;
                        } else {
                            hi = mid;
                            d2 = d3;
                        }
                    }
                }
                sum += lo;
            }
        }
        if n > 0 { sum / f64::from(n) } else { 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use craft_core::id::LibCellId;
    use craft_db::library::{DelayKind, Sense, TableVar, Thresholds};

    use crate::delay::testlib::{a_y, arc, library, master, nldm, set, table};
    use crate::delay::{DelayMode, PackedLib};
    use crate::stage::StageCalc;
    use crate::types::Rf;

    /// One buffer `X` whose delay is `5 + 0.1 slew + 2 load` and whose slew is
    /// `10 + 0.05 slew + 3 load` on the grid slew {0, 100} by load {0, 10, 20}.
    fn lib() -> PackedLib {
        let (s, l) = (TableVar::InputSlewPs, TableVar::LoadFf);
        let delay = table(
            s,
            &[0.0, 100.0],
            l,
            &[0.0, 10.0, 20.0],
            &[5.0, 25.0, 45.0, 15.0, 35.0, 55.0],
        );
        let slew = table(
            s,
            &[0.0, 100.0],
            l,
            &[0.0, 10.0, 20.0],
            &[10.0, 40.0, 70.0, 15.0, 45.0, 75.0],
        );
        let x = master(
            "X",
            a_y(2.0),
            vec![arc(Sense::Positive, None, nldm(delay, slew), None)],
        );
        let libs = set(vec![library(
            "lib",
            DelayKind::Liberty,
            Thresholds::default(),
            vec![x],
        )]);
        PackedLib::build(&libs).unwrap().0
    }

    fn near(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol, "{a} vs {b}");
    }

    #[test]
    fn the_gate_numbers_are_the_values_of_the_liberty_table() {
        let lib = lib();
        let calc = StageCalc::lumped(&lib, DelayMode::Correlate);
        let x = LibCellId::new(0);
        near(
            calc.gate_delay_ps(x, 1, Some(Rf::Rise), [50.0; 2], 5.0)
                .unwrap(),
            20.0,
            1e-9,
        );
        near(
            calc.gate_delay_ps(x, 1, None, [50.0, 100.0], 5.0).unwrap(),
            5.0 + 10.0 + 10.0,
            1e-9,
        );
        near(
            calc.intrinsic_arc_ps(x, 0, 1, Rf::Fall, Rf::Fall).unwrap(),
            5.0,
            1e-9,
        );
        assert_eq!(calc.intrinsic_arc_ps(x, 0, 1, Rf::Fall, Rf::Rise), None);
        near(calc.intrinsic_pin_ps(x, 1, None), 5.0, 1e-9);
        // The slew at slew 0 and the largest load (20 fF) is 70 ps.
        near(calc.drive_resistance_pin(x, 1, Some(Rf::Rise)), 3.5, 1e-9);
        near(calc.drive_resistance_pin(x, 99, None), 0.0, 0.0);
    }

    #[test]
    fn the_target_load_is_where_the_output_slew_meets_the_target() {
        let lib = lib();
        let calc = StageCalc::lumped(&lib, DelayMode::Correlate);
        // Rise: 10 + 0.05 * 20 + 3 l = 20 gives 3 fF; fall: 10 + 2 + 3 l = 40 gives 9.33 fF.
        let l = calc.target_load_ff(LibCellId::new(0), [20.0, 40.0]);
        near(l, f64::midpoint(3.0, 28.0 / 3.0), 0.1);
        // A target below the slew at no load gives 0 for both arcs.
        assert_eq!(
            calc.target_load_ff(LibCellId::new(0), [5.0, 5.0]).to_bits(),
            0
        );
    }
}
