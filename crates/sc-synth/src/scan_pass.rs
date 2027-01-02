//! `scan`: the stitching of the scannable flops into scan chains, a pass on the netlist subject.
//!
//! [`Scan`] runs the rule check (`sc_dft::check`) with the planned test ports, refuses every
//! violation except an asynchronous control driven from inside the design (which it fixes), and
//! calls `sc_dft::insert` in one transaction. The rule check reads a snapshot, so a refusal
//! happens before anything is written; the insertion is committed once, with the label `scan`,
//! and a failed insertion drops its transaction. The runner takes a commit back through the
//! journal mark of the subject when a later step of the same run fails. The database is lent to
//! the subject for the run by `with_subject`, which puts it back on every exit, a panic included.
//!
//! The numbers and the choices are the knobs `dft.chains`, `dft.max_length`, `dft.mix`,
//! `dft.gate_test_enable` and `dft.reset_fix`, with the options of the same names in a pipeline.
//! The names of the test ports are [`ScanPorts`], which the caller gives to the pass; the knob
//! system has no free text.
//!
//! The check of the pass is exempt: the chains change what the netlist does in test mode only.
//! The rule check of the pass is the check of its input, `dft.check` reads the chains again, the
//! shift proof proves each link, and `synth.check` reads the netlist in functional mode.
//!
//! Cost: the rule check and the plans of the insertion run in parallel per module and segment
//! (`sc-dft`); the edit is one serial transaction in proportion to the links, ports and cells it
//! adds. The pass holds the design snapshot once, shared with the database.

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_kernel::{Env, fail_in};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use craft_sat::SatKnobs;
use craft_text::glob::Pattern;
use sc_dft::codes::{ALREADY_SCANNED, MIX_CLOCKS};
use sc_dft::{
    InsertOpts, InsertReport, Mix, RuleOpts, RuleReport, ScanRecord, TestConstants, TestSignal,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::knobs::DftKnobs;
use crate::map::{NoScanTwin, ScanMap};
use crate::matchlib::{DontUse, usable};
use crate::netlist::NetlistSubject;

/// The select of the output multiplexer of a shared scan out.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScanSelect {
    /// The scan enable.
    #[default]
    ScanEnable,
    /// The test mode.
    TestMode,
}

/// The names of the test ports of the top module that the pass uses or creates.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScanPorts {
    /// The name of the scan enable port. A port of the top module with this name is used (an
    /// RTL test enable); a missing one is created. Default `scan_en`: an existing input of that
    /// name is used only when nothing reads it, else another name is taken (a note).
    #[serde(default)]
    pub scan_enable: Option<String>,
    /// The name of the test mode port, created only when something reads it. Default
    /// `test_mode`.
    #[serde(default)]
    pub test_mode: Option<String>,
    /// The names of the scan in ports to create, one per chain. Default `scan_in_<n>`.
    #[serde(default)]
    pub scan_in: Vec<String>,
    /// The names of the scan out ports to create, one per chain. Default `scan_out_<n>`.
    #[serde(default)]
    pub scan_out: Vec<String>,
    /// Functional input ports of the top module that carry the scan in, one per chain.
    #[serde(default)]
    pub shared_scan_in: Vec<String>,
    /// Functional output ports of the top module that carry the scan out, one per chain. A
    /// multiplexer in front of each port selects the scan out in test.
    #[serde(default)]
    pub shared_scan_out: Vec<String>,
    /// The select of the multiplexer of a shared scan out. Default `scan_enable`: the scan
    /// enable inside the design, which with `shared_scan_enable` is gated by the test mode, so
    /// the functional output is unchanged whenever the test mode is 0, and in capture (scan
    /// enable 0) the functional output is visible to the tester.
    #[serde(default)]
    pub shared_out_select: ScanSelect,
    /// An existing input port of the top module that carries the scan enable, shared with its
    /// function. The scan enable inside the design is the test mode AND this port, so with the
    /// test mode at 0 it is 0 whatever the port does. Needs `test_mode` (`DFT0060`); the
    /// parameter `scan_enable` is not used then.
    #[serde(default)]
    pub shared_scan_enable: Option<String>,
}

impl ScanPorts {
    /// True when no name is given.
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == ScanPorts::default()
    }
}

/// The pass that stitches the scannable flops into chains.
#[derive(Debug, Default)]
pub struct Scan {
    ports: ScanPorts,
    /// The rule check before the insertion, of the last run. `None` before a run and after a
    /// failed one.
    pub rules: Option<RuleReport>,
    /// What the insertion did, of the last run. `None` before a run and after a failed one.
    pub report: Option<InsertReport>,
}

impl Scan {
    /// The description of the pass. Its check is exempt, see the module docs.
    pub const META: PassMeta = PassMeta::new(
        "scan",
        "Stitch the scannable flops into scan chains",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Library], &[Fact::Netlist])
    .with_knobs(&[
        "dft",
        "sat",
        "synth.dont_use",
        "synth.self_check_patterns",
        "run.self_check",
    ])
    .with_codes(&[
        "DFT0006", "DFT0019", "DFT0024", "DFT0025", "DFT0026", "DFT0027", "DFT0028", "DFT0029",
        "DFT0030", "DFT0031", "DFT0032", "DFT0033", "DFT0034", "DFT0035", "DFT0036", "DFT0037",
        "DFT0038", "DFT0039", "DFT0040", "DFT0041", "DFT0042", "DFT0043", "DFT0060", "SYN1305",
    ])
    .with_options(&[
        ("chains", "dft.chains"),
        ("max_length", "dft.max_length"),
        ("mix", "dft.mix"),
        ("gate_test_enable", "dft.gate_test_enable"),
        ("reset_fix", "dft.reset_fix"),
    ])
    .with_phases(&["check", "insert"])
    .with_facts(
        &[Fact::Library, Fact::Netlist],
        &[],
        &[
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted,
        ],
    )
    .with_check(CheckKind::Exempt {
        reason: "the chains change what the netlist does in test mode only; the rule check is the check of the input, `dft.check` and the shift proof read the chains, and `synth.check` reads the netlist in functional mode",
    });

    /// The pass with the names of the test ports.
    #[must_use]
    pub fn new(ports: ScanPorts) -> Self {
        Scan {
            ports,
            rules: None,
            report: None,
        }
    }
}

fn signal(s: &str) -> TestSignal {
    if s == "test_mode" {
        TestSignal::TestMode
    } else {
        TestSignal::ScanEnable
    }
}

impl Pass<NetlistSubject> for Scan {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    #[allow(clippy::too_many_lines, reason = "the steps of the pass in order")]
    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.rules = None;
        self.report = None;
        let p = &self.ports;
        let k = DftKnobs::from_values(&env.knobs)?;
        let sat = SatKnobs::from_values(&env.knobs)?;
        let dont_use = match DontUse::from_knobs(&env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(env, diags, "reading synth.dont_use")),
        };
        let mix = match k.mix.as_str() {
            "edges" => Mix::Edges,
            "clocks" => {
                return Err(Diagnostic::new(
                    MIX_CLOCKS,
                    "`dft.mix = clocks` is not offered: use `none` or `edges`",
                ));
            }
            _ => Mix::None,
        };
        let twin = if k.no_scan_twin == "exclude" {
            NoScanTwin::Exclude
        } else {
            NoScanTwin::Mux
        };
        if let Err(diags) = ScanMap::new(&k.exclude, twin) {
            return Err(fail_in(env, diags, "reading dft.exclude"));
        }
        let rule_opts = RuleOpts {
            exclude: k.exclude.iter().map(|g| Pattern::parse(g)).collect(),
            no_scan_twin_mux: twin == NoScanTwin::Mux,
            conflicts: u64::try_from(sat.inproc_conflicts).unwrap_or(1),
        };
        let opts = InsertOpts {
            scan_enable: p.scan_enable.clone(),
            test_mode: p.test_mode.clone(),
            chains: usize::try_from(k.chains).unwrap_or(1),
            max_length: usize::try_from(k.max_length).unwrap_or(0),
            mix,
            scan_in: p.scan_in.clone(),
            scan_out: p.scan_out.clone(),
            shared_scan_in: p.shared_scan_in.clone(),
            shared_scan_out: p.shared_scan_out.clone(),
            shared_scan_enable: p.shared_scan_enable.clone(),
            shared_out_select: match p.shared_out_select {
                ScanSelect::ScanEnable => TestSignal::ScanEnable,
                ScanSelect::TestMode => TestSignal::TestMode,
            },
            gate_test_enable: signal(&k.gate_test_enable),
            reset_fix: k.reset_fix == "hold_inactive",
        };
        env.job.check()?;
        let snap = subject.db().snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_dft::codes::NO_LIBRARY,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        if ScanRecord::of(design).is_some() {
            return Err(Diagnostic::new(
                ALREADY_SCANNED,
                "the design has a scan record already: the pass `scan` runs once",
            ));
        }
        // The test ports that exist are held at their test values; the others are created.
        let mut consts = TestConstants::default();
        for (name, explicit, shift, capture) in [
            // A shared scan enable is a functional input: the rule check does not hold it.
            (
                p.scan_enable
                    .as_deref()
                    .filter(|_| p.shared_scan_enable.is_none())
                    .unwrap_or(sc_dft::insert::DEFAULT_SCAN_ENABLE),
                p.scan_enable.is_some() && p.shared_scan_enable.is_none(),
                true,
                false,
            ),
            (
                p.test_mode
                    .as_deref()
                    .unwrap_or(sc_dft::insert::DEFAULT_TEST_MODE),
                p.test_mode.is_some(),
                true,
                true,
            ),
        ] {
            // Only a port that the insertion will use is held: a default name that the design
            // reads is a functional port, and the insertion takes another name.
            if let Some(port) = sc_dft::existing_test_port(design, name, explicit) {
                consts.functional.push((port, false));
                consts.shift.push((port, shift));
                consts.capture.push((port, capture));
            }
        }
        let phase = env.live.phase("check");
        let rules = sc_dft::check(design, libs, &consts, &rule_opts, 0)?;
        drop(phase);
        for n in rules.notes.iter().cloned() {
            env.emit(n);
        }
        let blocking: Vec<Diagnostic> = rules
            .violations
            .iter()
            .filter(|v| v.code().as_str() != "DFT0006" || !opts.reset_fix)
            .cloned()
            .collect();
        if !blocking.is_empty() {
            return Err(fail_in(
                env,
                blocking,
                "the scan rule check before the insertion",
            ));
        }
        let _phase = env.live.phase("insert");
        let mut txn = subject.db_mut().begin();
        let report =
            match sc_dft::insert(&mut txn, libs, &rules, &opts, &|m| usable(m, &dont_use), 0) {
                Ok(r) => r,
                Err(e) => {
                    drop(txn);
                    return Err(e);
                }
            };
        for n in txn.commit("scan").notes {
            env.emit(n);
        }
        for n in report.notes.iter().cloned() {
            env.emit(n);
        }
        self.rules = Some(rules);
        self.report = Some(report);
        Ok(())
    }
}
