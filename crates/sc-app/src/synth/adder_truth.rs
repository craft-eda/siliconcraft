//! The ground truth of the adder selection: one candidate adder mapped by the area map of the
//! flow (`sc_synth::map_design`, the mapper of `synth.map`, with its library and options) and
//! timed by the netlist timer (`sc_timing::Timer`, the Liberty tables at the real loads, no
//! wire, the delay mode `correlate`) with the operands at their real arrival times and the
//! outputs at their real required times and loads. It is what `bench arith` measures for a
//! candidate, so the selection that ranks by it agrees with the bench on the bench's cases.
//!
//! The candidate is built alone in a Bit IR module: one input per distinct leaf of the operands
//! (a leaf read in both polarities, or by both operands, is one input), the sums and the carry
//! out as outputs. The leaves arrive through a driving cell, the smallest inverter of the
//! library, and an output without a load of its own carries the fanout-of-4 load of that
//! inverter, as in the bench. The cost of a rank is one map and one timer build of a module of
//! the size of the adder: candidates times adder size.

use std::fmt::Write as _;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit};
use sc_db::library::PinDirection;
use sc_db::{Db, LibSet};
use sc_kernel::Job;
use sc_synth::adders::{BitSink, build_adder};
use sc_synth::prefix::AdderArch;
use sc_synth::{FS_INF, Fs, MapOpts, MatchLib, map_design};
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

use crate::codes::ADDER_TRUTH_FAILED as TRUTH_FAILED;

/// The mapper and the timer of the ground truth, and the reference driver and load.
pub(crate) struct Truth<'a> {
    libs: &'a LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    tk: TimingKnobs,
    wk: WireKnobs,
    /// The driving cell of the leaves: its name and its output pin.
    drive: (String, String),
    /// The load of an output with none of its own in fF.
    load_ff: f64,
}

/// The operands and the outputs of one region, in region literals.
pub(crate) struct Spec<'a> {
    /// The operand literals of bit 0 upward.
    pub a: &'a [Lit],
    /// The second operand.
    pub b: &'a [Lit],
    /// The carry-in (constant false for none).
    pub cin: Lit,
    /// The output positions: `Some(bit)` a sum, `None` the carry out.
    pub want: &'a [Option<u32>],
    /// The arrival of a leaf literal in fs (0 without an entry).
    pub arrive: &'a (dyn Fn(Lit) -> Fs + Sync),
    /// The required time of each output, `FS_INF` for none.
    pub required: &'a [Fs],
    /// The load of each output in fF, 0 for none of its own.
    pub load: &'a [f64],
}

impl<'a> Truth<'a> {
    /// The ground truth for `libs`, mapped with `opts`, the leaves driven by the cell `driver`
    /// (an inverter; the smallest inverter of the usable library without one). `None` for a
    /// driver that is not in the library or has no input and output pin.
    pub(crate) fn new(
        libs: &'a LibSet,
        lib: &'a MatchLib,
        opts: &'a MapOpts,
        tk: &TimingKnobs,
        wk: &WireKnobs,
        driver: Option<&str>,
    ) -> Option<Truth<'a>> {
        let cell = match driver {
            Some(n) => libs.cell(n)?,
            None => lib.inverter().0,
        };
        let m = libs.master(cell);
        let out = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Output)?;
        let cin = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Input)?
            .cap_ff;
        let mut tk = tk.clone();
        "correlate".clone_into(&mut tk.delay_calc);
        "none".clone_into(&mut tk.wire);
        Some(Truth {
            libs,
            lib,
            opts,
            tk,
            wk: wk.clone(),
            drive: (m.name.clone(), out.name.clone()),
            load_ff: 4.0 * cin,
        })
    }

    /// The rank of candidate `arch` for `spec`: the worst output slack in fs (`FS_INF` when no
    /// output is constrained) and the area of the mapped candidate in um2. `None` when the
    /// candidate has a constant or bare input as an output.
    ///
    /// # Errors
    /// `APP1450` when the map or the timer fails.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::too_many_lines,
        clippy::many_single_char_names,
        clippy::items_after_statements,
        reason = "ps and fs of a few seconds at most; one candidate from build to rank"
    )]
    pub(crate) fn rank(
        &self,
        arch: AdderArch,
        spec: &Spec<'_>,
    ) -> Result<Option<(Fs, f64)>, Diagnostic> {
        let fail = |what: &str, d: &Diagnostic| {
            Diagnostic::new(
                TRUTH_FAILED,
                format!("the ground truth of {}: {what}: {}", arch.name(), d.message),
            )
        };
        // The inputs: one per distinct leaf node, in order of first use.
        let mut leaves: Vec<u32> = Vec::new();
        let mut inputs: Vec<Lit> = Vec::new();
        let mut ir = BitIr::new();
        let m = ir.add_module("adder");
        let mut first_in = None;
        let mut mine = |l: Lit, ir: &mut BitIr| -> Result<Lit, Diagnostic> {
            if l.node().raw() == 0 {
                return Ok(l);
            }
            let k = if let Some(k) = leaves.iter().position(|&n| n == l.node().raw()) {
                k
            } else {
                let bit = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
                inputs.push(ir.add_input(m, "i", bit)?);
                if bit == 0 {
                    first_in = ir.last_port();
                }
                leaves.push(l.node().raw());
                leaves.len() - 1
            };
            let x = inputs[k];
            Ok(if l.is_compl() { x.not() } else { x })
        };
        let a: Vec<Lit> = spec
            .a
            .iter()
            .map(|&l| mine(l, &mut ir))
            .collect::<Result<_, _>>()
            .map_err(|d| fail("inputs", &d))?;
        let b: Vec<Lit> = spec
            .b
            .iter()
            .map(|&l| mine(l, &mut ir))
            .collect::<Result<_, _>>()
            .map_err(|d| fail("inputs", &d))?;
        let cin = mine(spec.cin, &mut ir).map_err(|d| fail("inputs", &d))?;
        let need_cout = spec.want.iter().any(Option::is_none);
        let (sums, cout) = {
            let mut s = BitSink::new(&mut ir, m, None);
            build_adder(&mut s, arch, &a, &b, cin, need_cout).map_err(|d| fail("build", &d))?
        };
        let mut outs: Vec<Lit> = Vec::with_capacity(spec.want.len());
        for bit in spec.want {
            let l = match bit {
                Some(i) => sums.get(*i as usize).copied(),
                None => cout,
            };
            let Some(l) = l else { return Ok(None) };
            if l.node().raw() == 0 || inputs.iter().any(|x| x.node() == l.node()) {
                return Ok(None);
            }
            outs.push(l);
        }
        for (k, &l) in outs.iter().enumerate() {
            ir.add_output(m, "o", u32::try_from(k).unwrap_or(u32::MAX), l)
                .map_err(|d| fail("outputs", &d))?;
        }
        // The constraints name every port bit as `i[k]` or `o[k]`, which a port of one bit
        // matches only when it is declared with a range.
        if leaves.len() == 1 {
            if let Some(p) = first_in {
                ir.set_port_vector(p).map_err(|d| fail("inputs", &d))?;
            }
        }
        if outs.len() == 1 {
            if let Some(p) = ir.last_port() {
                ir.set_port_vector(p).map_err(|d| fail("outputs", &d))?;
            }
        }
        // The constraints: the arrivals and required times in ps, a period far above both.
        const PERIOD: f64 = 1.0e9;
        let ps = |f: Fs| f as f64 / 1000.0;
        let mut sdc = format!(
            "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {PERIOD}\nset_driving_cell -lib_cell {} -pin {} [all_inputs]\n",
            self.drive.0, self.drive.1
        );
        for (k, &n) in leaves.iter().enumerate() {
            let t = (spec.arrive)(Lit::new(sc_bit::NodeId::new(n), false));
            let _ = writeln!(
                sdc,
                "set_input_delay {} -clock clk [get_ports {{i[{k}]}}]",
                ps(t)
            );
        }
        for k in 0..outs.len() {
            let c = spec
                .load
                .get(k)
                .copied()
                .filter(|c| *c > 0.0)
                .unwrap_or(self.load_ff);
            let r = spec.required.get(k).copied().unwrap_or(FS_INF);
            let od = if r == FS_INF { 0.0 } else { PERIOD - ps(r) };
            let _ = writeln!(sdc, "set_load {c} [get_ports {{o[{k}]}}]");
            let _ = writeln!(
                sdc,
                "set_output_delay {od} -clock clk [get_ports {{o[{k}]}}]"
            );
        }
        let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "adder.sdc").map_err(|d| {
            fail(
                "constraints",
                &Diagnostic::new(TRUTH_FAILED, format!("{d:?}")),
            )
        })?;
        let ir = Arc::new(ir);
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(self.libs.clone())
            .map_err(|e| fail("library", &Diagnostic::new(TRUTH_FAILED, format!("{e:?}"))))?;
        let mapped = map_design(&ir, self.lib, self.libs, self.opts, &mut t).map_err(|d| {
            fail(
                "map",
                d.first()
                    .unwrap_or(&Diagnostic::new(TRUTH_FAILED, "no diagnostic")),
            )
        })?;
        t.add_constraints("adder.sdc", "default", cmds)
            .map_err(|e| {
                fail(
                    "constraints",
                    &Diagnostic::new(TRUTH_FAILED, format!("{e:?}")),
                )
            })?;
        let _ = t.commit("truth");
        let snap = db.snapshot();
        let job = Job::new(None);
        let (mut timer, _) = Timer::new_buffered(&snap, &self.tk, &self.wk, None, &job)
            .map_err(|e| fail("timer", &e))?;
        timer.update_full(&job).map_err(|e| fail("timer", &e))?;

        let (wns, _) = timer
            .wns_tns(Scenario(0), El::Late)
            .map_err(|e| fail("timer", &e))?;
        let slack = wns.map_or(FS_INF, |w| (w * 1000.0).round() as Fs);
        Ok(Some((slack, mapped.stats.area_um2)))
    }
}

/// The ground truth for the bench and its test: the library, the usable cells and the map options
/// of the flow's defaults, owned, so a row is ranked by `slack` with no step around it.
pub struct BenchTruth {
    driver: String,
    libs: LibSet,
    lib: MatchLib,
    opts: MapOpts,
}

impl BenchTruth {
    /// The ground truth for `libs` with the leaves driven by `driver` (the reference inverter of
    /// the kit) and the usable cells that `dont_use` leaves, mapped as the
    /// flow maps (multi-output cells on, the default cut size and priority cuts).
    ///
    /// # Errors
    /// The message of the first diagnostic of the usable library.
    pub fn new(
        libs: &LibSet,
        dont_use: &sc_synth::DontUse,
        driver: &str,
    ) -> Result<BenchTruth, String> {
        let lib = MatchLib::new(libs, dont_use)
            .map_err(|d| d.first().map_or_else(String::new, |x| x.message.clone()))?;
        Ok(BenchTruth {
            driver: driver.to_owned(),
            libs: libs.clone(),
            lib,
            opts: MapOpts {
                multi_output: true,
                ..MapOpts::default()
            },
        })
    }

    /// The slack in ps of the worst output and the area in um2 of `arch` over `width` bits (no
    /// carry-in) with bit `i` of the operands arriving at `arrive_ps[i]` (a, b) and every output
    /// required at `required_ps`, mapped and timed alone as the selection does.
    ///
    /// # Errors
    /// The message of the failed map or timer.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::many_single_char_names,
        reason = "ps and fs"
    )]
    pub fn slack(
        &self,
        arch: AdderArch,
        width: usize,
        arrive_ps: &[(f64, f64)],
        required_ps: f64,
    ) -> Result<(f64, f64), String> {
        let want: Vec<Option<u32>> = (0..=width)
            .map(|k| {
                if k < width {
                    Some(u32::try_from(k).unwrap_or(0))
                } else {
                    None
                }
            })
            .collect();
        self.slack_of(arch, width, arrive_ps, required_ps, &want)
    }

    /// Like `slack`, with only the outputs `want` (`Some(bit)` a sum, `None` the carry out).
    ///
    /// # Errors
    /// The message of the failed map or timer.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::many_single_char_names,
        reason = "ps and fs"
    )]
    pub fn slack_of(
        &self,
        arch: AdderArch,
        width: usize,
        arrive_ps: &[(f64, f64)],
        required_ps: f64,
        want: &[Option<u32>],
    ) -> Result<(f64, f64), String> {
        let tk = TimingKnobs::default();
        let wk = WireKnobs::default();
        let truth = Truth::new(
            &self.libs,
            &self.lib,
            &self.opts,
            &tk,
            &wk,
            Some(&self.driver),
        )
        .ok_or_else(|| "the library has no inverter".to_owned())?;
        // The operand bits are the nodes 1.. of a scratch module: the leaf of bit i of a is
        // node 2 i + 1 and of b node 2 i + 2.
        #[allow(clippy::many_single_char_names, reason = "operand names of an adder")]
        let node = |k: usize| sc_bit::NodeId::new(u32::try_from(k).unwrap_or(u32::MAX));
        let a: Vec<Lit> = (0..width)
            .map(|i| Lit::new(node(2 * i + 1), false))
            .collect();
        let b: Vec<Lit> = (0..width)
            .map(|i| Lit::new(node(2 * i + 2), false))
            .collect();
        let arrive = |l: Lit| {
            let k = l.node().raw() as usize;
            let (x, y) = arrive_ps.get((k - 1) / 2).copied().unwrap_or((0.0, 0.0));
            ((if k % 2 == 1 { x } else { y }) * 1000.0).round() as Fs
        };
        let req = vec![(required_ps * 1000.0).round() as Fs; want.len()];
        let spec = Spec {
            a: &a,
            b: &b,
            cin: Lit::FALSE,
            want,
            arrive: &arrive,
            required: &req,
            load: &[],
        };
        let r = truth
            .rank(arch, &spec)
            .map_err(|d| d.message)?
            .ok_or_else(|| "a constant output".to_owned())?;
        Ok((r.0 as f64 / 1000.0, r.1))
    }
}
