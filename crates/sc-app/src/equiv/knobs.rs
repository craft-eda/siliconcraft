//! The knobs `equiv.*` that every equivalence command shares, and what a run reads from them.
//!
//! [`EquivKnobs`] declares them (registered in `Registry::standard`). A command that runs the
//! checker calls [`settings`] to read and check them, and [`default_notes`] for the notes that
//! say which of them kept the value of its default. Nothing here depends on the design.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobDef, KnobValue, KnobValues, Knobs};
use sc_equiv::budget::Budget;
use sc_equiv::model::blast::mul::MulArch;
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{Checker, Engine};
use sc_synth::EquivPortKnobs;

use crate::codes::{
    EQUIV_CLOCK_BAD, EQUIV_CLOCK_MISSING, EQUIV_KNOB_DEFAULT, EQUIV_SWEEP_LOG_MANY,
};

/// The denominator of the x rate limit handed to the run.
const X_RATE_DEN: u64 = 1_000_000;

/// The definitions of every knob `equiv.*`: those declared here and the ports, which `sc-synth`
/// declares because `synth.remove_unread` reads them too.
#[must_use]
pub fn all_defs() -> Vec<KnobDef> {
    let mut defs = EquivKnobs::defs();
    defs.extend(EquivPortKnobs::defs());
    defs
}

sc_api::knobs! {
    /// Knobs of the equivalence commands.
    pub struct EquivKnobs in "equiv" {
        /// The guard against hangs, in seconds of wall time for the whole run and for each
        /// process it starts (rIC3, the certificate checker). It is no budget: the searches
        /// stop on `induct_work` and `bmc_work`, which do not depend on the host, and the
        /// default is derived on the design page (Search budgets), which also says what the
        /// derivation covers.
        /// A run that reaches it ends with the bits it has proved by then and the rest
        /// undecided, and says so with `EQV0020`.
        time_s: i64 = 20_520, range(1, 604_800), proposed, experimental, semantic;
        /// The work of one induction, in kernel work units (one per solver call plus its
        /// conflicts; propagations are not counted). The induction of the proof and the one on
        /// the cover model have one budget each. A run that uses it ends with no lemma from
        /// the loop it cut short, as with any other budget. The same input gives the same
        /// result at any load and thread count.
        induct_work: i64 = 10_000_000, range(1, 9_007_199_254_740_991), proposed, experimental, semantic;
        /// The work of one bounded search (counterexamples, cover traces, the confirmation of
        /// a rIC3 claim), in kernel work units like `induct_work`. The gold start checks of all
        /// claims of a run share one more budget of this size. Each solver call of a bounded
        /// search also has a limit of 100,000 conflicts and stops the search when it uses it.
        bmc_work: i64 = 10_000_000, range(1, 9_007_199_254_740_991), proposed, experimental, semantic;
        /// The memory of the run, in MiB, for the processes it starts.
        memory_mb: i64 = 8192, range(64, 16_777_216), proposed, experimental, semantic;
        /// The worker threads of the budget of the run; 0 is the available parallelism. The
        /// searches are single threaded; the own certificate checker (`checker`) uses them all.
        /// The verdict does not depend on it.
        jobs: i64 = 0, range(0, 4096), proposed, experimental, non_semantic;
        /// The simulation rounds of the candidate lemmas and of the x rate.
        sim_rounds: i64 = 8, range(1, 1_000_000), proposed, experimental, semantic;
        /// The seed of the random streams of the simulation.
        seed: i64 = 1, range(0, 9_007_199_254_740_991), proposed, experimental, semantic;
        /// The depth of the bounded search for counterexamples and cover traces, in steps.
        bmc_depth: i64 = 20, range(1, 100_000), proposed, experimental, semantic;
        /// The share of simulation steps in which an output bit is x above which the bit gets
        /// a hint (`EQV0011`), between 0 and 1.
        x_rate_warn: f64 = 0.5, range(0.0, 1.0), proposed, experimental, semantic;
        /// The most loop iterations one procedural block of the RTL unrolls; one more is
        /// `EQV0127`.
        unroll_cap: i64 = 65_536, range(1, 4_294_967_295), proposed, experimental, semantic;
        /// The engine of the proof: `induct` (our induction on candidate lemmas), `ric3` (the
        /// pinned rIC3 on the whole model) or `both` (our induction on the register pairs, then
        /// rIC3). Every engine is untrusted: certifaiger decides a proof, the trace check a
        /// difference.
        engine: String = "induct", one_of("induct", "ric3", "both"), proposed, experimental, semantic;
        /// The certificate checker that decides a proof: `own` (the split checker of
        /// `sc-equiv-cert`, with CaDiCaL and lrat-trim) or `certifaiger` (the pinned checker,
        /// unmodified, the independent oracle of the tests).
        checker: String = "own", one_of("certifaiger", "own"), proposed, experimental, semantic;
        /// The architecture the gold model builds `*` in: `dadda_bk` (the architecture
        /// synthesis lowers `mul` in, page Multiplier architecture) or `array` (rows added by
        /// ripple-carry adders, for cross-checks). It changes the structure of the model, never
        /// its function.
        gold_mul: String = "dadda_bk", one_of("dadda_bk", "array"), proposed, experimental, semantic;
        /// The input ports held at a constant in every step, `0` or `1`, in the sides that have
        /// the port (test ports: scan enable, test mode). A port both sides have is held in
        /// both, so a constant never acts on one side only. The result is the equivalence under
        /// these values, and says so (`EQV0028`). The input ports that only the implementation
        /// has are allowed when a constant holds them, or when no compared output depends on
        /// them under the constants (`EQV0030`), else `EQV0360`. The default is the empty table.
        constants: BTreeMap<String, String> = BTreeMap::<String, String>::new(), one_of("0", "1"), proposed, experimental, semantic;
        /// The outputs of the implementation that gold does not have (a scan out) and that the
        /// run leaves out of the comparison, each counted and named (`EQV0029`). An output
        /// that both sides have is never left out: naming one is `EQV0359`. The default is the
        /// empty list.
        ignore_outputs: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The folder (the first entry) for the log of the solver calls of the sweep of the induction, a diagnostic
        /// that changes no result. The run writes `sweep-calls.tsv` there (one row per call:
        /// loop, round, node, head, kind, outcome, conflicts, solver variables, cone sizes,
        /// sides, merged fanins, calls since the solver was made again) and, for each sweep,
        /// a dump `sweep-<loop>-<round>[-reset].bin` of the swept graph and the pairs whose
        /// call ran out of conflicts, and `latches.tsv` (latch, side and register name), for
        /// `cargo xtask sweep-probe`. The default is the empty list: no
        /// log, and the sweep does none of its work.
        sweep_log: Vec<String> = Vec::<String>::new(), any, proposed, experimental, non_semantic;
    }
}

/// What a run reads from the knobs.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The clock of the run.
    pub clock: ClockSpec,
    /// The reset ports and their active levels, in port order.
    pub resets: Vec<(String, Level)>,
    /// The budget of the run.
    pub budget: Budget,
    /// The simulation rounds.
    pub sim_rounds: u32,
    /// The seed.
    pub seed: u64,
    /// The depth of the bounded search.
    pub bmc_depth: u32,
    /// The x rate limit as numerator and denominator.
    pub x_rate_limit: (u64, u64),
    /// The loop unroll cap.
    pub unroll_cap: u32,
    /// The steps of the reset phase.
    pub reset_steps: u32,
    /// The engine of the proof.
    pub engine: Engine,
    /// The certificate checker.
    pub checker: Checker,
    /// The architecture of `*` in the gold model.
    pub gold_mul: MulArch,
    /// The input ports held constant, in port name order.
    pub constants: Vec<(String, bool)>,
    /// The outputs of the implementation left out, in the order given.
    pub ignored_outputs: Vec<String>,
    /// The folder of the log of the sweep calls, if given.
    pub sweep_log: Option<std::path::PathBuf>,
}

/// Reads the knobs `equiv.*` and checks them.
///
/// # Errors
///
/// `APP1001` when `equiv.clock` has no value, `APP1002` when it is neither `["none"]` nor a
/// port and an edge, `API0003` when a knob has no value of its type.
pub fn settings(values: &KnobValues) -> Result<Settings, Diagnostic> {
    let k = EquivKnobs::from_values(values)?;
    if k.sweep_log.len() > 1 {
        return Err(Diagnostic::new(
            EQUIV_SWEEP_LOG_MANY,
            format!(
                "`equiv.sweep_log` has {} entries: give one folder, or an empty list",
                k.sweep_log.len()
            ),
        ));
    }
    let ports = EquivPortKnobs::from_values(values)?;
    let clock = clock(&ports.clock)?;
    let resets = ports
        .resets
        .iter()
        .map(|(port, level)| {
            let level = if level == "low" {
                Level::Low
            } else {
                Level::High
            };
            (port.clone(), level)
        })
        .collect();
    let jobs = match usize::try_from(k.jobs).unwrap_or(0) {
        0 => sc_kernel::threads(),
        n => n,
    };
    let budget = Budget {
        time: Duration::from_secs(u64::try_from(k.time_s).unwrap_or(1)),
        induct_work: u64::try_from(k.induct_work).unwrap_or(1),
        bmc_work: u64::try_from(k.bmc_work).unwrap_or(1),
        memory_bytes: u64::try_from(k.memory_mb)
            .unwrap_or(1)
            .saturating_mul(1 << 20),
        conflicts: None,
        jobs: NonZeroUsize::new(jobs).unwrap_or(NonZeroUsize::MIN),
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "x_rate_warn is in 0..=1, so the product is in 0..=X_RATE_DEN"
    )]
    let num = (k.x_rate_warn * X_RATE_DEN as f64).round() as u64;
    Ok(Settings {
        clock,
        resets,
        budget,
        sim_rounds: u32::try_from(k.sim_rounds).unwrap_or(u32::MAX),
        seed: u64::try_from(k.seed).unwrap_or(0),
        bmc_depth: u32::try_from(k.bmc_depth).unwrap_or(u32::MAX),
        x_rate_limit: (num, X_RATE_DEN),
        unroll_cap: u32::try_from(k.unroll_cap).unwrap_or(u32::MAX),
        reset_steps: u32::try_from(ports.reset_steps).unwrap_or(u32::MAX),
        // The knob accepts the three names only (`one_of`).
        engine: Engine::from_name(&k.engine).unwrap_or(Engine::Induct),
        // The knob accepts the two names only (`one_of`).
        checker: Checker::from_name(&k.checker).unwrap_or_default(),
        // The knob accepts the two names only (`one_of`).
        gold_mul: MulArch::from_name(&k.gold_mul).unwrap_or_default(),
        // The knob accepts the two values only (`one_of`).
        constants: k
            .constants
            .iter()
            .map(|(port, v)| (port.clone(), v == "1"))
            .collect(),
        ignored_outputs: k.ignore_outputs.clone(),
        sweep_log: k.sweep_log.first().map(std::path::PathBuf::from),
    })
}

pub(crate) fn clock(words: &[String]) -> Result<ClockSpec, Diagnostic> {
    match words {
        [] => Err(Diagnostic::new(
            EQUIV_CLOCK_MISSING,
            "`equiv.clock` has no value: give [\"none\"] for a design without a register, or \
             the clock port and its edge, for example [\"clk_i\", \"posedge\"]",
        )),
        [one] if one == "none" => Ok(ClockSpec::None),
        [port, edge] if !port.is_empty() && port != "none" => {
            let edge = match edge.as_str() {
                "posedge" => Edge::Pos,
                "negedge" => Edge::Neg,
                other => {
                    return Err(Diagnostic::new(
                        EQUIV_CLOCK_BAD,
                        format!("`equiv.clock` edge `{other}` is not `posedge` or `negedge`"),
                    ));
                }
            };
            Ok(ClockSpec::One {
                port: port.clone(),
                edge,
            })
        }
        _ => Err(Diagnostic::new(
            EQUIV_CLOCK_BAD,
            format!(
                "`equiv.clock` has {} entries: give [\"none\"] or a port and an edge",
                words.len()
            ),
        )),
    }
}

/// One note for each knob `equiv.*` whose value is the value of its default, except `clock`,
/// which has none. The knobs cannot say whether a value was given or came from the default, so
/// a value given that equals the default is noted too; the message states the value.
#[must_use]
pub fn default_notes(values: &KnobValues) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for def in all_defs() {
        if def.name == "equiv.clock" {
            continue;
        }
        if values.get(&def.name) == Some(&def.default) {
            out.push(Diagnostic::new(EQUIV_KNOB_DEFAULT, note_text(&def)));
        }
    }
    out
}

fn note_text(def: &KnobDef) -> String {
    let name = &def.name;
    match (name.as_str(), &def.default) {
        ("equiv.resets", _) => format!("`{name}` is empty: the design has no reset port"),
        ("equiv.constants", _) => format!("`{name}` is empty: no input port is held constant"),
        ("equiv.ignore_outputs", _) => {
            format!("`{name}` is empty: every output of the implementation is compared")
        }
        (_, KnobValue::Int(v)) => format!("`{name}` is {v}, the value of its default"),
        (_, KnobValue::Float(v)) => format!("`{name}` is {v}, the value of its default"),
        (_, other) => format!("`{name}` has the value of its default: {other:?}"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn defaults() -> KnobValues {
        let mut v = KnobValues::new();
        for d in all_defs() {
            v.insert(d.name.clone(), d.default.clone());
        }
        v
    }

    fn with_clock(words: &[&str]) -> KnobValues {
        let mut v = defaults();
        v.insert(
            "equiv.clock".to_owned(),
            KnobValue::List(words.iter().map(|s| (*s).to_owned()).collect()),
        );
        v
    }

    #[test]
    fn the_own_checker_is_the_default() {
        let mut v = with_clock(&["none"]);
        assert_eq!(settings(&v).unwrap().checker, Checker::Own);
        v.insert(
            "equiv.checker".to_owned(),
            KnobValue::Str("certifaiger".to_owned()),
        );
        assert_eq!(settings(&v).unwrap().checker, Checker::Certifaiger);
        assert_eq!(Checker::default(), Checker::Own);
    }

    #[test]
    fn missing_clock_is_an_error() {
        let e = settings(&defaults()).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1001");
        assert!(e.message.contains("equiv.clock"));
    }

    #[test]
    fn clock_forms() {
        assert_eq!(
            settings(&with_clock(&["none"])).unwrap().clock,
            ClockSpec::None
        );
        assert_eq!(
            settings(&with_clock(&["clk", "negedge"])).unwrap().clock,
            ClockSpec::One {
                port: "clk".into(),
                edge: Edge::Neg
            }
        );
        for bad in [
            &["clk"][..],
            &["clk", "up"],
            &["none", "posedge"],
            &["a", "posedge", "b"],
        ] {
            assert_eq!(
                settings(&with_clock(bad)).unwrap_err().code().as_str(),
                "APP1002",
                "{bad:?}"
            );
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "the expected core count")]
    fn jobs_default_is_the_available_parallelism() {
        let want = std::thread::available_parallelism().unwrap().get();
        let s = settings(&with_clock(&["none"])).unwrap();
        assert_eq!(s.budget.jobs.get(), want);
        let mut v = with_clock(&["none"]);
        v.insert("equiv.jobs".into(), KnobValue::Int(1));
        assert_eq!(settings(&v).unwrap().budget.jobs.get(), 1);
    }

    #[test]
    fn values_are_read() {
        let mut v = with_clock(&["none"]);
        v.insert("equiv.time_s".into(), KnobValue::Int(5));
        v.insert("equiv.induct_work".into(), KnobValue::Int(1234));
        v.insert("equiv.bmc_work".into(), KnobValue::Int(77));
        v.insert("equiv.memory_mb".into(), KnobValue::Int(64));
        v.insert("equiv.jobs".into(), KnobValue::Int(3));
        v.insert("equiv.x_rate_warn".into(), KnobValue::Float(0.25));
        v.insert("equiv.seed".into(), KnobValue::Int(42));
        v.insert("equiv.sim_rounds".into(), KnobValue::Int(3));
        v.insert("equiv.bmc_depth".into(), KnobValue::Int(5));
        v.insert("equiv.unroll_cap".into(), KnobValue::Int(77));
        v.insert("equiv.reset_steps".into(), KnobValue::Int(3));
        v.insert("equiv.engine".into(), KnobValue::Str("ric3".into()));
        v.insert(
            "equiv.resets".into(),
            KnobValue::Map([("rst_ni".to_owned(), "low".to_owned())].into()),
        );
        let s = settings(&v).unwrap();
        assert_eq!(s.budget.time, Duration::from_secs(5));
        assert_eq!((s.budget.induct_work, s.budget.bmc_work), (1234, 77));
        assert_eq!(s.budget.memory_bytes, 64 << 20);
        assert_eq!(s.budget.jobs.get(), 3);
        assert_eq!(s.x_rate_limit, (250_000, 1_000_000));
        assert_eq!(s.resets, vec![("rst_ni".to_owned(), Level::Low)]);
        assert_eq!(
            (
                s.seed,
                s.sim_rounds,
                s.bmc_depth,
                s.unroll_cap,
                s.reset_steps
            ),
            (42, 3, 5, 77, 3)
        );
        assert_eq!(s.engine, Engine::Ric3);
    }

    #[test]
    fn the_sweep_log_takes_one_folder_and_never_ignores_a_second() {
        let mut v = with_clock(&["none"]);
        assert_eq!(settings(&v).unwrap().sweep_log, None);
        v.insert("equiv.sweep_log".into(), KnobValue::List(vec!["/a".into()]));
        assert_eq!(
            settings(&v).unwrap().sweep_log,
            Some(std::path::PathBuf::from("/a"))
        );
        v.insert(
            "equiv.sweep_log".into(),
            KnobValue::List(vec!["/a".into(), "/b".into()]),
        );
        let e = settings(&v).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1009");
        assert!(e.message.contains("2 entries"), "{}", e.message);
    }

    #[test]
    fn every_default_but_the_clock_is_a_note() {
        let notes = default_notes(&defaults());
        assert_eq!(notes.len(), all_defs().len() - 1);
        assert!(notes.iter().all(|d| d.code().as_str() == "APP1003"));
        let mut v = defaults();
        v.insert("equiv.bmc_depth".into(), KnobValue::Int(7));
        let notes = default_notes(&v);
        assert_eq!(notes.len(), all_defs().len() - 2);
        assert!(notes.iter().all(|d| !d.message.contains("bmc_depth")));
    }

    #[test]
    fn defaults_pass_their_own_checks() {
        for d in all_defs() {
            assert_eq!(d.check(&d.default).unwrap(), d.default, "{}", d.name);
        }
    }

    #[test]
    fn the_work_knobs_count_work_and_have_a_range() {
        for name in ["equiv.induct_work", "equiv.bmc_work"] {
            let def = all_defs().into_iter().find(|d| d.name == name).unwrap();
            assert!(def.check(&KnobValue::Int(0)).is_err(), "{name}");
            assert!(def.check(&KnobValue::Int(-5)).is_err(), "{name}");
            assert!(
                def.check(&KnobValue::Int(9_007_199_254_740_992)).is_err(),
                "{name}"
            );
            assert_eq!(
                def.check(&KnobValue::Int(1)).unwrap(),
                KnobValue::Int(1),
                "{name}"
            );
            // A default is a note that names the value.
            let notes = default_notes(&defaults());
            let note = notes.iter().find(|d| d.message.contains(name)).unwrap();
            assert_eq!(note.code().as_str(), "APP1003");
            assert!(
                note.message.contains("the value of its default"),
                "{note:?}"
            );
        }
        let d = settings(&with_clock(&["none"])).unwrap();
        // The guard is the four default budgets at the worst measured 0.256 ms per unit,
        // twice, rounded up to whole minutes.
        #[allow(clippy::cast_precision_loss, reason = "test arithmetic")]
        let units = (2 * d.budget.induct_work + 2 * d.budget.bmc_work) as f64;
        let worst_s = units * 0.000_256 * 2.0;
        assert!(
            d.budget.time.as_secs_f64() >= worst_s,
            "{:?}",
            d.budget.time
        );
        assert_eq!(d.budget.time.as_secs() % 60, 0);
        assert!(d.budget.time.as_secs_f64() < worst_s + 60.0);
        // The time knob is a hang guard: it no longer feeds a search budget.
        let mut v = with_clock(&["none"]);
        v.insert("equiv.time_s".into(), KnobValue::Int(7));
        let s = settings(&v).unwrap();
        assert_eq!(s.budget.time, Duration::from_secs(7));
        assert_eq!(
            (s.budget.induct_work, s.budget.bmc_work),
            (10_000_000, 10_000_000)
        );
    }
}
