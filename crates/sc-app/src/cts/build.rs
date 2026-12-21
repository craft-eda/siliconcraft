//! `cts.check` and `cts.build`: the checks before a build, the characterisation of the clock
//! cells through the timer, the trees of `sc-cts`, and the commit of the buffers, their
//! legalisation and the clock tree record in one transaction.
//!
//! The edit is a `sc_opt::BufferPlan` per tree applied by `sc_opt::apply` (the buffer edit API
//! of the optimiser): buffers by function, named and placed in plan order. The trees of one
//! level (the trees below gates first) are built in parallel with `sc_kernel::try_map` and
//! committed in tree order, so the result is the same at any thread count.

use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, PinId};
use sc_core::names::NameLookup;
use sc_ctree::{Adopted, ClockSource, ClockTreeRecord, Obj, Role};
use sc_cts::codes::{
    DONT_USE, GENERATED, KEPT_BUFFERS, KEPT_INVERTERS, LIMITS, NO_AREA, NO_CAP_LIMIT, NO_CELLS,
    NO_SINKS, NO_SLEW_LIMIT, NO_WIRE, NOT_A_BUFFER, NOTHING_TO_BUILD, REBUILT, UNCLOCKED,
    UNKNOWN_CELL,
};
use sc_cts::{BuildLimits, CellModel, CtsClusterKnobs, CtsKnobs, StageTable, Tabled, WireRc};
use sc_db::library::{FnVar, Function, Master, Repeater, SeqKind, Thresholds};
use sc_db::{Design, LibSet, MasterRef};
use sc_kernel::{Backend, Ctx};
use sc_timing::wire::unit_rc::{UnitRc, layer_range, routing_layers};
use sc_timing::{Timer, TimingKnobs, WireKnobs};

/// The cells of `cts.cells` as the library and the timer know them, weakest first.
pub(super) struct Cells {
    pub ids: Vec<LibCellId>,
    pub model: Tabled,
    /// Where the input pin is from the origin of the cell (orientation N).
    pub in_off: Vec<Point>,
    /// The input and output pin of each cell (indices of the pins of its master).
    pub pins: Vec<(u16, u16)>,
    /// Where the output pin is from the input pin (orientation N).
    pub out_off: Vec<Point>,
    /// The input slew of a gate in ps, and of every buffer whose driver the builders do not
    /// know yet: half the slew limit.
    pub char_slew_ps: f64,
}

/// What the checks found and what the build needs.
pub(super) struct Setup {
    /// Findings: errors, warnings and notes, in check order.
    pub findings: Vec<Diagnostic>,
    pub cells: Option<Cells>,
    pub lim: BuildLimits,
    pub adopted: Option<Adopted>,
    pub sources: Vec<ClockSource>,
    pub timer: Timer,
    /// Repeaters already on the trees.
    pub existing: u64,
    /// Register clock pins on no tree.
    pub unclocked: u64,
    /// The output pins of the inverters that stay for the clock sense of their sinks.
    pub kept: Vec<PinId>,
    /// The design has no clock tree to build (`CTS0018`).
    pub nothing: bool,
}

impl Setup {
    /// The first error of the findings.
    pub fn first_error(&self) -> Option<&Diagnostic> {
        self.findings
            .iter()
            .find(|d| d.severity() == sc_api::diag::Severity::Error)
    }
}

/// The unit RC of the clock nets per database unit, as the timer resolves it: the explicit
/// `wire.clock_*` pair, else the mean over `wire.clock_layer_range`, else the signal estimate
/// (explicit pair, else the mean over `wire.signal_layer_range`).
fn clock_rc(libs: &LibSet, wire: &WireKnobs) -> Result<WireRc, Diagnostic> {
    let layers = libs.layers();
    let clock_range = layer_range("wire.clock_layer_range", &wire.clock_layer_range)?;
    let signal_range = layer_range("wire.signal_layer_range", &wire.signal_layer_range)?;
    let clock = UnitRc::explicit(
        "clock",
        wire.clock_r_kohm_per_um,
        wire.clock_c_ff_per_um,
        clock_range.is_some(),
    )?;
    let unit = match (clock, clock_range) {
        (Some(u), _) => u,
        (None, Some(r)) => {
            UnitRc::from_layers(&routing_layers(layers, Some(r), "wire.clock_layer_range")?)?
        }
        (None, None) => match UnitRc::explicit(
            "signal",
            wire.signal_r_kohm_per_um,
            wire.signal_c_ff_per_um,
            signal_range.is_some(),
        )? {
            Some(u) => u,
            None => UnitRc::from_layers(&routing_layers(
                layers,
                signal_range,
                "wire.signal_layer_range",
            )?)?,
        },
    };
    let dbu = f64::from(libs.dbu_per_micron());
    let rc = WireRc {
        r: f64::midpoint(unit.h.0, unit.v.0) / dbu,
        c: f64::midpoint(unit.h.1, unit.v.1) / dbu,
    };
    if rc.r > 0.0 && rc.c > 0.0 {
        Ok(rc)
    } else {
        Err(Diagnostic::new(
            NO_WIRE,
            format!(
                "the clock wire has {} kOhm and {} fF per um",
                rc.r * dbu,
                rc.c * dbu
            ),
        ))
    }
}

/// A least-squares straight line `y = a + b x` through `pts`.
fn line(pts: &[(f64, f64)]) -> (f64, f64) {
    #[allow(clippy::cast_precision_loss, reason = "a handful of points")]
    let n = pts.len() as f64;
    let (sx, sy) = pts
        .iter()
        .fold((0.0, 0.0), |(a, b), &(x, y)| (a + x, b + y));
    let (mx, my) = (sx / n, sy / n);
    let (sxy, sxx) = pts.iter().fold((0.0, 0.0), |(a, b), &(x, y)| {
        (a + (x - mx) * (y - my), b + (x - mx) * (x - mx))
    });
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (my - b * mx, b)
}

/// The points of the characterisation: the load from 1/8 to all of the capacitance limit.
const FIT_POINTS: u32 = 8;
/// The input slews of the tables, as shares of the slew limit.
const TABLE_SLEWS: [f64; 8] = [0.0125, 0.0625, 0.125, 0.25, 0.5, 0.75, 1.0, 1.5];
/// The smallest load of the tables in fF; the loads double from there to the capacitance
/// limit, so a delay stage driving one buffer input is read near a point.
const TABLE_LOAD_MIN_FF: f64 = 1.0;
/// The rounds of the fixed point of the input slew of a characterisation point.
const FIX_ROUNDS: u32 = 4;

/// The table of cell `id`: the timer's delay and output slew of the cell driving a lumped load
/// on the active edge (the rising output, which clocks the registers of a tree of buffers), and
/// the worse output slew of the two edges for the limits, at the slews of `TABLE_SLEWS` and the
/// loads from `TABLE_LOAD_MIN_FF` doubling to the capacitance limit `cap`.
fn built_table(
    timer: &Timer,
    id: LibCellId,
    cap: f64,
    max_slew: f64,
) -> Result<StageTable, Diagnostic> {
    let at = Point { x: 0, y: 0 };
    let mut loads = Vec::new();
    let mut c = TABLE_LOAD_MIN_FF;
    while c < cap {
        loads.push(c);
        c *= 2.0;
    }
    loads.push(cap);
    let slews: Vec<f64> = TABLE_SLEWS.iter().map(|f| f * max_slew).collect();
    let mut table = StageTable {
        delay: Vec::with_capacity(slews.len() * loads.len()),
        slew: Vec::with_capacity(slews.len() * loads.len()),
        worst_slew: Vec::with_capacity(slews.len() * loads.len()),
        slews,
        loads,
    };
    let calc = timer.stage_calc(sc_timing::Scenario(0), sc_timing::stage::StageWire::Lumped)?;
    let rise = sc_timing::types::Rf::Rise.idx();
    for &s_in in &table.slews {
        for &c in &table.loads {
            let d = calc.stage_detail(
                id,
                at,
                &[sc_timing::stage::StageSink {
                    at,
                    cap_ff: c,
                    pin: None,
                }],
                s_in,
            )?;
            table.delay.push(d.delay_ps[rise]);
            table.slew.push(d.out_slew_ps[rise]);
            table.worst_slew.push(d.est().worst_slew_ps);
        }
    }
    Ok(table)
}

/// The cells of `cts.cells` with their limits, and the slew limit.
#[allow(clippy::too_many_lines, reason = "one check per finding, in order")]
fn cells(
    libs: &LibSet,
    timer: &Timer,
    k: &CtsKnobs,
    wire: WireRc,
    steiner: sc_steiner::SteinerKnobs,
    findings: &mut Vec<Diagnostic>,
) -> Result<Option<(Cells, f64)>, Diagnostic> {
    if k.cells.is_empty() {
        findings.push(Diagnostic::new(
            NO_CELLS,
            "`cts.cells` is empty: name the clock buffers clock tree synthesis may use",
        ));
        return Ok(None);
    }
    let rules = &libs
        .libs
        .first()
        .map(|l| l.library.design_rules)
        .unwrap_or_default();
    let mut ok = true;
    let mut found: Vec<(LibCellId, u16, u16, f64, f64)> = Vec::new();
    let mut lib_slew: Option<(f64, String)> = None;
    for name in &k.cells {
        let Some(id) = libs.cell(name) else {
            findings.push(Diagnostic::new(
                UNKNOWN_CELL,
                format!("`cts.cells` names `{name}`, which is no cell of the library set"),
            ));
            ok = false;
            continue;
        };
        let m = libs.master(id);
        let rep = m.repeater();
        let timing = timer.buffer_timing(sc_timing::Scenario(0), id);
        let (Some(rep), Some(_)) = (rep, timing) else {
            findings.push(Diagnostic::new(
                NOT_A_BUFFER,
                format!("`{name}` of `cts.cells` is not a buffer for the timer (one input, one output, one positive unate arc)"),
            ));
            ok = false;
            continue;
        };
        if rep.kind != Repeater::Buffer {
            findings.push(Diagnostic::new(
                NOT_A_BUFFER,
                format!("`{name}` of `cts.cells` is an inverter; the builder inserts buffers only"),
            ));
            ok = false;
            continue;
        }
        if m.dont_use {
            findings.push(Diagnostic::new(
                DONT_USE,
                format!("`{name}` of `cts.cells` is marked `dont_use` in its library"),
            ));
            ok = false;
        }
        let Some(area) = m.area_um2 else {
            findings.push(Diagnostic::new(
                NO_AREA,
                format!("`{name}` of `cts.cells` has no area in its library"),
            ));
            ok = false;
            continue;
        };
        let out = &m.pins[usize::from(rep.output)];
        let Some(cap) = out.max_cap_ff.or(rules.max_cap_ff) else {
            findings.push(Diagnostic::new(
                NO_CAP_LIMIT,
                format!("`{name}` of `cts.cells` has no `max_capacitance` on its output and the library no default"),
            ));
            ok = false;
            continue;
        };
        let slew = out
            .max_transition_ps
            .map(|v| (v, format!("Liberty `max_transition` of `{name}`")))
            .or_else(|| {
                rules
                    .max_transition_ps
                    .map(|v| (v, "the library `default_max_transition`".to_owned()))
            });
        if let Some((v, src)) = slew
            && lib_slew.as_ref().is_none_or(|(w, _)| v < *w)
        {
            lib_slew = Some((v, src));
        }
        found.push((id, rep.input, rep.output, cap, area));
    }
    let knob = (k.max_slew_ps >= 0.0).then_some(k.max_slew_ps);
    let slew = match (knob, lib_slew) {
        (Some(v), Some((l, src))) if l < v => Some((l, src)),
        (Some(v), _) => Some((v, "`cts.max_slew_ps`".to_owned())),
        (None, l) => l,
    };
    let Some((max_slew, slew_src)) = slew else {
        findings.push(Diagnostic::new(
            NO_SLEW_LIMIT,
            "the clock nets have no slew limit: `cts.max_slew_ps` is unset and the library gives no `max_transition` for the clock cells",
        ));
        return Ok(None);
    };
    if !ok {
        return Ok(None);
    }
    // The characterisation: delay and output slew as straight lines in the load, fitted to the
    // timer's tables (a lumped load at the output pin). The input slew of each load point is
    // the cell's own output slew at that load, a fixed point of `FIX_ROUNDS` rounds from half
    // the slew limit: the slew along a path of like stages. A gate input takes half the slew
    // limit.
    let char_slew = max_slew / 2.0;
    // The wire slew of the model is measured at the input pin of a buffer, between the slew
    // thresholds of that pin: its own, else those of its library (a cell of a further Liberty
    // file carries those of its file on its pins).
    let rise_span = |id: LibCellId, input: u16| {
        // The libraries of the set number their masters one after the other.
        let mut first = 0_usize;
        let mut lib = Thresholds::default();
        for l in &libs.libs {
            let end = first + l.library.masters.len();
            if (first..end).contains(&(id.raw() as usize)) {
                lib = l.library.thresholds;
                break;
            }
            first = end;
        }
        let p = libs.master(id).pins[usize::from(input)].thresholds;
        (
            p.slew_lower_rise_pct.unwrap_or(lib.slew_lower_rise_pct),
            p.slew_upper_rise_pct.unwrap_or(lib.slew_upper_rise_pct),
        )
    };
    let spans: Vec<(f64, f64)> = found.iter().map(|f| rise_span(f.0, f.1)).collect();
    let (lo_pct, hi_pct) = spans.first().copied().unwrap_or((20.0, 80.0));
    if spans.iter().any(|s| *s != (lo_pct, hi_pct)) {
        let names: Vec<String> = found
            .iter()
            .zip(&spans)
            .map(|(f, s)| format!("{} {}/{}", libs.master(f.0).name, s.0, s.1))
            .collect();
        findings.push(Diagnostic::new(
            sc_cts::codes::SLEW_THRESHOLDS_DIFFER,
            format!(
                "the cells of `cts.cells` have other slew thresholds ({}); the wire slew takes those of the first cell",
                names.join(", ")
            ),
        ));
    }
    let lo = lo_pct / 100.0;
    let hi = hi_pct / 100.0;
    let slew_k = if hi > lo && hi < 1.0 {
        ((1.0 - lo) / (1.0 - hi)).ln()
    } else {
        1.0
    };
    let at = Point { x: 0, y: 0 };
    let mut models = Vec::with_capacity(found.len());
    for &(id, input, output, cap, area) in &found {
        let in_cap = timer
            .buffer_timing(sc_timing::Scenario(0), id)
            .map_or(0.0, |b| b.in_cap_ff);
        let mut dl = Vec::new();
        let mut sl = Vec::new();
        for i in 1..=FIT_POINTS {
            let c = cap * f64::from(i) / f64::from(FIT_POINTS);
            let mut s_in = char_slew;
            let mut e = timer.stage_estimate(
                sc_timing::Scenario(0),
                id,
                at,
                &[sc_timing::stage::StageSink {
                    at,
                    cap_ff: c,
                    pin: None,
                }],
                s_in,
                true,
            )?;
            for _ in 1..FIX_ROUNDS {
                s_in = e.worst_slew_ps;
                e = timer.stage_estimate(
                    sc_timing::Scenario(0),
                    id,
                    at,
                    &[sc_timing::stage::StageSink {
                        at,
                        cap_ff: c,
                        pin: None,
                    }],
                    s_in,
                    true,
                )?;
            }
            dl.push((c, e.delay_ps));
            sl.push((c, e.worst_slew_ps));
        }
        let (d0, r) = line(&dl);
        let (s0, rs) = line(&sl);
        let table = built_table(timer, id, cap, max_slew)?;
        let m = libs.master(id);
        models.push((
            CellModel {
                name: m.name.clone(),
                in_cap_ff: in_cap,
                in_pin: Some((id, input)),
                d0_ps: d0,
                r_kohm: r,
                s0_ps: s0,
                rs_kohm: rs,
                max_cap_ff: cap,
                area_um2: area,
                width_dbu: i64::from(m.size.x),
            },
            id,
            sc_timing::stage::pin_offset(m, usize::from(input)),
            table,
            (input, output),
            sc_timing::stage::pin_offset(m, usize::from(output)),
        ));
    }
    // Weakest first: the steepest delay in the load, ties by name.
    models.sort_by(|a, b| {
        b.0.r_kohm
            .total_cmp(&a.0.r_kohm)
            .then_with(|| a.0.name.cmp(&b.0.name))
    });
    let mut text = format!(
        "slew limit {max_slew} ps ({slew_src}), stage share {}, clock wire {} kOhm and {} fF per um; cells at their own slew as input slew:",
        k.limit_share,
        wire.r * f64::from(libs.dbu_per_micron()),
        wire.c * f64::from(libs.dbu_per_micron())
    );
    for (c, ..) in &models {
        let _ = write!(
            text,
            " `{}` in {:.3} fF, limit {:.1} fF, delay {:.2} + {:.3} C ps, slew {:.2} + {:.3} C ps;",
            c.name, c.in_cap_ff, c.max_cap_ff, c.d0_ps, c.r_kohm, c.s0_ps, c.rs_kohm
        );
    }
    findings.push(Diagnostic::new(LIMITS, text));
    Ok(Some((
        Cells {
            ids: models.iter().map(|m| m.1).collect(),
            in_off: models.iter().map(|m| m.2).collect(),
            pins: models.iter().map(|m| m.4).collect(),
            out_off: models
                .iter()
                .map(|m| Point {
                    x: m.5.x - m.2.x,
                    y: m.5.y - m.2.y,
                })
                .collect(),
            char_slew_ps: char_slew,
            model: Tabled {
                wire,
                tables: models.iter().map(|m| m.3.clone()).collect(),
                cells: models.into_iter().map(|m| m.0).collect(),
                slew_k,
                in_slew_ps: char_slew,
                steiner: Some(steiner),
            },
        },
        max_slew,
    )))
}

/// The pins of the clock and enable conditions of a register or latch master.
fn clock_pins(m: &sc_db::library::Master) -> Vec<usize> {
    let Some(seq) = &m.seq else { return Vec::new() };
    if seq.kind == SeqKind::ClockGate {
        return Vec::new();
    }
    let mut out = Vec::new();
    for f in [&seq.clocked_on, &seq.clocked_on_also]
        .into_iter()
        .flatten()
    {
        if let Function::TruthTable { vars, .. } = f {
            for v in vars {
                if let FnVar::Pin(i) = v {
                    out.push(usize::from(*i));
                }
            }
        }
    }
    out
}

/// The library master of the cell of `pin`, the pin's index in it and the instance; `None`
/// for a pin of a module instance or a pin the master does not name.
pub(super) fn master_pin(d: &Design, pin: PinId) -> Option<(&Master, usize, InstId)> {
    if pin.raw() >= d.pins.len() {
        return None;
    }
    let inst = *d.pins.inst.get(pin.raw());
    if inst.raw() >= d.insts.len() {
        return None;
    }
    let MasterRef::LibCell(cell) = d.insts.master.get(inst.raw()).to_owned() else {
        return None;
    };
    let libs = d.libs.as_deref()?;
    if cell.raw() >= libs.cell_count() {
        return None;
    }
    let m = libs.master(cell);
    let name = d.name(*d.pins.port.get(pin.raw()));
    let ix = m.pins.iter().position(|p| p.name == name)?;
    Some((m, ix, inst))
}

/// Register clock pins that no tree of `rec` reaches: the count and the first names. One pass
/// over the pins of the design (a check, run once per command).
fn unclocked(d: &Design, rec: &ClockTreeRecord) -> (u64, Vec<String>) {
    let mut count = 0;
    let mut first = Vec::new();
    for p in 0..d.pins.len() {
        let pin = PinId::new(p);
        if !d.pins.is_alive(pin) {
            continue;
        }
        let Some((m, ix, _)) = master_pin(d, pin) else {
            continue;
        };
        if clock_pins(m).contains(&ix) && rec.find(Obj::Pin(pin)).is_none() {
            count += 1;
            if first.len() < 5 {
                first.push(sc_ctree::netlist::obj_name(d, Obj::Pin(pin)));
            }
        }
    }
    (count, first)
}

/// Runs the checks of `cts.check` and `cts.build` on the committed design.
#[allow(clippy::too_many_lines, reason = "the checks in order")]
pub(super) fn setup(ctx: &mut Ctx) -> Result<Setup, Diagnostic> {
    ctx.env.backend("sta", &[Backend::Cpu])?;
    let k = CtsKnobs::from_values(&ctx.env.knobs)?;
    let ck = CtsClusterKnobs::from_values(&ctx.env.knobs)?;
    let mut tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    // The checks and the characterisation need no wires (stage estimates are lumped), and the
    // characterisation reads the Liberty tables, whatever delay mode the flow times in: the
    // gain mode puts an ideal tree on a net above its gain target.
    "none".clone_into(&mut tk.wire);
    "correlate".clone_into(&mut tk.delay_calc);
    let wire = WireKnobs::from_values(&ctx.env.knobs)?;
    let snap = ctx.db.snapshot();
    let (timer, notes) = Timer::new(&snap, &tk, &wire, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    let mut findings = Vec::new();
    let libs = snap.design.libs.clone().ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
    })?;
    let rc = clock_rc(&libs, &wire)?;
    // The stage wire of the builders is the tree of the two Prim-Dijkstra knobs, whatever
    // `timing.estimate_tree` says: the build is a decision, not an estimate. The tables of
    // FLUTE load once.
    sc_steiner::Lut::load()?;
    let steiner = sc_timing::wire::pd_knobs(&tk);
    let cells = cells(&libs, &timer, &k, rc, steiner, &mut findings)?;
    let sources = super::sources_of(&snap, &timer);
    let user = super::record_of(ctx).user_arc();
    let mut existing = 0;
    let mut unclocked_count = 0;
    let mut kept = Vec::new();
    let mut nothing = false;
    // A design with no register clock pin: one pass, only on the paths that find no tree.
    let no_registers = || unclocked(&snap.design, &ClockTreeRecord::default()).0 == 0;
    let nothing_note = || {
        Diagnostic::new(
            NOTHING_TO_BUILD,
            "the design has no register or latch clock pin and no clock reaches a sink: there is no clock tree to build",
        )
    };
    let adopted = match sc_ctree::adopt_to_rebuild(&snap.design, &sources, user) {
        Ok((mut a, stay)) => {
            findings.append(&mut a.notes);
            for c in &timer.resolved().clocks {
                let on_tree = a
                    .record
                    .trees()
                    .iter()
                    .any(|t| t.meta().clocks.contains(&c.name));
                if c.generated.is_some() && on_tree {
                    findings.push(Diagnostic::new(
                        GENERATED,
                        format!(
                            "generated clock `{}` gets its own tree from its source pin; it is not balanced against its master",
                            c.name
                        ),
                    ));
                }
            }
            // A buffer the flow marks keep is a boundary buffer of a pin that a constraint
            // names; any other repeater that stays is an inverter.
            let d = &snap.design;
            let (buffers, inverters): (Vec<PinId>, Vec<PinId>) = stay
                .iter()
                .partition(|&&p| d.insts.keep_of(*d.pins.inst.get(p.raw())));
            let first = |pins: &[PinId]| -> String {
                pins.iter()
                    .take(5)
                    .map(|&p| sc_ctree::netlist::obj_name(d, Obj::Pin(p)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            if !inverters.is_empty() {
                findings.push(Diagnostic::new(
                    KEPT_INVERTERS,
                    format!(
                        "{} inverters stay on the clock trees, for the clock sense of the sinks behind them; first outputs: {}",
                        inverters.len(),
                        first(&inverters)
                    ),
                ));
            }
            if !buffers.is_empty() {
                let n = buffers.len();
                findings.push(Diagnostic::new(
                    KEPT_BUFFERS,
                    format!(
                        "{n} {} marked keep stay{} on the clock trees as gates (the boundary buffers of pins that constraints name); first outputs: {}",
                        if n == 1 { "buffer" } else { "buffers" },
                        if n == 1 { "s" } else { "" },
                        first(&buffers)
                    ),
                ));
            }
            kept = stay;
            let mut sinks = 0u64;
            for t in a.record.trees() {
                for i in 0..t.len() {
                    match t.role(i) {
                        Role::Sink | Role::Gate => sinks += 1,
                        r if r.is_repeater() => existing += 1,
                        _ => {}
                    }
                }
            }
            if sinks == 0 {
                if no_registers() {
                    nothing = true;
                    findings.push(nothing_note());
                } else {
                    findings.push(Diagnostic::new(
                        NO_SINKS,
                        "the clocks of the constraints reach no register, gate or port",
                    ));
                }
            }
            if existing > 0 {
                findings.push(Diagnostic::new(
                    REBUILT,
                    format!("{existing} buffers and inverters on the clock trees are taken out and built again"),
                ));
            }
            let (n, first) = unclocked(&snap.design, &a.record);
            unclocked_count = n;
            if n > 0 {
                findings.push(Diagnostic::new(
                    UNCLOCKED,
                    format!(
                        "{n} register clock pins are on no clock tree; first: {}",
                        first.join(", ")
                    ),
                ));
            }
            Some(a)
        }
        Err(e)
            if (e.code() == sc_ctree::codes::NO_CLOCK
                || e.code() == sc_ctree::codes::ONLY_OUTPUT_PORTS)
                && no_registers() =>
        {
            nothing = true;
            findings.push(nothing_note());
            None
        }
        Err(e) => {
            findings.push(e);
            None
        }
    };
    let (cells, max_slew) = match cells {
        Some((c, s)) => (Some(c), s),
        None => (None, 0.0),
    };
    let dbu = f64::from(libs.dbu_per_micron());
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a length in DBU of a design"
    )]
    let um = |v: f64| (v * dbu).round() as i64;
    let lim = BuildLimits {
        max_slew_ps: max_slew,
        share: k.limit_share,
        skew_bound_ps: k.skew_target_ps,
        cluster_size: usize::try_from(ck.size).unwrap_or(usize::MAX),
        cluster_diameter_dbu: um(ck.diameter_um),
        max_detour_dbu: um(k.max_detour_um),
    };
    Ok(Setup {
        findings,
        cells,
        lim,
        adopted,
        sources,
        timer,
        existing,
        unclocked: unclocked_count,
        kept,
        nothing,
    })
}
