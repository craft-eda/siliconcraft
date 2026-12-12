//! Delay calculation: the packed library and the three delay modes.
//!
//! - `packed`: [`PackedLib`], the timing data of a library set in flat arrays.
//! - `nldm`: table lookup and [`Correlate`](nldm::Correlate) mode.
//! - `fit`: [`Estimate`](fit::Estimate) mode. An arc without a fit reads its tables.
//! - `gain`: [`Gain`](gain::Gain) mode: the fit at the actual gain, unclamped, with an ideal
//!   buffer tree above the target gain.
//! - `load`: the pin load a driver sees.
//!
//! One trait, [`DelayCalc`], serves every mode; [`calc`] picks one. Arc semantics (unateness
//! and conditional arcs) are in [`out_edges`] and [`merge`]. The design page "Delay
//! calculation" gives the decisions and their evidence.

pub mod fit;
pub mod gain;
pub mod load;
pub mod nldm;
pub mod packed;
mod packed_build;
pub mod wave;

use std::sync::atomic::{AtomicU64, Ordering};

use sc_api::diag::Diagnostic;
use sc_db::library::Sense;

pub use packed::{
    ArcRec, CellRec, LibId, LibLimit, PackedLib, PinFunc, PinLimits, PinRec, PinThr, TableRef,
};
pub use packed_build::{
    AdmittedPacked, PackedAdmissionError, PackedBuildBounds, PackedBuildPlan, PackedFailureRef,
    PackedPlanError, PackedStorageError,
};

#[cfg(test)]
pub(crate) fn inject_packed_reserve_failure(at: Option<usize>) {
    packed_build::inject_reserve_failure(at);
}

use crate::codes::{IDEAL_CLOCK_SLEW, OUT_OF_FIT_RANGE};
use crate::types::{El, Rf};

/// The delay and output slew of one arc evaluation, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcOut {
    /// The delay from the input threshold to the output threshold.
    pub delay: f64,
    /// The slew of the output edge. 0 when the arc has no slew model (or a fixed-delay
    /// library).
    pub slew: f64,
    /// Estimate mode only: the query lay outside the range the fit was sampled on, so the gain
    /// was clamped or the slew clipped. Count these and report them with
    /// [`out_of_range_note`].
    pub clamped: bool,
    /// Part of `clamped`: the gain lay above the range (an overloaded driver), so the query is
    /// a real overload and not only a slew or a small gain clamped to the sampled range.
    pub gain_clamped: bool,
}

static NEGATIVE: AtomicU64 = AtomicU64::new(0);

/// Debug builds count the evaluations whose delay or slew came out negative, which a linear
/// extrapolation of a table or a fit can give. A negative delay is kept (spec section 4); a
/// negative slew is set to 0 by `finish`. The counter shows how often either happens. Always
/// 0 in a release build. The count does not depend on the thread count.
#[must_use]
pub fn negative_results() -> u64 {
    NEGATIVE.load(Ordering::Relaxed)
}

/// Every arc evaluation leaves through here: it counts a negative result (see
/// [`negative_results`]) and sets a slew at or below 0 to 0. A slew is the time between two
/// thresholds of one monotonic edge and cannot be negative; the linear extrapolation of a
/// transition table far beyond its last load (a driver of thousands of sinks) gives one, which
/// the next stage would read as a faster edge than a step and turn into a negative delay. The
/// delay is kept as the line gives it. NaN stays NaN.
fn finish(mut r: ArcOut) -> ArcOut {
    if cfg!(debug_assertions) && (r.delay < 0.0 || r.slew < 0.0) {
        NEGATIVE.fetch_add(1, Ordering::Relaxed);
    }
    if r.slew <= 0.0 {
        r.slew = 0.0;
    }
    r
}

/// A delay mode: the way an arc evaluation turns an input slew and a load into a delay and an
/// output slew.
pub trait DelayCalc: Sync {
    /// The delay and output slew of arc `a` for output edge `out`.
    ///
    /// `in_slew` is the slew of the input edge that causes `out` (see [`out_edges`]), in ps.
    /// `load_ff` is the load in fF: the total capacitance for the lumped driver model, the
    /// effective capacitance for the Ceff model. `lib` is the library that holds `a`.
    ///
    /// A fixed-delay library ([`DelayKind::Unit`](sc_db::library::DelayKind::Unit)) gives its
    /// delay and slew 0 in both modes.
    ///
    /// `None` when the arc has no model for `out`, for example a non-unate arc with a
    /// `cell_fall` table only has none for a rising output. Ask [`ArcRec::has_delay`] or test
    /// the result; a value is never invented. The packed library has already refused a delay
    /// table without its transition table.
    fn arc(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
    ) -> Option<ArcOut>;

    /// [`DelayCalc::arc`] for a driver whose net is a row of the buffered-net model, whose
    /// buffers the model already counts: gain mode takes the fit at the actual gain with no ideal
    /// tree, so the tree is never counted twice; the other modes have no tree.
    fn arc_no_tree(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
    ) -> Option<ArcOut> {
        self.arc(lib, a, in_slew, load_ff, out)
    }

    /// The constraint value in ps of a check arc `a` (setup, hold) for a data edge `data` on
    /// the constrained pin, from the data slew and the clock slew. Both modes read the table.
    /// `None` when the arc has no constraint table for that edge. The result can be negative.
    fn check(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        data_slew: f64,
        clk_slew: f64,
        data: Rf,
    ) -> Option<f64>;
}

/// How delays are computed (knob `timing.delay_calc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelayMode {
    /// The fitted planes of the delay and the output slew, clamped to the fit range.
    Estimate,
    /// The tables: bilinear inside, linear extrapolation outside.
    Correlate,
    /// The fitted plane at the actual gain, unclamped, with an ideal buffer tree above the
    /// target gain ([`gain`]).
    Gain,
}

impl DelayMode {
    /// The mode named by the knob value `estimate`, `correlate` or `gain`.
    #[must_use]
    pub fn from_knob(s: &str) -> Option<DelayMode> {
        match s {
            "estimate" => Some(DelayMode::Estimate),
            "correlate" => Some(DelayMode::Correlate),
            "gain" => Some(DelayMode::Gain),
            _ => None,
        }
    }
}

/// The calculator of `mode`.
#[must_use]
pub fn calc(mode: DelayMode) -> &'static dyn DelayCalc {
    match mode {
        DelayMode::Estimate => &fit::Estimate,
        DelayMode::Correlate => &nldm::Correlate,
        DelayMode::Gain => &gain::Gain,
    }
}

/// How an arc is evaluated. `Lib` indexes an arc of a [`PackedLib`]; `Line` is the
/// logical-effort line `d = p + g*h` of a test source or of a logical-effort model (#117).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ArcModel {
    /// The arc at this position of [`PackedLib::arcs`].
    Lib(u32),
    /// A line in gain: parasitic delay and delay per unit of gain, in ps.
    Line {
        /// Parasitic delay in ps.
        p_ps: f64,
        /// Delay per unit of gain in ps.
        g_ps: f64,
    },
}

/// The output edges that input edge `in_rf` causes through an arc of unateness `sense`: the same
/// edge for a positive-unate arc, the opposite edge for a negative-unate arc and both edges for
/// a non-unate arc.
#[must_use]
pub fn out_edges(sense: Sense, in_rf: Rf) -> &'static [Rf] {
    match (sense, in_rf) {
        (Sense::Positive, Rf::Rise) | (Sense::Negative, Rf::Fall) => &[Rf::Rise],
        (Sense::Positive, Rf::Fall) | (Sense::Negative, Rf::Rise) => &[Rf::Fall],
        (Sense::Non, _) => &[Rf::Rise, Rf::Fall],
    }
}

/// Merges two evaluations that reach the same pin and edge: the arcs between the same two pins
/// with different `when` conditions, which all apply without case analysis (#127), and the arcs
/// that meet at one pin. Late takes the larger delay and slew, early the smaller. The merge
/// is exact and does not depend on the order.
#[must_use]
pub fn merge(el: El, a: ArcOut, b: ArcOut) -> ArcOut {
    debug_assert!(
        [a.delay, a.slew, b.delay, b.slew]
            .iter()
            .all(|v| v.is_finite()),
        "merge of a result that is not finite: {a:?} {b:?}"
    );
    let pick = |x: f64, y: f64| match el {
        El::Late => x.max(y),
        El::Early => x.min(y),
    };
    ArcOut {
        delay: pick(a.delay, b.delay),
        slew: pick(a.slew, b.slew),
        clamped: a.clamped || b.clamped,
        gain_clamped: a.gain_clamped || b.gain_clamped,
    }
}

/// The `TIM0303` note for `count` estimate-mode queries that lay outside the fit range, or
/// `None` for 0. The count is the number of [`ArcOut::clamped`] results.
#[must_use]
pub fn out_of_range_note(count: u64) -> Option<Diagnostic> {
    (count > 0).then(|| {
        Diagnostic::new(
            OUT_OF_FIT_RANGE,
            format!(
                "{count} delay queries lay outside the fit range of their arc: the gain was \
                 clamped and the slew clipped to the range"
            ),
        )
    })
}

/// The `TIM0309` note for `count` clock-to-output estimate queries at the slew 0 of an ideal
/// clock pin that lay below the slew range of their arc, or `None` for 0.
#[must_use]
pub fn ideal_clock_note(count: u64) -> Option<Diagnostic> {
    (count > 0).then(|| {
        Diagnostic::new(
            IDEAL_CLOCK_SLEW,
            format!(
                "{count} clock-to-output delay queries read the slew 0 of an ideal clock pin, \
                 below the fit range of their arc: the slew was clipped to the range"
            ),
        )
    })
}

#[cfg(test)]
pub(crate) mod testlib {
    //! Small libraries for tests.

    use std::sync::Arc;

    use sc_core::geom::Point;
    use sc_core::id::{FootprintId, LibCellId};
    use sc_db::library::{
        ArcKind, DelayKind, Fit, FittedDelay, Footprint, Library, Master, MasterClass, MasterPin,
        Nldm, PinDirection, PinThresholds, PinUse, Sense, SlewFit, Symmetry, Table, TableVar,
        Thresholds, TimingArc,
    };
    use sc_db::{LibSet, LoadedLib};

    /// An input or output pin. `rise` and `fall` are the edge caps.
    pub(crate) fn pin(
        name: &str,
        dir: PinDirection,
        cap: f64,
        rise: Option<f64>,
        fall: Option<f64>,
    ) -> MasterPin {
        MasterPin {
            name: name.to_owned(),
            direction: dir,
            use_: PinUse::Signal,
            cap_ff: cap,
            rise_cap_ff: rise,
            fall_cap_ff: fall,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: None,
            three_state: None,
            shapes: vec![],
            thresholds: PinThresholds::default(),
            pad: None,
            antenna: sc_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: sc_db::library::RelatedPins::default(),
            power_down: None,
            low_power: sc_db::library::PinLowPower::default(),
            pulse: sc_db::library::PinPulse::default(),
        }
    }

    /// The pins `A` (input, `cap` fF) and `Y` (output).
    pub(crate) fn a_y(cap: f64) -> Vec<MasterPin> {
        vec![
            pin("A", PinDirection::Input, cap, None, None),
            pin("Y", PinDirection::Output, 0.0, None, None),
        ]
    }

    /// A table with the given axes, row-major values.
    pub(crate) fn table(v1: TableVar, a1: &[f64], v2: TableVar, a2: &[f64], vals: &[f64]) -> Table {
        Table {
            var_1: Some(v1),
            index_1: a1.to_vec(),
            var_2: Some(v2),
            index_2: a2.to_vec(),
            values: vals.to_vec(),
        }
    }

    /// A constant table.
    pub(crate) fn constant(v: f64) -> Table {
        Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![v],
        }
    }

    /// Both delay and both transition tables from one pair of tables.
    pub(crate) fn nldm(delay: Table, slew: Table) -> Nldm {
        Nldm {
            cell_rise: Some(delay.clone()),
            cell_fall: Some(delay),
            rise_transition: Some(slew.clone()),
            fall_transition: Some(slew),
            ..Nldm::default()
        }
    }

    /// A fit sampled on slews 20 to 500 ps and gains `lo` to `hi`.
    pub(crate) fn fit(a: f64, b: f64, c: f64, lo: f64, hi: f64) -> Fit {
        Fit {
            a_ps: a,
            b_ps: b,
            c,
            e_ps: 0.0,
            rms_ps: 0.0,
            max_ps: 0.0,
            samples: 112,
            clamped: 0,
            slew_lo_ps: 20.0,
            slew_hi_ps: 500.0,
            gain_lo: lo,
            gain_hi: hi,
            log_term: false,
        }
    }

    /// The same fit for both edges, with the slew plane `f + g*h` (`k` is 0).
    pub(crate) fn fitted(f: Fit, slew_f: f64, slew_g: f64) -> Arc<FittedDelay> {
        let s = SlewFit {
            f_ps: slew_f,
            g_ps: slew_g,
            k: 0.0,
            rms_ps: 0.0,
        };
        Arc::new(FittedDelay {
            rise: Some(f.clone()),
            fall: Some(f),
            rise_slew: Some(s.clone()),
            fall_slew: Some(s),
        })
    }

    /// A combinational arc `A -> Y` (pin indices 0 and 1).
    pub(crate) fn arc(
        sense: Sense,
        when: Option<&str>,
        tables: Nldm,
        fit: Option<Arc<FittedDelay>>,
    ) -> TimingArc {
        TimingArc {
            from: 0,
            to: 1,
            kind: ArcKind::Combinational,
            sense,
            when: when.map(str::to_owned),
            tables: Arc::new(tables),
            fit,
            sdf: None,
        }
    }

    /// A cell master.
    pub(crate) fn master(name: &str, pins: Vec<MasterPin>, arcs: Vec<TimingArc>) -> Master {
        Master {
            name: name.to_owned(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: None,
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: true,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins,
            obstructions: vec![],
            seq: None,
            arcs,
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: sc_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: sc_db::library::MasterLowPower::default(),
        }
    }

    /// A library of the masters, which must be given in name order.
    pub(crate) fn library(
        name: &str,
        delay: DelayKind,
        thresholds: Thresholds,
        masters: Vec<Master>,
    ) -> Library {
        let members = (0..masters.len())
            .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
            .collect();
        Library {
            route: sc_db::library::RouteRules::default(),
            name: name.to_owned(),
            dbu_per_micron: 1000,
            manufacturing_grid: 5,
            delay,
            ref_slew: None,
            inputs: vec![],
            layers: vec![],
            sites: vec![],
            masters,
            families: vec![],
            footprints: vec![Footprint { members }],
            thresholds,
            design_rules: sc_db::library::DesignRules::default(),
            wire_loads: sc_db::library::WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
        }
    }

    /// A set of libraries.
    pub(crate) fn set(libs: Vec<Library>) -> LibSet {
        let libs = libs
            .into_iter()
            .map(|l| LoadedLib {
                path: l.name.clone(),
                digest: [0; 32],
                library: Arc::new(l),
            })
            .collect();
        LibSet::from_libraries("tt", libs).unwrap()
    }

    /// A set of libraries that skips `LibSet::from_libraries`, and so its validation: for tests
    /// of data that a validated library cannot hold.
    pub(crate) fn set_unchecked(libs: Vec<Library>) -> LibSet {
        LibSet {
            corner: "tt".to_owned(),
            libs: libs
                .into_iter()
                .map(|l| LoadedLib {
                    path: l.name.clone(),
                    digest: [0; 32],
                    library: Arc::new(l),
                })
                .collect(),
        }
    }

    /// A set of one library of Liberty cells with default thresholds.
    pub(crate) fn one(masters: Vec<Master>) -> LibSet {
        set(vec![library(
            "lib",
            DelayKind::Liberty,
            Thresholds::default(),
            masters,
        )])
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "short names in numeric tests"
)]
mod tests {
    use sc_core::id::LibCellId;
    use sc_db::library::{DelayKind, Nldm, Table, TableVar, Thresholds};

    use super::testlib::*;
    use super::*;
    use crate::codes::{INVARIANT, NO_FIT, TABLE_VAR_NOT_ALLOWED, TRANSITION_MISSING};

    const S: TableVar = TableVar::InputSlewPs;
    const L: TableVar = TableVar::LoadFf;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * b.abs().max(1.0)
    }

    #[test]
    fn checked_packing_preserves_values_and_diagnostics_and_prechecks_cancellation() {
        use crate::build::tests::{stopped, trace};
        use sc_kernel::Job;
        let libs = inv_set();
        let job = Job::default();
        assert_eq!(
            PackedLib::build(&libs),
            PackedLib::build_with_job(&libs, &job)
        );
        assert_eq!(job.progress().done, 0);
        job.cancel();
        let _trace = trace("never", 1, &job);
        let e = PackedLib::build_with_job(&libs, &job).unwrap_err();
        stopped(&e, "packed.entry", 1);
    }

    #[test]
    fn cancellation_stops_inside_one_large_table_validation() {
        use crate::build::tests::{stopped, trace};
        use sc_kernel::Job;
        let axis: Vec<_> = (1..=128).map(f64::from).collect();
        let t = table(
            TableVar::InputSlewPs,
            &axis,
            TableVar::LoadFf,
            &[1.0],
            &[2.0; 128],
        );
        let libs = one(vec![master(
            "C",
            a_y(1.0),
            vec![arc(Sense::Positive, None, nldm(t.clone(), t), None)],
        )]);
        for stage in ["packed.axis.finite", "packed.axis.order", "packed.value"] {
            let job = Job::default();
            let _trace = trace(stage, 73, &job);
            let e = PackedLib::build_with_job(&libs, &job).unwrap_err();
            stopped(&e, stage, 73);
            assert_eq!(job.progress().done, 0);
        }
    }

    #[test]
    fn checked_packing_keeps_complete_malformed_table_diagnostics() {
        use sc_kernel::Job;
        for t in [
            Table {
                var_1: None,
                var_2: None,
                index_1: vec![],
                index_2: vec![],
                values: vec![f64::NAN],
            },
            table(
                TableVar::InputSlewPs,
                &[2.0, 1.0],
                TableVar::LoadFf,
                &[1.0],
                &[1.0, 2.0],
            ),
        ] {
            let libs = set_unchecked(vec![library(
                "test",
                DelayKind::Liberty,
                Thresholds::default(),
                vec![master(
                    "C",
                    a_y(1.0),
                    vec![arc(Sense::Positive, None, nldm(t.clone(), t), None)],
                )],
            )]);
            assert_eq!(
                PackedLib::build(&libs).unwrap_err(),
                PackedLib::build_with_job(&libs, &Job::default()).unwrap_err()
            );
        }
    }

    fn id(set: &sc_db::LibSet, name: &str) -> LibCellId {
        set.cell(name).unwrap()
    }

    /// The cell `INV` with the arc of the given sense and delay/slew constants.
    fn const_arc(sense: Sense, when: Option<&str>, d: f64, s: f64) -> sc_db::library::TimingArc {
        arc(sense, when, nldm(constant(d), constant(s)), None)
    }

    /// The cell `name` with one arc `A -> Y` whose edges have the given reasons.
    fn why_cell(
        name: &str,
        rise: Option<sc_db::library::WaveAbsent>,
        fall: Option<sc_db::library::WaveAbsent>,
    ) -> sc_db::library::Master {
        let mut n = nldm(constant(1.0), constant(1.0));
        n.rise_wave_why = rise;
        n.fall_wave_why = fall;
        master(name, a_y(1.0), vec![arc(Sense::Positive, None, n, None)])
    }

    #[test]
    fn a_library_without_reasons_has_no_wave_notes() {
        let set = one(vec![why_cell("OK", None, None)]);
        let (p, _) = PackedLib::build(&set).unwrap();
        assert_eq!(p.wave_notes().len(), 0);
    }

    #[test]
    fn the_wave_notes_count_each_reason_and_name_the_first_three() {
        use sc_db::library::WaveAbsent::{CcsAxes, CcsRail, CcsReference, NoCcs};
        let set = one(vec![
            why_cell("A1", Some(NoCcs), Some(NoCcs)),
            why_cell("A2", Some(NoCcs), Some(NoCcs)),
            why_cell("A3", Some(NoCcs), None),
            why_cell("B", Some(CcsRail), None),
            why_cell("C", None, Some(CcsReference)),
            why_cell("D", Some(CcsAxes), Some(CcsAxes)),
        ]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let notes = p.wave_notes();
        let got: Vec<_> = notes
            .iter()
            .map(|d| (d.code().as_str(), d.message.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "TIM0425",
                    "5 arcs and output edges have no CCS current waveform in the library, so a fitted driver is used where \
                     the tables allow one (first: A1: A -> Y rise, A1: A -> Y fall, A2: A -> Y rise)"
                ),
                (
                    "TIM0426",
                    "1 arcs and output edges have CCS current vectors that do not reach 95 % of \
                     the swing, so a fitted driver is used where the tables allow one (first: B: A -> Y rise)"
                ),
                (
                    "TIM0427",
                    "1 arcs and output edges have CCS reference times that differ across the \
                     loads of one slew or are negative, so a fitted driver is used where the tables \
                     allow one (first: C: A -> Y fall)"
                ),
                (
                    "TIM0428",
                    "2 arcs and output edges have CCS vectors that are not on the axes of the \
                     delay tables, so a fitted driver is used where the tables allow one \
                     (first: D: A -> Y rise, D: A -> Y fall)"
                ),
            ]
        );
        assert!(
            notes
                .iter()
                .all(|d| d.severity() == sc_api::diag::Severity::Note)
        );
    }

    #[test]
    fn a_failed_fit_gives_tim0429_with_its_count_and_the_named_grid_point() {
        use sc_db::library::WaveAbsent::FitNoSolution;
        let with_axes = |name: &str, rise: Option<sc_db::library::WaveAbsent>| {
            let t = table(
                TableVar::InputSlewPs,
                &[10.0, 20.0],
                TableVar::LoadFf,
                &[1.0, 2.0, 4.0],
                &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
            );
            let mut n = nldm(t.clone(), t);
            n.rise_wave_why = rise;
            master(name, a_y(1.0), vec![arc(Sense::Positive, None, n, None)])
        };
        let set = one(vec![
            with_axes("F1", Some(FitNoSolution { slew: 1, load: 2 })),
            with_axes("F2", Some(FitNoSolution { slew: 0, load: 0 })),
            with_axes("F3", Some(FitNoSolution { slew: 0, load: 1 })),
            with_axes("F4", Some(FitNoSolution { slew: 1, load: 0 })),
            with_axes("OK", None),
        ]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let notes = p.wave_notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "TIM0429");
        assert_eq!(
            notes[0].message,
            "4 arcs and output edges have a fitted driver with no solution at a grid point, so \
             the effective capacitance model is used (first: \
             F1: A -> Y rise at input slew 20 ps and load 4 fF, \
             F2: A -> Y rise at input slew 10 ps and load 1 fF, \
             F3: A -> Y rise at input slew 10 ps and load 2 fF)"
        );
    }

    #[test]
    fn positive_unate_keeps_the_edge() {
        assert_eq!(out_edges(Sense::Positive, Rf::Rise), [Rf::Rise]);
        assert_eq!(out_edges(Sense::Positive, Rf::Fall), [Rf::Fall]);
    }

    #[test]
    fn negative_unate_maps_rise_to_fall() {
        assert_eq!(out_edges(Sense::Negative, Rf::Rise), [Rf::Fall]);
        assert_eq!(out_edges(Sense::Negative, Rf::Fall), [Rf::Rise]);
    }

    #[test]
    fn non_unate_gives_both_edges() {
        assert_eq!(out_edges(Sense::Non, Rf::Rise), [Rf::Rise, Rf::Fall]);
        assert_eq!(out_edges(Sense::Non, Rf::Fall), [Rf::Rise, Rf::Fall]);
    }

    #[test]
    fn when_arcs_late_max_early_min() {
        // Two arcs between A and Y that differ only in their condition.
        let m = master(
            "XOR",
            a_y(1.0),
            vec![
                const_arc(Sense::Non, Some("B"), 10.0, 5.0),
                const_arc(Sense::Non, Some("!B"), 14.0, 3.0),
            ],
        );
        let set = one(vec![m]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let arcs = p.arcs_of(id(&set, "XOR"));
        assert_eq!(arcs.len(), 2);
        assert!(arcs.iter().all(|a| a.when));
        let c = calc(DelayMode::Correlate);
        let outs: Vec<ArcOut> = arcs
            .iter()
            .map(|a| c.arc(&p, a, 30.0, 4.0, Rf::Rise).unwrap())
            .collect();
        let late = merge(El::Late, outs[0], outs[1]);
        let early = merge(El::Early, outs[0], outs[1]);
        assert_eq!((late.delay, late.slew), (14.0, 5.0));
        assert_eq!((early.delay, early.slew), (10.0, 3.0));
        // The merge does not depend on the order.
        assert_eq!(merge(El::Late, outs[1], outs[0]), late);
    }

    fn inv_set() -> sc_db::LibSet {
        // Gain 0.5 to 4.25, slew 20 to 500. d = 10 + 3h + 0.2s, slew = 7 + 2h. C_in = 2 fF.
        let f = fit(10.0, 3.0, 0.2, 0.5, 4.25);
        let m = master(
            "INV",
            a_y(2.0),
            vec![arc(
                Sense::Negative,
                None,
                nldm(constant(1.0), constant(1.0)),
                Some(fitted(f, 7.0, 2.0)),
            )],
        );
        one(vec![m])
    }

    #[test]
    fn estimate_clamps_gain_and_slew_to_fit_range() {
        let set = inv_set();
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "INV"))[0];
        let e = calc(DelayMode::Estimate);
        // In range: load 4 fF over 2 fF is gain 2. d = 10 + 6 + 20 = 36, slew = 7 + 4 = 11.
        let r = e.arc(&p, a, 100.0, 4.0, Rf::Rise).unwrap();
        assert!(
            near(r.delay, 36.0) && near(r.slew, 11.0) && !r.clamped,
            "{r:?}"
        );
        // Gain 50 is clamped to 4.25: d = 10 + 12.75 + 20 = 42.75, slew = 7 + 8.5 = 15.5.
        let r = e.arc(&p, a, 100.0, 100.0, Rf::Fall).unwrap();
        assert!(
            near(r.delay, 42.75) && near(r.slew, 15.5) && r.clamped,
            "{r:?}"
        );
        // Gain below the range is clamped to 0.5: d = 10 + 1.5 + 20 = 31.5, slew = 8.
        let r = e.arc(&p, a, 100.0, 0.0, Rf::Rise).unwrap();
        assert!(
            near(r.delay, 31.5) && near(r.slew, 8.0) && r.clamped,
            "{r:?}"
        );
        // The slew is clipped to 500: d = 10 + 6 + 100 = 116.
        let r = e.arc(&p, a, 1e6, 4.0, Rf::Rise).unwrap();
        assert!(near(r.delay, 116.0) && r.clamped, "{r:?}");
    }

    #[test]
    fn estimate_uses_fit_and_counts_out_of_range_tim0303() {
        let set = inv_set();
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "INV"))[0];
        let e = calc(DelayMode::Estimate);
        // Five queries: gain too high, slew too low, slew too high, and two in range.
        let queries = [
            (100.0, 100.0),
            (5.0, 4.0),
            (900.0, 4.0),
            (50.0, 2.0),
            (500.0, 8.5),
        ];
        let n: u64 = queries
            .iter()
            .map(|(s, l)| u64::from(e.arc(&p, a, *s, *l, Rf::Rise).unwrap().clamped))
            .sum();
        assert_eq!(n, 3);
        let note = out_of_range_note(n).unwrap();
        assert_eq!(note.code().as_str(), "TIM0303");
        assert!(
            note.message.starts_with("3 delay queries"),
            "{}",
            note.message
        );
        assert!(out_of_range_note(0).is_none());
        // The estimate follows the fit, not the (constant) table of the arc.
        let r = e.arc(&p, a, 50.0, 2.0, Rf::Rise).unwrap();
        assert!(near(r.delay, 10.0 + 3.0 + 10.0), "{r:?}");
        assert!(near(
            calc(DelayMode::Correlate)
                .arc(&p, a, 50.0, 2.0, Rf::Rise)
                .unwrap()
                .delay,
            1.0
        ));
    }

    #[test]
    fn synthetic_fit_is_not_clamped() {
        let mut f = fit(7.0, 0.0, 0.0, 0.0, 0.0);
        f.samples = 0;
        f.slew_lo_ps = 0.0;
        f.slew_hi_ps = 0.0;
        let m = master(
            "SYN",
            a_y(1.0),
            vec![arc(
                Sense::Non,
                None,
                nldm(constant(1.0), constant(1.0)),
                Some(fitted(f, 0.0, 0.0)),
            )],
        );
        let set = one(vec![m]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "SYN"))[0];
        let r = calc(DelayMode::Estimate)
            .arc(&p, a, 1e6, 1e6, Rf::Rise)
            .unwrap();
        assert_eq!((r.delay, r.slew, r.clamped), (7.0, 0.0, false));
        assert!(p.estimate_fallback_note().is_none());
    }

    /// The plane 5 + s + 2l on slews [10, 30] and loads [1, 4], with a constant transition.
    fn plane_nldm() -> Nldm {
        let d = table(S, &[10.0, 30.0], L, &[1.0, 4.0], &[17.0, 23.0, 37.0, 43.0]);
        nldm(d, constant(9.0))
    }

    #[test]
    fn arcs_without_a_fit_read_their_tables_tim0302() {
        let good = master(
            "GOOD",
            a_y(2.0),
            vec![arc(
                Sense::Positive,
                None,
                plane_nldm(),
                Some(fitted(fit(1.0, 1.0, 0.0, 0.5, 4.0), 1.0, 1.0)),
            )],
        );
        let nofit = master(
            "NOFIT",
            a_y(2.0),
            vec![arc(Sense::Positive, None, plane_nldm(), None)],
        );
        // A fit on a pin without capacitance cannot scale the load: the arc reads its tables.
        let nocap = master(
            "ZEROCAP",
            a_y(0.0),
            vec![arc(
                Sense::Positive,
                None,
                plane_nldm(),
                Some(fitted(fit(1.0, 1.0, 0.0, 0.5, 4.0), 1.0, 1.0)),
            )],
        );
        let set = one(vec![good, nofit, nocap]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let note = p.estimate_fallback_note().unwrap();
        assert_eq!(note.code(), &NO_FIT);
        assert_eq!(
            note.message,
            "2 arcs have a delay table but no delay fit, so estimate mode reads their tables \
             (first: NOFIT: A -> Y, ZEROCAP: A -> Y)"
        );
        let est = calc(DelayMode::Estimate);
        let cor = calc(DelayMode::Correlate);
        for name in ["NOFIT", "ZEROCAP"] {
            let a = &p.arcs_of(id(&set, name))[0];
            assert!(a.fit.is_none(), "{name}");
            let e = est.arc(&p, a, 20.0, 2.0, Rf::Rise).unwrap();
            let c = cor.arc(&p, a, 20.0, 2.0, Rf::Rise).unwrap();
            // 5 + 20 + 4, not clamped, equal to the correlate mode.
            assert_eq!((e.delay.to_bits(), e.clamped), (c.delay.to_bits(), false));
            assert!(near(e.delay, 29.0) && near(e.slew, 9.0), "{e:?}");
            // Outside the table it extrapolates and does not clamp.
            let far = est.arc(&p, a, 100.0, 10.0, Rf::Fall).unwrap();
            assert!(near(far.delay, 125.0) && !far.clamped, "{far:?}");
            assert!(p.line_at_slew(a, Rf::Rise, 20.0).is_none());
        }
        // The arc with a fit follows the fit.
        let g = &p.arcs_of(id(&set, "GOOD"))[0];
        let r = est.arc(&p, g, 100.0, 4.0, Rf::Rise).unwrap();
        assert!(near(r.delay, 1.0 + 2.0 + 0.0) && near(r.slew, 3.0), "{r:?}");
    }

    #[test]
    fn fit_without_slew_line_reads_the_transition_table_at_the_load() {
        let mut fd = (*fitted(fit(10.0, 3.0, 0.0, 0.5, 4.25), 0.0, 0.0)).clone();
        fd.rise_slew = None;
        let slew = table(S, &[10.0, 30.0], L, &[1.0, 4.0], &[2.0, 5.0, 4.0, 7.0]);
        let m = master(
            "NS",
            a_y(2.0),
            vec![arc(
                Sense::Positive,
                None,
                nldm(constant(1.0), slew),
                Some(std::sync::Arc::new(fd)),
            )],
        );
        let set = one(vec![m]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "NS"))[0];
        let e = calc(DelayMode::Estimate);
        // Slew 0.1 * s + l at slew 20 and load 2: 4. The delay still follows the fit.
        let r = e.arc(&p, a, 20.0, 2.0, Rf::Rise).unwrap();
        assert!(near(r.slew, 4.0) && near(r.delay, 10.0 + 3.0), "{r:?}");
        // The table is read at the evaluated load, not at the clamped gain: load 100.
        let r = e.arc(&p, a, 20.0, 100.0, Rf::Rise).unwrap();
        assert!(near(r.slew, 102.0) && r.clamped, "{r:?}");
        // The falling edge keeps its slew plane (0 + 0 * h).
        let r = e.arc(&p, a, 20.0, 2.0, Rf::Fall).unwrap();
        assert!(near(r.slew, 0.0), "{r:?}");
    }

    #[test]
    fn one_edge_fit_gives_no_value_for_the_other_edge() {
        // A clear arc: a fall delay table, both transition tables, and a fit for the fall edge
        // only. The rise transition table is present but the arc has no rise delay.
        let mut fd = (*fitted(fit(10.0, 3.0, 0.0, 0.5, 4.25), 1.0, 1.0)).clone();
        fd.rise = None;
        fd.rise_slew = None;
        let slew = table(S, &[10.0, 30.0], L, &[1.0, 4.0], &[2.0, 5.0, 4.0, 7.0]);
        let mut n = nldm(constant(1.0), slew);
        n.cell_rise = None;
        let m = master(
            "ONE",
            a_y(2.0),
            vec![arc(Sense::Positive, None, n, Some(std::sync::Arc::new(fd)))],
        );
        let set = one(vec![m]);
        let (p, notes) = PackedLib::build(&set).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert!(p.estimate_fallback_note().is_none());
        let a = &p.arcs_of(id(&set, "ONE"))[0];
        assert!(p.fit_of(a).is_some());
        for mode in [DelayMode::Estimate, DelayMode::Correlate] {
            assert!(
                calc(mode).arc(&p, a, 20.0, 2.0, Rf::Rise).is_none(),
                "{mode:?}"
            );
            assert!(
                calc(mode).arc(&p, a, 20.0, 2.0, Rf::Fall).is_some(),
                "{mode:?}"
            );
        }
        assert!(p.line_at_slew(a, Rf::Rise, 20.0).is_none());
        assert!(p.line_at_slew(a, Rf::Fall, 20.0).is_some());
    }

    #[test]
    fn unit_library_uses_delay_ps() {
        let mut f = fit(7.5, 0.0, 0.0, 0.0, 0.0);
        f.samples = 0;
        let arcs = vec![arc(
            Sense::Non,
            None,
            Nldm::default(),
            Some(fitted(f, 0.0, 0.0)),
        )];
        let m = master("U", a_y(1.0), arcs);
        let set = set(vec![library(
            "bookshelf",
            DelayKind::Unit { delay_ps: 7.5 },
            Thresholds::default(),
            vec![m],
        )]);
        let (p, notes) = PackedLib::build(&set).unwrap();
        assert_eq!(notes.len(), 0, "{notes:?}");
        let a = &p.arcs_of(id(&set, "U"))[0];
        for mode in [DelayMode::Estimate, DelayMode::Correlate] {
            for (s, l) in [(0.0, 0.0), (80.0, 12.0), (1e5, 1e5)] {
                let r = calc(mode).arc(&p, a, s, l, Rf::Fall).unwrap();
                assert_eq!((r.delay, r.slew, r.clamped), (7.5, 0.0, false), "{mode:?}");
            }
        }
        assert!(p.estimate_fallback_note().is_none());
    }

    #[test]
    fn non_unate_arc_with_only_cell_fall_has_no_rising_model() {
        // Review focus 3: a non-unate arc whose library gives cell_fall only.
        let n = Nldm {
            cell_fall: Some(table(
                S,
                &[10.0, 30.0],
                L,
                &[1.0, 4.0],
                &[17.0, 23.0, 37.0, 43.0],
            )),
            fall_transition: Some(constant(9.0)),
            ..Nldm::default()
        };
        let set = one(vec![master(
            "HALF",
            a_y(1.0),
            vec![arc(Sense::Non, None, n, None)],
        )]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "HALF"))[0];
        assert!(!a.has_delay(Rf::Rise) && a.has_delay(Rf::Fall));
        // A non-unate arc reaches both output edges; only the falling one has a model.
        for mode in [DelayMode::Estimate, DelayMode::Correlate] {
            let c = calc(mode);
            let got: Vec<Option<f64>> = out_edges(a.sense, Rf::Rise)
                .iter()
                .map(|out| c.arc(&p, a, 20.0, 2.0, *out).map(|r| r.delay))
                .collect();
            assert_eq!(got.len(), 2);
            assert_eq!(got[0], None, "{mode:?}");
            assert!(near(got[1].unwrap(), 29.0), "{mode:?}");
            // No constraint table either.
            assert_eq!(c.check(&p, a, 10.0, 10.0, Rf::Rise), None);
        }
    }

    #[test]
    fn delay_without_transition_is_tim0305() {
        let rise = Nldm {
            cell_rise: Some(constant(1.0)),
            ..Nldm::default()
        };
        let fall = Nldm {
            cell_fall: Some(constant(1.0)),
            rise_transition: Some(constant(1.0)),
            ..Nldm::default()
        };
        for (n, want) in [
            (rise, "has a cell_rise table but no rise_transition table"),
            (fall, "has a cell_fall table but no fall_transition table"),
        ] {
            let set = one(vec![master(
                "NOTRANS",
                a_y(1.0),
                vec![arc(Sense::Non, None, n, None)],
            )]);
            let e = PackedLib::build(&set).unwrap_err();
            assert_eq!(e.code(), &TRANSITION_MISSING);
            assert_eq!(
                e.message,
                format!("arc A -> Y of cell NOTRANS {want}"),
                "{}",
                e.message
            );
        }
        // A transition table alone is allowed.
        let only = Nldm {
            rise_transition: Some(constant(1.0)),
            ..Nldm::default()
        };
        let set = one(vec![master(
            "T",
            a_y(1.0),
            vec![arc(Sense::Non, None, only, None)],
        )]);
        assert!(PackedLib::build(&set).is_ok());
    }

    #[test]
    fn table_variable_not_allowed_is_tim0306() {
        let rel = TableVar::RelatedSlewPs;
        let con = TableVar::ConstrainedSlewPs;
        // A delay table on the related-pin transition.
        let bad_delay = table(rel, &[10.0, 20.0], L, &[1.0], &[1.0, 2.0]);
        let set = one(vec![master(
            "D",
            a_y(1.0),
            vec![arc(Sense::Non, None, nldm(bad_delay, constant(1.0)), None)],
        )]);
        let e = PackedLib::build(&set).unwrap_err();
        assert_eq!(e.code(), &TABLE_VAR_NOT_ALLOWED);
        assert!(
            e.message.starts_with("table cell_rise of arc A -> Y of cell D uses the variable related_pin_transition, which a delay or transition table does not allow"),
            "{}",
            e.message
        );
        // A transition table on the constrained-pin transition.
        let bad_slew = table(S, &[10.0, 20.0], con, &[1.0], &[1.0, 2.0]);
        let set = one(vec![master(
            "T",
            a_y(1.0),
            vec![arc(Sense::Non, None, nldm(constant(1.0), bad_slew), None)],
        )]);
        let e = PackedLib::build(&set).unwrap_err();
        assert!(
            e.message.contains("table rise_transition")
                && e.message.contains("constrained_pin_transition"),
            "{}",
            e.message
        );
        // A constraint table on the load.
        let bad_con = Nldm {
            fall_constraint: Some(table(con, &[10.0, 20.0], L, &[1.0], &[1.0, 2.0])),
            ..Nldm::default()
        };
        let set = one(vec![master(
            "C",
            a_y(1.0),
            vec![arc(Sense::Non, None, bad_con, None)],
        )]);
        let e = PackedLib::build(&set).unwrap_err();
        assert_eq!(e.code(), &TABLE_VAR_NOT_ALLOWED);
        assert!(
            e.message.contains("table fall_constraint")
                && e.message.contains("total_output_net_capacitance")
                && e.message.contains("a constraint table does not allow")
                && e.message.contains("p67"),
            "{}",
            e.message
        );
    }

    /// The error for a cell whose `cell_rise` is `t`, on a set that skips validation.
    fn shape_error(t: Table) -> sc_api::diag::Diagnostic {
        let m = master(
            "SH",
            a_y(1.0),
            vec![arc(Sense::Non, None, nldm(t, constant(1.0)), None)],
        );
        let set = set_unchecked(vec![library(
            "lib",
            DelayKind::Liberty,
            Thresholds::default(),
            vec![m],
        )]);
        PackedLib::build(&set).unwrap_err()
    }

    #[test]
    fn shape_guard_reports_every_violation_as_tim0001() {
        let ok = || table(S, &[10.0, 20.0], L, &[1.0, 2.0], &[1.0, 2.0, 3.0, 4.0]);
        let cases: Vec<(Table, &str)> = vec![
            (
                Table {
                    index_1: vec![10.0, 10.0],
                    ..ok()
                },
                "has a index_1 that is not strictly increasing",
            ),
            (
                Table {
                    index_2: vec![2.0, 1.0],
                    ..ok()
                },
                "has a index_2 that is not strictly increasing",
            ),
            (
                Table {
                    index_1: vec![10.0, f64::INFINITY],
                    ..ok()
                },
                "has a index_1 point that is not finite",
            ),
            (
                Table {
                    index_2: vec![f64::NAN, 2.0],
                    ..ok()
                },
                "has a index_2 point that is not finite",
            ),
            (
                Table {
                    values: vec![1.0, 2.0, f64::NAN, 4.0],
                    ..ok()
                },
                "has a value that is not finite",
            ),
            (
                Table {
                    var_2: None,
                    ..ok()
                },
                "has a var_2 that disagrees with its index_2",
            ),
            (
                Table {
                    index_2: vec![],
                    values: vec![1.0, 2.0],
                    ..ok()
                },
                "has a var_2 that disagrees with its index_2",
            ),
            (
                Table {
                    var_1: None,
                    ..ok()
                },
                "has a var_1 that disagrees with its index_1",
            ),
            (
                Table {
                    values: vec![1.0, 2.0, 3.0],
                    ..ok()
                },
                "has a value count that disagrees with its axes",
            ),
            (
                Table {
                    values: vec![1.0, 2.0],
                    ..constant(1.0)
                },
                "has a value count that disagrees with its axes",
            ),
        ];
        for (t, want) in cases {
            let e = shape_error(t.clone());
            assert_eq!(e.code(), &INVARIANT, "{t:?}");
            assert_eq!(
                e.message,
                format!("table cell_rise of arc A -> Y of cell SH {want}"),
                "{t:?}"
            );
        }
    }

    #[test]
    fn negative_extrapolation_is_not_clamped_and_is_counted() {
        // Delay 1 at slew 10 and 2 at slew 20: at slew -100 the line gives -10.
        let d = table(S, &[10.0, 20.0], L, &[1.0, 2.0], &[1.0, 1.0, 2.0, 2.0]);
        let set = one(vec![master(
            "NEG",
            a_y(1.0),
            vec![arc(Sense::Non, None, nldm(d, constant(3.0)), None)],
        )]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "NEG"))[0];
        let before = negative_results();
        let r = calc(DelayMode::Correlate)
            .arc(&p, a, -100.0, 1.5, Rf::Rise)
            .unwrap();
        assert!(near(r.delay, -10.0), "{r:?}");
        if cfg!(debug_assertions) {
            assert!(negative_results() > before);
        }
    }

    #[test]
    fn a_negative_extrapolated_slew_is_zero_and_the_delay_is_not_clamped() {
        // Slew 10 at input slew 10 and 20 at 20: at input slew -100 the line gives -100 ps,
        // which no edge has; the delay line goes on below 0.
        let d = table(S, &[10.0, 20.0], L, &[1.0, 2.0], &[1.0, 1.0, 2.0, 2.0]);
        let s = table(S, &[10.0, 20.0], L, &[1.0, 2.0], &[10.0, 10.0, 20.0, 20.0]);
        let set = one(vec![master(
            "NEGS",
            a_y(1.0),
            vec![arc(Sense::Non, None, nldm(d, s), None)],
        )]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "NEGS"))[0];
        let before = negative_results();
        let r = calc(DelayMode::Correlate)
            .arc(&p, a, -100.0, 1.5, Rf::Rise)
            .unwrap();
        assert!(near(r.delay, -10.0), "{r:?}");
        assert_eq!(r.slew.to_bits(), 0.0f64.to_bits(), "{r:?}");
        if cfg!(debug_assertions) {
            assert!(negative_results() > before);
        }
        // Inside the table the slew is the table value.
        let r = calc(DelayMode::Correlate)
            .arc(&p, a, 15.0, 1.5, Rf::Rise)
            .unwrap();
        assert!(near(r.slew, 15.0), "{r:?}");
        // Estimate mode reads the same tables where the arc has no fit.
        let r = calc(DelayMode::Estimate)
            .arc(&p, a, -100.0, 1.5, Rf::Rise)
            .unwrap();
        assert_eq!(r.slew.to_bits(), 0.0f64.to_bits(), "{r:?}");
    }

    #[test]
    fn merge_refuses_a_result_that_is_not_finite() {
        if !cfg!(debug_assertions) {
            return;
        }
        let bad = ArcOut {
            delay: f64::NAN,
            slew: 1.0,
            clamped: false,
            gain_clamped: false,
        };
        let ok = ArcOut {
            delay: 1.0,
            slew: 1.0,
            clamped: false,
            gain_clamped: false,
        };
        let r = std::panic::catch_unwind(|| merge(El::Late, bad, ok));
        assert!(r.is_err());
    }

    #[test]
    fn edge_cap_falls_back_to_plain_cap() {
        let pins = vec![
            pin(
                "A",
                sc_db::library::PinDirection::Input,
                2.0,
                None,
                Some(3.0),
            ),
            pin(
                "B",
                sc_db::library::PinDirection::Input,
                2.5,
                Some(1.5),
                None,
            ),
            pin("Y", sc_db::library::PinDirection::Output, 0.0, None, None),
        ];
        let set = one(vec![master("C", pins, vec![])]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let c = id(&set, "C");
        assert_eq!(p.pin_cap_ff(c, 0, Rf::Rise), 2.0);
        assert_eq!(p.pin_cap_ff(c, 0, Rf::Fall), 3.0);
        assert_eq!(p.pin_cap_ff(c, 1, Rf::Rise), 1.5);
        assert_eq!(p.pin_cap_ff(c, 1, Rf::Fall), 2.5);
        assert_eq!(p.pin_cap_ff(c, 2, Rf::Rise), 0.0);
        // The load of a driver follows the edge at the sinks, summed in sink order.
        let sinks = [(c, 0), (c, 1)];
        assert_eq!(load::pin_load_ff(&p, sinks, Rf::Rise), 3.5);
        assert_eq!(load::pin_load_ff(&p, sinks, Rf::Fall), 5.5);
    }

    #[test]
    fn resize_changes_delay_and_driver_load() {
        // The same logical-effort line per unit of gain; the bigger cell has 4x the input cap.
        let mk = |name: &str, cap: f64| {
            master(
                name,
                a_y(cap),
                vec![arc(
                    Sense::Negative,
                    None,
                    nldm(constant(1.0), constant(1.0)),
                    Some(fitted(fit(10.0, 6.0, 0.0, 0.5, 16.0), 5.0, 1.0)),
                )],
            )
        };
        let set = one(vec![mk("INV_1", 1.0), mk("INV_4", 4.0)]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let (i1, i4) = (id(&set, "INV_1"), id(&set, "INV_4"));
        let e = calc(DelayMode::Estimate);
        // Both drive 8 fF: gain 8 for INV_1 (d = 58), gain 2 for INV_4 (d = 22).
        let d1 = e.arc(&p, &p.arcs_of(i1)[0], 50.0, 8.0, Rf::Rise).unwrap();
        let d4 = e.arc(&p, &p.arcs_of(i4)[0], 50.0, 8.0, Rf::Rise).unwrap();
        assert!(
            near(d1.delay, 58.0) && near(d4.delay, 22.0),
            "{d1:?} {d4:?}"
        );
        assert!(near(d1.slew, 13.0) && near(d4.slew, 7.0), "{d1:?} {d4:?}");
        // The cell in front of it sees the input cap of the cell it drives: 1 or 4 fF.
        assert_eq!(load::pin_load_ff(&p, [(i1, 0)], Rf::Rise), 1.0);
        assert_eq!(load::pin_load_ff(&p, [(i4, 0)], Rf::Rise), 4.0);
        // The sizing line reduces the plane to p + g*h at a fixed slew.
        let line = p.line_at_slew(&p.arcs_of(i4)[0], Rf::Rise, 100.0).unwrap();
        assert!(near(line.p_ps, 10.0) && near(line.g_ps, 6.0), "{line:?}");
    }

    #[test]
    fn line_at_slew_is_none_without_a_fit() {
        let m = master("N", a_y(1.0), vec![const_arc(Sense::Non, None, 1.0, 1.0)]);
        let set = one(vec![m]);
        let (p, _) = PackedLib::build(&set).unwrap();
        assert!(
            p.line_at_slew(&p.arcs_of(id(&set, "N"))[0], Rf::Rise, 10.0)
                .is_none()
        );
    }

    #[test]
    fn mixed_libraries_use_own_fits() {
        // Two Vt variants of one function in one set: each arc reads its own library's fit and
        // its own thresholds.
        let mk = |name: &str, a: f64| {
            master(
                name,
                a_y(2.0),
                vec![arc(
                    Sense::Negative,
                    None,
                    nldm(constant(1.0), constant(1.0)),
                    Some(fitted(fit(a, 3.0, 0.0, 0.5, 4.0), 5.0, 1.0)),
                )],
            )
        };
        let hvt = Thresholds {
            slew_lower_rise_pct: 10.0,
            slew_upper_rise_pct: 90.0,
            ..Thresholds::default()
        };
        let set = set(vec![
            library(
                "svt",
                DelayKind::Liberty,
                Thresholds::default(),
                vec![mk("INV_SVT", 10.0)],
            ),
            library("hvt", DelayKind::Liberty, hvt, vec![mk("INV_HVT", 25.0)]),
        ]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let (s, h) = (id(&set, "INV_SVT"), id(&set, "INV_HVT"));
        assert_eq!((s.raw(), h.raw()), (0, 1));
        let e = calc(DelayMode::Estimate);
        let ds = e
            .arc(&p, &p.arcs_of(s)[0], 50.0, 2.0, Rf::Rise)
            .unwrap()
            .delay;
        let dh = e
            .arc(&p, &p.arcs_of(h)[0], 50.0, 2.0, Rf::Rise)
            .unwrap()
            .delay;
        assert!(near(ds, 13.0) && near(dh, 28.0), "{ds} {dh}");
        assert_eq!(p.fits.len(), 2);
        let (ts, th) = (p.pins_of(s)[0].thresholds, p.pins_of(h)[0].thresholds);
        assert_eq!(ts.slew_lower, [20.0, 20.0]);
        assert_eq!(th.slew_lower, [10.0, 20.0]);
        assert_eq!(th.slew_upper, [90.0, 80.0]);
        assert_eq!(th.output, [50.0, 50.0]);
        assert_eq!(th.derate, 1.0);
    }

    #[test]
    fn pin_thresholds_override_the_library() {
        let mut pins = a_y(1.0);
        pins[0].thresholds.input_fall_pct = Some(40.0);
        pins[0].thresholds.slew_upper_rise_pct = Some(95.0);
        let set = one(vec![master("T", pins, vec![])]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let t = p.pins_of(id(&set, "T"))[0].thresholds;
        assert_eq!(t.input, [50.0, 40.0]);
        assert_eq!(t.slew_upper, [95.0, 80.0]);
        assert_eq!(p.pins_of(id(&set, "T"))[1].thresholds.input, [50.0, 50.0]);
    }

    /// The output thresholds and the derate of a pin (those of its Liberty file when it differs
    /// from the library) override the library values; a pin that sets none takes the library's.
    #[test]
    fn pin_output_thresholds_and_derate_override_the_library() {
        let mut pins = a_y(1.0);
        pins[0].thresholds.output_rise_pct = Some(40.0);
        pins[0].thresholds.output_fall_pct = Some(60.0);
        pins[0].thresholds.slew_derate = Some(0.5);
        let set = one(vec![master("T", pins, vec![])]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let t = p.pins_of(id(&set, "T"))[0].thresholds;
        assert_eq!(t.output, [40.0, 60.0]);
        assert_eq!(t.derate, 0.5);
        let u = p.pins_of(id(&set, "T"))[1].thresholds;
        assert_eq!(u.output, [50.0, 50.0]);
        assert_eq!(u.derate, 1.0);
    }

    #[test]
    fn arcs_keep_sclib_order_and_shared_tables_share_data() {
        let shared = std::sync::Arc::new(nldm(
            table(S, &[10.0, 20.0], L, &[1.0, 2.0], &[1.0, 2.0, 3.0, 4.0]),
            constant(1.0),
        ));
        let mut a0 = arc(Sense::Positive, None, Nldm::default(), None);
        a0.tables = std::sync::Arc::clone(&shared);
        let mut a1 = const_arc(Sense::Negative, None, 9.0, 1.0);
        a1.kind = sc_db::library::ArcKind::RisingEdge;
        let mut a2 = a0.clone();
        a2.kind = sc_db::library::ArcKind::HoldRising;
        let set = one(vec![master("S", a_y(1.0), vec![a0, a1, a2])]);
        let (p, _) = PackedLib::build(&set).unwrap();
        assert_eq!(
            PackedLib::build(&set),
            PackedLib::build_with_job(&set, &sc_kernel::Job::default())
        );
        let arcs = p.arcs_of(id(&set, "S"));
        let kinds: Vec<_> = arcs.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            [
                sc_db::library::ArcKind::Combinational,
                sc_db::library::ArcKind::RisingEdge,
                sc_db::library::ArcKind::HoldRising
            ]
        );
        // Arcs 0 and 2 share one packed copy of the tables.
        assert_eq!(arcs[0].delay, arcs[2].delay);
        // The shared record: two 2 x 2 tables (axes and values, 8 floats each) and two constant
        // transitions. The second record: four constants. Arc 2 adds nothing.
        assert_eq!(p.data.len(), 16 + 2 + 4);
    }

    #[test]
    fn untimed_kinds_give_a_folded_note_each() {
        use sc_db::library::ArcKind;
        let mk = |kind: ArcKind| {
            let mut a = const_arc(Sense::Non, None, 1.0, 1.0);
            a.kind = kind;
            a
        };
        let m = master(
            "SEQ",
            a_y(1.0),
            vec![
                mk(ArcKind::NonSeqSetupRising),
                mk(ArcKind::NonSeqSetupRising),
                mk(ArcKind::NonSeqHoldRising),
                mk(ArcKind::MinPulseWidth),
                mk(ArcKind::Combinational),
            ],
        );
        let set = one(vec![m]);
        let (p, notes) = PackedLib::build(&set).unwrap();
        assert_eq!(p.arcs_of(id(&set, "SEQ")).len(), 5);
        let msgs: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
        assert_eq!(
            msgs,
            [
                "2 arcs of kind NonSeqSetupRising are not timed",
                "1 arcs of kind NonSeqHoldRising are not timed",
                "1 arcs of kind MinPulseWidth are not timed",
            ]
        );
        assert!(notes.iter().all(|n| n.code().as_str() == "TIM0304"));
    }

    #[test]
    fn check_reads_the_constraint_table_by_data_edge() {
        use sc_db::library::{ArcKind, Nldm};
        // Setup of D against CK: rows are the constrained (data) slew, columns the related
        // (clock) slew. f = 10 + 0.1 * data + 0.2 * clk, so it is exact at any point.
        let f = |d: f64, c: f64| 10.0 + 0.1 * d + 0.2 * c;
        let (ds, cs) = ([10.0, 50.0], [20.0, 100.0]);
        let vals: Vec<f64> = ds
            .iter()
            .flat_map(|d| cs.iter().map(|c| f(*d, *c)))
            .collect();
        let rise = table(
            TableVar::ConstrainedSlewPs,
            &ds,
            TableVar::RelatedSlewPs,
            &cs,
            &vals,
        );
        let n = Nldm {
            rise_constraint: Some(rise),
            fall_constraint: Some(constant(99.0)),
            ..Nldm::default()
        };
        let mut a = arc(Sense::Non, None, n, None);
        a.kind = ArcKind::SetupRising;
        let set = one(vec![master("FF", a_y(1.0), vec![a])]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let a = &p.arcs_of(id(&set, "FF"))[0];
        assert!(a.has_constraint(Rf::Rise) && a.has_constraint(Rf::Fall));
        for mode in [DelayMode::Estimate, DelayMode::Correlate] {
            let c = calc(mode);
            assert!(near(
                c.check(&p, a, 30.0, 60.0, Rf::Rise).unwrap(),
                f(30.0, 60.0)
            ));
            // Outside the table it extrapolates.
            assert!(near(
                c.check(&p, a, 200.0, 400.0, Rf::Rise).unwrap(),
                f(200.0, 400.0)
            ));
            assert_eq!(c.check(&p, a, 30.0, 60.0, Rf::Fall).unwrap(), 99.0);
        }
    }

    #[test]
    fn delay_mode_names() {
        assert_eq!(DelayMode::from_knob("estimate"), Some(DelayMode::Estimate));
        assert_eq!(
            DelayMode::from_knob("correlate"),
            Some(DelayMode::Correlate)
        );
        assert_eq!(DelayMode::from_knob("exact"), None);
    }

    #[test]
    fn correlate_reads_tables_with_either_axis_order() {
        // The delay is 1 + 2s + 5l + sl; load first in one arc, slew first in the other.
        let f = |s: f64, l: f64| 1.0 + 2.0 * s + 5.0 * l + s * l;
        let (slews, loads) = ([10.0, 30.0], [1.0, 2.0, 4.0]);
        let by_s: Vec<f64> = slews
            .iter()
            .flat_map(|s| loads.iter().map(|l| f(*s, *l)))
            .collect();
        let by_l: Vec<f64> = loads
            .iter()
            .flat_map(|l| slews.iter().map(|s| f(*s, *l)))
            .collect();
        let slew_first = table(S, &slews, L, &loads, &by_s);
        let load_first = table(L, &loads, S, &slews, &by_l);
        let m = master(
            "AX",
            a_y(1.0),
            vec![
                arc(Sense::Non, None, nldm(slew_first, constant(0.0)), None),
                arc(Sense::Non, None, nldm(load_first, constant(0.0)), None),
            ],
        );
        let set = one(vec![m]);
        let (p, _) = PackedLib::build(&set).unwrap();
        let arcs = p.arcs_of(id(&set, "AX"));
        let c = calc(DelayMode::Correlate);
        for (s, l) in [(20.0, 1.5), (10.0, 4.0), (60.0, 9.0), (2.0, 0.25)] {
            let d0 = c.arc(&p, &arcs[0], s, l, Rf::Rise).unwrap().delay;
            let d1 = c.arc(&p, &arcs[1], s, l, Rf::Fall).unwrap().delay;
            assert!(
                near(d0, f(s, l)) && near(d1, f(s, l)),
                "{d0} {d1} {}",
                f(s, l)
            );
        }
    }
}
