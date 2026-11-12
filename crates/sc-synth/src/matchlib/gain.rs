//! Gain-based cell classes (Hu, Watanabe, Kondratyev and Marek-Sadowska, "Gain-based technology
//! mapping for discrete-size cell libraries", DAC 2003, sections 2.1 to 2.3, p. 575; key `hu03`).
//!
//! A [`GainLib`] reads one [`Library`] and gives, for each cell type,
//! one [`GainClass`]:
//!
//! - Section 2.1: the delay of a cell is `d = e*g + p` (EQ1, after Sutherland and Sproull), with
//!   `g = C_out / C_in` (EQ2). `e` and `p` are the linear part of the Liberty delay in `g` at a
//!   target input slew, the worst of the rising and falling output and the worst input. Here
//!   they come from the delay fit of each arc (`Fit::at_slew`, which holds the line `p + g*h`
//!   at one input slew); nothing is fitted again. `e` is the largest slope over the arcs and `p` the
//!   largest intercept over all arcs and both edges, taken separately.
//! - Section 2.2: the global gain `G` is set with respect to the inverter of the library, so
//!   every cell has the target gain `g = G * e_inv / e` (EQ3) and the maximum load
//!   `l = C_in * g` (EQ4); the delay at `g` is EQ1. The class takes its `e` and `p` as the
//!   worst of its members, and `e_inv` is the worst `e` over the classes of the inverter function.
//! - Section 2.3: a gain-based cell is `(f, d, C, C_IN, C_L)`: the function `f`, the delay `d`
//!   (the worst over the members, which bounds every member), the cells `C` and their input
//!   capacitances `C_IN` and maximum loads `C_L` in ascending order. One class stands for one
//!   cell type: the truth table of the single output in the variable order of the cell (the
//!   pin order) together with the Liberty `cell_footprint`, because cells of one function can
//!   differ in structure (a two-stage inverter next to a plain one) and Hu splits a type whose
//!   members differ (p. 575). A cell without a footprint is a class of its own (`SYN0436`).
//!   The input capacitance of a cell is its smallest pin capacitance, so `C_in * g` keeps every
//!   pin within the gain `g` that the worst `e` allows. Because `g` is one value per class, `C_L = g * C_IN`, so the two lists have
//!   the same member order and index `j` names one cell.
//!
//! The input slew is not given by Hu (p. 575: it "can be user-defined"). Here it is the output
//! slew that the inverters produce at gain `G`: the slew fit of the library is
//! `s_out = f + g*h` with no input-slew term, so the fixed point of "stages at gain `G` pass
//! their slew on" is closed-form, the worst over the usable inverters and both edges of
//! `f + g*G` ([`target_slew_ps`]); this is our reading of p. 575, not Hu's.
//!
//! Cells that `map.gain_exclude` names ([`GainExclude`]) are in no class: Hu splits a type
//! whose members differ in `e` and `p` (clock inverters, p. 575), and the kit lists them
//! instead. The spread of `e` and `p` of each class is reported ([`Spread`]). The per-cell
//! work runs on `sc_kernel::try_map`, results in master order, so the output is identical at
//! any thread count; the memory is the cell records.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues};
use sc_core::id::LibCellId;
use sc_db::library::{
    ArcKind, FnVar, Function, Library, Master, MasterClass, PinDirection, PinUse, Repeater,
};
use sc_io::glob::Pattern;

use super::dont_use::{DontUse, usable};
use crate::codes::{
    SYN0428, SYN0429, SYN0430, SYN0431, SYN0432, SYN0433, SYN0434, SYN0435, SYN0436,
};

/// The compiled patterns of `map.gain_exclude`; each matches the whole cell name.
#[derive(Clone, Debug, Default)]
pub struct GainExclude {
    patterns: Vec<Pattern>,
}

impl GainExclude {
    /// No pattern: no cell is left out for its name.
    #[must_use]
    pub fn none() -> GainExclude {
        GainExclude::default()
    }

    /// Compiles the patterns of the knob.
    ///
    /// # Errors
    /// `SYN0433` for each pattern that is empty or ends in a lone `\`.
    pub fn new(globs: &[String]) -> Result<GainExclude, Vec<Diagnostic>> {
        let mut patterns = Vec::with_capacity(globs.len());
        let mut diags = Vec::new();
        for (i, g) in globs.iter().enumerate() {
            match invalid(g) {
                Some(why) => diags.push(
                    Diagnostic::new(
                        SYN0433,
                        format!(
                            "entry {i} of `map.gain_exclude`, `{g}`, is not a valid pattern: {why}"
                        ),
                    )
                    .with_payload(serde_json::json!({ "index": i, "pattern": g })),
                ),
                None => patterns.push(Pattern::parse(g)),
            }
        }
        if diags.is_empty() {
            Ok(GainExclude { patterns })
        } else {
            Err(diags)
        }
    }

    /// Reads the knob `map.gain_exclude` from resolved knob values.
    ///
    /// # Errors
    /// `API0003` when the knob has no value or not a list, else the errors of
    /// [`GainExclude::new`].
    pub fn from_knobs(values: &KnobValues) -> Result<GainExclude, Vec<Diagnostic>> {
        let name = "map.gain_exclude";
        match values.get(name) {
            Some(KnobValue::List(l)) => GainExclude::new(l),
            Some(_) => Err(vec![Diagnostic::new(
                sc_api::diag::API0003,
                format!("knob `{name}` has a value of the wrong type"),
            )]),
            None => Err(vec![Diagnostic::new(
                sc_api::diag::API0003,
                format!("knob `{name}` has no value"),
            )]),
        }
    }

    /// Whether a pattern matches the whole cell name.
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        // The budget cannot run out in practice; running out would count as no match.
        let mut steps = u64::MAX;
        self.patterns
            .iter()
            .any(|p| p.matches(name, &mut steps) == Some(true))
    }
}

fn invalid(g: &str) -> Option<&'static str> {
    if g.is_empty() {
        return Some("it is empty");
    }
    let mut chars = g.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.next().is_none() {
            return Some("it ends in a lone `\\`");
        }
    }
    None
}

/// EQ3 (Hu p. 575): the target gain `g = G * e_inv / e` of a cell of effort delay `e`, so that
/// every cell has the effort delay `G * e_inv`.
#[must_use]
pub fn target_gain(global_gain: f64, e_inv: f64, e: f64) -> f64 {
    global_gain * e_inv / e
}

/// EQ4 (Hu p. 575): the maximum load `l = C_in * g` in fF of a cell of input capacitance
/// `c_in_ff` at the target gain `g`.
#[must_use]
pub fn max_load_ff(c_in_ff: f64, g: f64) -> f64 {
    c_in_ff * g
}

/// EQ1 (Hu p. 575): the delay `d = e*g + p` in ps at gain `g`.
#[must_use]
pub fn delay_ps(e: f64, g: f64, p: f64) -> f64 {
    e * g + p
}

/// One cell of a class.
#[derive(Clone, Debug, PartialEq)]
pub struct GainCell {
    /// The cell, an index into `Library::masters`.
    pub cell: LibCellId,
    /// Effort delay `e` in ps: the slope in gain of its worst arc, at the target slew.
    pub e: f64,
    /// Parasitic delay `p` in ps: the largest intercept over its arcs and edges, at the target
    /// slew.
    pub p: f64,
    /// The input capacitance `C_in` in fF: the smallest over the input pins with an arc. The
    /// stage gain of an arc is its load over the capacitance of its own pin, so the load
    /// `C_in * g` of EQ4 keeps every pin within the gain `g` that the worst `e` allows.
    pub c_in_ff: f64,
}

/// The smallest and largest `e` and `p` over the members of a class, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    /// Smallest `e`.
    pub e_min: f64,
    /// Largest `e`.
    pub e_max: f64,
    /// Smallest `p`.
    pub p_min: f64,
    /// Largest `p`.
    pub p_max: f64,
}

impl Spread {
    /// `e_max / e_min`: 1 when all members have one `e`.
    #[must_use]
    pub fn e_ratio(&self) -> f64 {
        self.e_max / self.e_min
    }
}

/// A gain-based cell (Hu section 2.3, p. 575): the cells of one type with their gains and
/// loads.
#[derive(Clone, Debug, PartialEq)]
pub struct GainClass {
    /// The number of inputs of the function.
    pub inputs: u8,
    /// The truth table of the single output over the inputs, in the pin order of the cell.
    pub bits: u64,
    /// The Liberty cell footprint of the members; `None` for a cell without one, which is a
    /// class of its own.
    pub footprint: Option<String>,
    /// The `e` of the class: the worst over its members.
    pub e: f64,
    /// The `p` of the class: the worst over its members.
    pub p: f64,
    /// The target gain `g` of the class (EQ3, from the class `e`).
    pub gain: f64,
    /// The delay `d` of the class: the worst member delay at `gain` (EQ1).
    pub delay_ps: f64,
    /// The members, ascending by `C_in` (ties by cell id).
    pub members: Vec<GainCell>,
    /// `C_IN` in fF, ascending, member by member.
    pub c_in_ff: Vec<f64>,
    /// `C_L` in fF, member by member: `gain * C_IN` (EQ4), so ascending too.
    pub c_l_ff: Vec<f64>,
    /// The spread of `e` and `p` over the members.
    pub spread: Spread,
}

/// The gain-based classes of one library at one global gain.
#[derive(Clone, Debug)]
pub struct GainLib {
    /// The global gain `G`.
    pub global_gain: f64,
    /// The target input slew in ps ([`target_slew_ps`]).
    pub target_slew_ps: f64,
    /// The `e` of the inverter class, in ps.
    pub e_inv: f64,
    /// The classes, ascending by `(inputs, bits)`.
    pub classes: Vec<GainClass>,
    /// The notes of cells left out (`SYN0431`, `SYN0432`, `SYN0435`, and `SYN0436` for a cell kept in a class of its own), in master order.
    pub notes: Vec<Diagnostic>,
}

/// What a cell is for the classes.
/// The key of a class: inputs, truth table, 0 and the footprint or 1 and the cell name.
type ClassKey = (u8, u64, u8, String);

enum Outcome {
    In(ClassKey, GainCell, Option<Diagnostic>),
    Left(Diagnostic),
}

/// The function of the single signal output of a usable combinational cell: `(inputs, bits,
/// output pin)`. `None` for a cell that has another shape.
fn single_output(m: &Master) -> Option<(u8, u64, u16)> {
    if m.seq.is_some() || m.class != MasterClass::Core {
        return None;
    }
    let mut out = None;
    for (i, p) in m.pins.iter().enumerate() {
        if p.use_ != PinUse::Signal {
            continue;
        }
        match p.direction {
            PinDirection::Output => {
                if out.is_some() {
                    return None;
                }
                out = Some(i);
            }
            PinDirection::Inout => return None,
            _ => {}
        }
    }
    let i = out?;
    let pin = &m.pins[i];
    if pin.three_state.is_some() {
        return None;
    }
    let Some(Function::TruthTable { vars, bits }) = &pin.function else {
        return None;
    };
    if vars.is_empty() || !vars.iter().all(|v| matches!(v, FnVar::Pin(_))) {
        return None;
    }
    let k = u8::try_from(vars.len()).ok()?;
    let mask = if k >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << k)) - 1
    };
    Some((k, bits & mask, u16::try_from(i).ok()?))
}

/// The cells that may be in a class: usable, not excluded, a single-output combinational
/// function. Index in master order.
fn eligible<'a>(
    lib: &'a Library,
    dont_use: &DontUse,
    exclude: &GainExclude,
) -> Vec<(usize, &'a Master, u8, u64, u16)> {
    lib.masters
        .iter()
        .enumerate()
        .filter(|(_, m)| usable(m, dont_use) && !exclude.matches(&m.name))
        .filter_map(|(i, m)| single_output(m).map(|(k, b, y)| (i, m, k, b, y)))
        .collect()
}

/// The target input slew in ps (our reading of Hu p. 575, see the module doc): the worst
/// over `inverters` and both output edges of the output slew `f + g*G` of the fitted line at
/// gain `G`. For an inverter the gain of its own input is `G`.
///
/// # Errors
/// `SYN0429` without an inverter; `SYN0430` for an inverter with an arc that has a delay fit
/// for an edge and no slew fit for it, or no fit at all.
pub fn target_slew_ps(
    lib: &Library,
    inverters: &[&Master],
    global_gain: f64,
) -> Result<f64, Diagnostic> {
    let mut worst: Option<f64> = None;
    for m in inverters {
        let Some(pins) = m.repeater().filter(|r| r.kind == Repeater::Inverter) else {
            continue;
        };
        for a in &m.arcs {
            if a.kind != ArcKind::Combinational || a.from != pins.input || a.to != pins.output {
                continue;
            }
            let fit = a.fit.as_deref();
            for (edge, delay, slew) in [
                (
                    "rise",
                    fit.and_then(|f| f.rise.as_ref()),
                    fit.and_then(|f| f.rise_slew.as_ref()),
                ),
                (
                    "fall",
                    fit.and_then(|f| f.fall.as_ref()),
                    fit.and_then(|f| f.fall_slew.as_ref()),
                ),
            ] {
                match (delay, slew) {
                    (_, Some(s)) => {
                        let v = s.slew_ps(global_gain);
                        worst = Some(worst.map_or(v, |w| w.max(v)));
                    }
                    (Some(_), None) => {
                        return Err(Diagnostic::new(
                            SYN0430,
                            format!(
                                "inverter `{}` has a delay fit for the {edge} output but no slew fit for it",
                                m.name
                            ),
                        )
                        .with_payload(serde_json::json!({ "cell": m.name, "edge": edge })));
                    }
                    (None, None) => {}
                }
            }
            if fit.is_none() {
                return Err(Diagnostic::new(
                    SYN0430,
                    format!("inverter `{}` has an arc with no delay or slew fit", m.name),
                )
                .with_payload(serde_json::json!({ "cell": m.name })));
            }
        }
    }
    worst.ok_or_else(|| {
        Diagnostic::new(
            SYN0429,
            format!(
                "library `{}` has no usable inverter with an arc and a slew fit",
                lib.name
            ),
        )
    })
}

/// `e`, `p` and `C_in` of a cell at the target slew, or the note that leaves it out.
fn characterise(m: &Master, y: u16, slew_ps: f64) -> Result<GainCell, Diagnostic> {
    characterise_arcs(m, y, slew_ps, false)
}

/// [`characterise`] that also reads the clock-to-output arcs of a cell when `edge` is set, for
/// the output of a register.
fn characterise_arcs(m: &Master, y: u16, slew_ps: f64, edge: bool) -> Result<GainCell, Diagnostic> {
    let mut e: Option<f64> = None;
    let mut p: Option<f64> = None;
    // The smallest pin capacitance over the arcs, or the first pin that has none.
    let mut cap: Option<(f64, u16)> = None;
    for a in &m.arcs {
        let kind_ok = a.kind == ArcKind::Combinational
            || (edge && matches!(a.kind, ArcKind::RisingEdge | ArcKind::FallingEdge));
        if !kind_ok || a.to != y {
            continue;
        }
        let Some(fit) = a.fit.as_deref() else {
            continue;
        };
        let pin_cap = m.gain_cap_ff(a.from);
        let bad = |v: f64| v.is_nan() || v <= 0.0;
        if cap.is_none_or(|(w, _)| !bad(w) && (bad(pin_cap) || pin_cap < w)) {
            cap = Some((pin_cap, a.from));
        }
        for f in [&fit.rise, &fit.fall].into_iter().flatten() {
            let line = f.at_slew(slew_ps);
            // A number beats a NaN, so the order of the arcs does not decide.
            if e.is_none_or(|w| line.g_ps > w || w.is_nan()) {
                e = Some(line.g_ps);
            }
            if p.is_none_or(|w| line.p_ps > w || w.is_nan()) {
                p = Some(line.p_ps);
            }
        }
    }
    let (Some(e), Some(p), Some((c_in_ff, from))) = (e, p, cap) else {
        return Err(Diagnostic::new(
            SYN0432,
            format!(
                "cell `{}` is left out of the gain classes: no arc has a delay fit",
                m.name
            ),
        )
        .with_payload(serde_json::json!({ "cell": m.name })));
    };
    // `!(e > 0.0)` also catches a NaN.
    #[allow(
        clippy::neg_cmp_op_on_partial_ord,
        reason = "a NaN must be left out too"
    )]
    if !(e > 0.0) || !p.is_finite() {
        return Err(Diagnostic::new(
            SYN0431,
            format!(
                "cell `{}` is left out of the gain classes: its effort delay is {e} ps (parasitic delay {p} ps)",
                m.name
            ),
        )
        .with_payload(serde_json::json!({ "cell": m.name, "e_ps": e, "p_ps": p })));
    }
    if c_in_ff.is_nan() || c_in_ff <= 0.0 {
        let pin = m
            .pins
            .get(usize::from(from))
            .map_or("?", |p| p.name.as_str());
        return Err(Diagnostic::new(
            SYN0435,
            format!(
                "cell `{}` is left out of the gain classes: its input pin `{pin}` has no capacitance",
                m.name
            ),
        )
        .with_payload(serde_json::json!({ "cell": m.name, "pin": pin })));
    }
    Ok(GainCell {
        cell: LibCellId::new(0),
        e,
        p,
        c_in_ff,
    })
}

impl GainLib {
    /// Builds the classes of `lib` at global gain `global_gain`: the target slew from the
    /// inverters, `e`, `p` and `C_in` of each usable cell that no pattern excludes, one class
    /// per cell type, `e_inv` from the inverter class, then EQ3, EQ4 and EQ1 per class.
    ///
    /// Memory: the records of the cells, in parallel per cell; the output is the same at any
    /// thread count.
    ///
    /// # Errors
    /// `SYN0434` for a global gain that is not positive and finite; `SYN0428` for a library
    /// without a reference slew; `SYN0429` and `SYN0430` from [`target_slew_ps`], and `SYN0429`
    /// when no inverter is left in a class.
    pub fn new(
        lib: &Library,
        dont_use: &DontUse,
        exclude: &GainExclude,
        global_gain: f64,
    ) -> Result<GainLib, Vec<Diagnostic>> {
        if !(global_gain.is_finite() && global_gain > 0.0) {
            return Err(vec![Diagnostic::new(
                SYN0434,
                format!("the global gain is {global_gain}"),
            )]);
        }
        if lib.ref_slew.is_none() {
            return Err(vec![Diagnostic::new(
                SYN0428,
                format!("library `{}` has no reference slew", lib.name),
            )]);
        }
        let cells = eligible(lib, dont_use, exclude);
        let inverters: Vec<&Master> = cells
            .iter()
            .filter(|c| c.2 == 1 && c.3 == 0b01)
            .map(|c| c.1)
            .collect();
        let slew = target_slew_ps(lib, &inverters, global_gain).map_err(|d| vec![d])?;
        let outcomes = sc_kernel::try_map(&cells, |_, &(i, m, k, bits, y)| {
            Ok(match characterise(m, y, slew) {
                Ok(mut c) => {
                    c.cell = LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX));
                    // One class per function and footprint: cells of one function can differ in
                    // structure, so in `e` and `p`. A cell without a footprint is a class
                    // of its own, with a note.
                    let (key, note) = match &m.liberty_footprint {
                        Some(f) => ((k, bits, 0u8, f.clone()), None),
                        None => (
                            (k, bits, 1u8, m.name.clone()),
                            Some(
                                Diagnostic::new(
                                    SYN0436,
                                    format!(
                                        "cell `{}` has no cell footprint and is a gain class of its own",
                                        m.name
                                    ),
                                )
                                .with_payload(serde_json::json!({ "cell": m.name })),
                            ),
                        ),
                    };
                    Outcome::In(key, c, note)
                }
                Err(d) => Outcome::Left(d),
            })
        })
        .map_err(|d| vec![d])?;
        let mut notes = Vec::new();
        let mut by_type: BTreeMap<ClassKey, Vec<GainCell>> = BTreeMap::new();
        for o in outcomes {
            match o {
                Outcome::In(key, c, note) => {
                    notes.extend(note);
                    by_type.entry(key).or_default().push(c);
                }
                Outcome::Left(d) => notes.push(d),
            }
        }
        // The `e` of the inverter: the worst over the classes of the inverter function.
        let e_inv = by_type
            .iter()
            .filter(|(k, _)| k.0 == 1 && k.1 == 0b01)
            .flat_map(|(_, m)| m.iter().map(|c| c.e))
            .reduce(f64::max);
        let Some(e_inv) = e_inv else {
            return Err(vec![Diagnostic::new(
                SYN0429,
                format!("library `{}` has no inverter in a gain class", lib.name),
            )]);
        };
        let classes = by_type
            .into_iter()
            .map(|((inputs, bits, kind, text), members)| {
                let footprint = (kind == 0).then_some(text);
                finish_class(inputs, bits, footprint, members, global_gain, e_inv)
            })
            .collect();
        Ok(GainLib {
            global_gain,
            target_slew_ps: slew,
            e_inv,
            classes,
            notes,
        })
    }

    /// The number of distinct `C_L` values over all classes. A front of the forward phase
    /// (`map/gain.rs`) has `L` strictly ascending, each a `C_L` value of a class (or an input
    /// drive), so this bounds the cell solutions of any node phase. It is a bound over all
    /// classes of the library, not per node.
    #[must_use]
    pub fn front_bound(&self) -> usize {
        let mut v: Vec<f64> = self
            .classes
            .iter()
            .flat_map(|c| c.c_l_ff.iter().copied())
            .collect();
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| a.to_bits() == b.to_bits());
        v.len()
    }

    /// The largest load in fF that output `out` of `cell` (master `m`) can drive at the global
    /// gain (EQ3 and EQ4, Hu p. 575), for the source of a network: a member of a class
    /// takes the `C_L` of its class; another cell (a register, whose clock-to-output arcs
    /// count, or a cell left out of the classes) takes its own `e` and the capacitance of the
    /// pin its arc starts at. `None` when the cell has no usable fit.
    #[must_use]
    pub fn drive_load_ff(&self, cell: LibCellId, m: &Master, out: u16) -> Option<f64> {
        if let Some(c) = self.class_of(cell) {
            let j = c.members.iter().position(|x| x.cell == cell)?;
            return c.c_l_ff.get(j).copied();
        }
        let g = characterise_arcs(m, out, self.target_slew_ps, true).ok()?;
        Some(max_load_ff(
            g.c_in_ff,
            target_gain(self.global_gain, self.e_inv, g.e),
        ))
    }

    /// The class of a cell, or `None` when it is in none.
    #[must_use]
    pub fn class_of(&self, cell: LibCellId) -> Option<&GainClass> {
        self.classes
            .iter()
            .find(|c| c.members.iter().any(|m| m.cell == cell))
    }
}

fn finish_class(
    inputs: u8,
    bits: u64,
    footprint: Option<String>,
    mut members: Vec<GainCell>,
    global_gain: f64,
    e_inv: f64,
) -> GainClass {
    members.sort_by(|a, b| a.c_in_ff.total_cmp(&b.c_in_ff).then(a.cell.cmp(&b.cell)));
    let fold = |f: &dyn Fn(&GainCell) -> f64, init: f64, op: fn(f64, f64) -> f64| {
        members.iter().map(f).fold(init, op)
    };
    let e = fold(&|c| c.e, f64::MIN, f64::max);
    let p = fold(&|c| c.p, f64::MIN, f64::max);
    let gain = target_gain(global_gain, e_inv, e);
    let delay = fold(&|c| delay_ps(c.e, gain, c.p), f64::MIN, f64::max);
    let spread = Spread {
        e_min: fold(&|c| c.e, f64::MAX, f64::min),
        e_max: e,
        p_min: fold(&|c| c.p, f64::MAX, f64::min),
        p_max: p,
    };
    let c_in_ff: Vec<f64> = members.iter().map(|c| c.c_in_ff).collect();
    let c_l_ff = c_in_ff.iter().map(|&c| max_load_ff(c, gain)).collect();
    GainClass {
        inputs,
        bits,
        footprint,
        e,
        p,
        gain,
        delay_ps: delay,
        members,
        c_in_ff,
        c_l_ff,
        spread,
    }
}
