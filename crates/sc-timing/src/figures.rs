//! The worst slack, the total negative slack and the violating endpoints, kept up to date by
//! the incremental update in proportion to the edit.
//!
//! Per check (setup and hold) the timer keeps the slack of every endpoint as `Timer::wns_tns`
//! reads it, an ordered set of `(slack, endpoint)` and the fixed-point sum of the negative
//! slacks. A write of an arrival or a required time at an endpoint vertex marks the endpoint
//! (`Timer::mark_end`, one flag per endpoint, so a mark costs O(1)); the next reader
//! (`Timer::wns_tns`, `Timer::violating_endpoints`, `Timer::timing_ready`) reads the slack of
//! the marked endpoints again and moves them in the set: O(marked * log endpoints), never a
//! scan of the endpoints. The worst slack is the first element of the set, the violating
//! endpoints are its prefix below zero, worst first, ties by endpoint index.
//!
//! The sums are integers (`TNS_SCALE`), so the total after any sequence of edits is the one a
//! full read gives, whatever the order of the additions. A full update, a renumbering (which
//! permutes the endpoints) and a rebuild drop the state; the next reader builds it from a
//! parallel full read ([`Timer::wns_tns_full`] is that read, the reference of the tests). The
//! marks in the value writers are the only coupling: a writer of an arrival or a required time
//! of an endpoint vertex must call `mark_end`, and the comparison with the full read in the
//! tests (`tests/it/incremental.rs`) finds a writer that does not.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_kernel::{map_range, sort_by_key};

use crate::path::TNS_SCALE;
use crate::timer::{Timer, invariant};
use crate::types::{El, Scenario};

/// The total order of the bits of a slack: ascending slack (a slack is never `-0.0`: it is normalised with `+ 0.0`).
fn order_key(x: f64) -> i64 {
    let b = i64::from_ne_bytes(x.to_bits().to_ne_bytes());
    if b < 0 { b ^ i64::MAX } else { b }
}

/// One check: the slack per endpoint (NaN for none), the ordered set and the total.
#[derive(Clone, Debug, Default)]
struct Side {
    slack: Vec<f64>,
    set: BTreeSet<(i64, u32)>,
    /// The sum of the negative slacks at `TNS_SCALE`, in 128 bits: one slack fits 64 bits, the
    /// sum of the endpoints of a design with long wires does not.
    tns: i128,
}

fn fixed(slack: f64) -> Result<i64, Diagnostic> {
    TNS_SCALE
        .to_fixed(slack)
        .ok_or_else(|| invariant(format!("a slack of {slack} ps does not fit the sum")))
}

impl Side {
    /// Puts the new slack of endpoint `e`.
    fn put(&mut self, e: u32, new: Option<f64>) -> Result<(), Diagnostic> {
        let old = self.slack[e as usize];
        if !old.is_nan() {
            self.set.remove(&(order_key(old), e));
            if old < 0.0 {
                self.tns -= i128::from(fixed(old)?);
            }
        }
        let x = new.unwrap_or(f64::NAN);
        self.slack[e as usize] = x;
        if !x.is_nan() {
            self.set.insert((order_key(x), e));
            if x < 0.0 {
                self.tns += i128::from(fixed(x)?);
            }
        }
        Ok(())
    }

    /// The state from the slacks `all`, in endpoint order.
    fn build(all: Vec<Option<f64>>) -> Result<Side, Diagnostic> {
        let mut tns = 0_i128;
        let mut keys: Vec<(i64, u32)> = Vec::new();
        let mut slack = Vec::with_capacity(all.len());
        for (e, s) in all.into_iter().enumerate() {
            slack.push(s.unwrap_or(f64::NAN));
            if let Some(x) = s {
                keys.push((order_key(x), u32::try_from(e).unwrap_or(u32::MAX)));
                if x < 0.0 {
                    tns += i128::from(fixed(x)?);
                }
            }
        }
        // Distinct keys (the endpoint is part of each), so a sort of any kind gives one order.
        sort_by_key(&mut keys, |k| *k);
        Ok(Side {
            slack,
            set: keys.into_iter().collect(),
            tns,
        })
    }

    fn wns(&self) -> Option<f64> {
        self.set.first().map(|&(_, e)| self.slack[e as usize])
    }

    fn violating(&self) -> Vec<(usize, f64)> {
        self.below(0.0)
    }

    /// The number of endpoints with a slack below zero, without the list.
    fn violating_count(&self) -> usize {
        self.set.range(..(order_key(0.0 + 0.0), 0)).count()
    }

    /// The endpoints with a slack below `limit`, worst first, ties by endpoint index.
    fn below(&self, limit: f64) -> Vec<(usize, f64)> {
        self.set
            .range(..(order_key(limit + 0.0), 0))
            .map(|&(_, e)| (e as usize, self.slack[e as usize]))
            .collect()
    }
}

/// The figures of both checks, and the endpoints written since they were read.
#[derive(Clone, Debug, Default)]
pub(crate) struct Figures {
    valid: bool,
    sides: [Side; 2],
    /// Endpoints marked since the last read, once each.
    dirty: Vec<u32>,
    flag: Vec<bool>,
}

impl Figures {
    /// Drops the state: the next reader builds it again.
    pub(crate) fn invalidate(&mut self) {
        *self = Figures::default();
    }

    /// Marks endpoint `e`: its arrival or required time was written.
    pub(crate) fn mark(&mut self, e: u32) {
        if self.valid && !self.flag[e as usize] {
            self.flag[e as usize] = true;
            self.dirty.push(e);
        }
    }

    pub(crate) fn current(&self) -> bool {
        self.valid && self.dirty.is_empty()
    }
}

/// The worst slack and the violating endpoints of a side over scenarios (see `Timer::kept_worst`).
type WorstFigures = (Option<f64>, Vec<(usize, f64)>);

impl Timer {
    /// The slack of endpoint `i` for `el` as `wns_tns` counts it: the worst edge of a
    /// constrained endpoint, `None` for none.
    fn endpoint_figure(&self, i: usize, el: El) -> Option<f64> {
        if !self.constrained[i] {
            return None;
        }
        self.slack_of(self.endpoints[i].vertex, el)
            .map(|s| s[0].min(s[1]) + 0.0)
    }

    /// The slack of every endpoint for `el` by a full read, in parallel.
    fn figure_scan(&self, el: El) -> Vec<Option<f64>> {
        map_range(self.endpoints.len(), |i| self.endpoint_figure(i, el))
    }

    /// Brings the figures up to date: reads the marked endpoints again, or builds them from a
    /// full read when there is no state. The values must be up to date ([`Timer::ensure`]).
    pub(crate) fn flush_figures(&mut self) -> Result<(), Diagnostic> {
        if self.sv[self.cur].figures.current() {
            return Ok(());
        }
        let mut figs = std::mem::take(&mut self.sv[self.cur].figures);
        let r = self.flush_into(&mut figs);
        // After an error the state is dropped, so the next reader builds it again.
        self.sv[self.cur].figures = if r.is_ok() { figs } else { Figures::default() };
        r
    }

    fn flush_into(&mut self, figs: &mut Figures) -> Result<(), Diagnostic> {
        if figs.valid {
            let dirty = std::mem::take(&mut figs.dirty);
            self.stats.figures += dirty.len() as u64;
            let reads: Vec<[Option<f64>; 2]> = map_range(dirty.len(), |k| {
                let i = dirty[k] as usize;
                // Indexed by `El::idx`, the order of the sides.
                let mut r = [None; 2];
                for el in El::ALL {
                    r[el.idx()] = self.endpoint_figure(i, el);
                }
                r
            });
            for (&e, r) in dirty.iter().zip(&reads) {
                figs.flag[e as usize] = false;
                for el in El::ALL {
                    figs.sides[el.idx()].put(e, r[el.idx()])?;
                }
            }
        } else {
            self.stats.figures += self.endpoints.len() as u64;
            let mut sides = [Side::default(), Side::default()];
            for el in El::ALL {
                sides[el.idx()] = Side::build(self.figure_scan(el))?;
            }
            *figs = Figures {
                valid: true,
                sides,
                dirty: Vec::new(),
                flag: vec![false; self.endpoints.len()],
            };
        }
        Ok(())
    }

    /// Marks endpoint `e` (an index of [`Timer::endpoints`]) for the figures.
    pub(crate) fn mark_end(&mut self, e: u32) {
        self.sv[self.cur].figures.mark(e);
    }

    /// The side of `el`; the figures are current.
    pub(crate) fn figure_side(&self, el: El) -> (Option<f64>, f64) {
        debug_assert!(
            self.sv[self.cur].figures.current(),
            "the figures are not current"
        );
        let s = &self.sv[self.cur].figures.sides[el.idx()];
        (s.wns(), TNS_SCALE.to_f64_wide(s.tns))
    }

    /// The violating endpoints of `el`; the figures are current.
    pub(crate) fn figure_violating(&self, el: El) -> Vec<(usize, f64)> {
        debug_assert!(
            self.sv[self.cur].figures.current(),
            "the figures are not current"
        );
        self.sv[self.cur].figures.sides[el.idx()].violating()
    }

    /// The number of violating endpoints of `el` (the length of [`Timer::figure_violating`]
    /// without building it); the figures are current.
    pub(crate) fn figure_violating_count(&self, el: El) -> usize {
        debug_assert!(
            self.sv[self.cur].figures.current(),
            "the figures are not current"
        );
        self.sv[self.cur].figures.sides[el.idx()].violating_count()
    }

    /// The number of timed endpoints of `el`; the figures are current.
    pub(crate) fn figure_timed(&self, el: El) -> usize {
        debug_assert!(
            self.sv[self.cur].figures.current(),
            "the figures are not current"
        );
        self.sv[self.cur].figures.sides[el.idx()].set.len()
    }

    /// The endpoints of `el` with a slack below `limit`; the figures are current.
    pub(crate) fn figure_below(&self, el: El, limit: f64) -> Vec<(usize, f64)> {
        debug_assert!(
            self.sv[self.cur].figures.current(),
            "the figures are not current"
        );
        self.sv[self.cur].figures.sides[el.idx()].below(limit)
    }

    /// The worst slack and the total negative slack of `el` in fixed point at `TNS_SCALE`;
    /// the figures are current.
    pub(crate) fn figure_fixed(&self, el: El) -> Result<(Option<i64>, i64), Diagnostic> {
        debug_assert!(
            self.sv[self.cur].figures.current(),
            "the figures are not current"
        );
        let s = &self.sv[self.cur].figures.sides[el.idx()];
        let w = s.wns().map(fixed).transpose()?;
        let t = i64::try_from(s.tns)
            .map_err(|_| invariant("the total negative slack does not fit the sum"))?;
        Ok((w, t))
    }

    /// The worst slack and the total negative slack of the constrained endpoints for `el`.
    /// Endpoints without a capture clock or without a launch are left out of both. The worst
    /// slack is `None` when no endpoint has a slack. The total is summed in fixed point at
    /// `TNS_SCALE`, as in the summary. The figures are kept up to date by the sync: the cost
    /// is that of the endpoints the update wrote, not of all endpoints (the first call after a
    /// full update reads them all).
    ///
    /// With [`Scenario::WORST`]: the worst slack of the scenarios whose checks include the side,
    /// and the total of the smallest slack of each endpoint that violates in one of them, from
    /// their kept figures (the cost follows the violators, not the endpoints).
    ///
    /// # Errors
    /// As [`Timer::slack`]; `TIM0001` when a slack or the sum does not fit the fixed point.
    pub fn wns_tns(&mut self, sc: Scenario, el: El) -> Result<(Option<f64>, f64), Diagnostic> {
        if sc == Scenario::WORST {
            let (wns, violating) = self.kept_worst(el)?;
            let mut acc = crate::path::Acc::new(TNS_SCALE);
            for &(_, slack) in &violating {
                acc.add(slack)?;
            }
            return Ok((wns, acc.tns_ps()));
        }
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.ensure()?;
            t.flush_figures()?;
            let s = &t.sv[t.cur].figures.sides[el.idx()];
            Ok((s.wns(), TNS_SCALE.to_f64_wide(s.tns)))
        })
    }

    /// The worst over the scenarios whose checks include `el`, from their kept figures: the
    /// smallest worst slack, and the endpoints with a negative slack in any of them, each with
    /// its smallest slack, worst first (ties by endpoint index). The cost is that of the
    /// updates and of the violators of each scenario, never a pass over the endpoints. The
    /// total negative slack of the result is the sum over these endpoints: that of the
    /// smallest slack of each endpoint, as [`Timer::wns_tns_full`] sums it.
    fn kept_worst(&mut self, el: El) -> Result<WorstFigures, Diagnostic> {
        let list = self.scenario_list(Scenario::WORST, Some(el))?;
        self.ensure_scenarios(&list)?;
        let mut wns: Option<f64> = None;
        let mut by_endpoint: BTreeMap<usize, f64> = BTreeMap::new();
        for s in list {
            let (w, violating) = self.with_scenario(s, |t| {
                t.flush_figures()?;
                let side = &t.sv[t.cur].figures.sides[el.idx()];
                Ok((side.wns(), side.violating()))
            })?;
            wns = match (wns, w) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, None) => a,
                (None, b) => b,
            };
            for (e, x) in violating {
                let m = by_endpoint.entry(e).or_insert(x);
                *m = m.min(x);
            }
        }
        let mut out: Vec<(usize, f64)> = by_endpoint.into_iter().collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        Ok((wns, out))
    }

    /// The slack of every endpoint for `el` that a scenario of `sc` gives, in endpoint order:
    /// the endpoint's own for one scenario, the minimum over the scenarios of the side for
    /// [`Scenario::WORST`]. `None` for an endpoint with no slack in any of them.
    fn scan_of(&mut self, sc: Scenario, el: El) -> Result<Vec<Option<f64>>, Diagnostic> {
        let list = self.scenario_list(sc, Some(el))?;
        let mut best: Vec<Option<f64>> = Vec::new();
        for s in list {
            let scan = self.with_scenario(s, |t| {
                t.ensure()?;
                Ok(t.figure_scan(el))
            })?;
            if best.is_empty() {
                best = scan;
                continue;
            }
            for (b, x) in best.iter_mut().zip(scan) {
                *b = match (*b, x) {
                    (Some(a), Some(c)) => Some(a.min(c)),
                    (a, None) => a,
                    (None, c) => c,
                };
            }
        }
        Ok(best)
    }

    /// The endpoints with a negative slack for `el` and their slack, worst first, ties by
    /// endpoint index (an index of [`Timer::endpoints`]). The cost follows the update and the
    /// number of violators, as [`Timer::wns_tns`].
    ///
    /// # Errors
    /// As [`Timer::wns_tns`].
    pub fn violating_endpoints(
        &mut self,
        sc: Scenario,
        el: El,
    ) -> Result<Vec<(usize, f64)>, Diagnostic> {
        if sc == Scenario::WORST {
            return Ok(self.kept_worst(el)?.1);
        }
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.ensure()?;
            t.flush_figures()?;
            Ok(t.sv[t.cur].figures.sides[el.idx()].violating())
        })
    }

    /// [`Timer::wns_tns`] by a full read of every endpoint, in parallel, summed in endpoint
    /// order: the reference of the kept figures.
    ///
    /// # Errors
    /// As [`Timer::wns_tns`].
    pub fn wns_tns_full(&mut self, sc: Scenario, el: El) -> Result<(Option<f64>, f64), Diagnostic> {
        let mut acc = crate::path::Acc::new(TNS_SCALE);
        for s in self.scan_of(sc, el)?.into_iter().flatten() {
            acc.add(s)?;
        }
        Ok(((acc.wns.is_finite()).then_some(acc.wns), acc.tns_ps()))
    }

    /// [`Timer::violating_endpoints`] by a full read of every endpoint: the reference.
    ///
    /// # Errors
    /// As [`Timer::wns_tns`].
    pub fn violating_endpoints_full(
        &mut self,
        sc: Scenario,
        el: El,
    ) -> Result<Vec<(usize, f64)>, Diagnostic> {
        let mut out: Vec<(usize, f64)> = self
            .scan_of(sc, el)?
            .into_iter()
            .enumerate()
            .filter_map(|(i, s)| s.filter(|&x| x < 0.0).map(|x| (i, x)))
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        Ok(out)
    }
}

#[cfg(test)]
#[path = "figures_tests.rs"]
mod tests;
