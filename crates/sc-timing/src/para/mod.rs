//! The parasitics estimator: what the timer tells it about a net (`NetSpec`) in, the wire model
//! of the net out (Steiner tree, RC tree, pi model, Elmore delays).
//!
//! - `cache`: the wire model of a net and the models a timer holds, one per net of its graph.
//! - `estimator`: the store of the models with cursors on the database and the placement
//!   ([`Estimator`]), the positions of pins ([`Placed`]) and the spec fingerprint.
//! - `hypo`: the wire model of a net that is not in the graph (`hypothetical_net`).
//! - `write`: the trees as the model builds them, for a parasitics writer.
//!
//! The module depends on the wire primitives (`wire/`), the packed library and the tree builder,
//! and on no module of the timer (`prop/`, `graph/`, `incr/`, `cons/`, `source/`, `timer.rs`); the
//! test `para_uses_no_timer_module` checks the `use` lines. The timer describes a net in a
//! [`NetSpec`] (pins in its sink order, with their locations, and the sink capacitances) and
//! the estimator never reads the graph, the constraints or the netlist source.

pub mod buftable;
pub mod cache;
pub mod density;
pub mod estimator;
pub mod hypo;
pub mod table;
pub mod write;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use sc_steiner::{Lut, SteinerKnobs, Tree, steiner};

use crate::types::Rf;
use crate::wire::c_table::CTable;
use crate::wire::detour::Detour;
use crate::wire::elmore::{RcTree, elmore};
use crate::wire::loops::{Factor, LoopError};
use crate::wire::pi::{Pi, pi_model, pi_of_moments};
use crate::wire::unit_rc::{NO_VIA, UnitRc, segment_r};
use crate::wire::{Fallback, NetPin, located_pins};

pub use buftable::{BufMark, BufPiece, BufRef, BufRow, BufTable, BufWireKind, NO_ROW};
pub use cache::{NetWire, RcState, WireModel};
pub use density::{DensityTerm, WireDensity};
pub use estimator::{
    BufReq, DIRTY_LOG_LEN, Estimator, Fingerprint, ParaStats, Placed, RcSummary, fingerprint,
};
pub use hypo::{
    HypoPin, hypothetical_net, hypothetical_net_from, hypothetical_net_len, hypothetical_net_of,
};
pub use table::{RouteSource, TableCounts, TableWire};
pub use write::{NetParasitics, Parasitics, net_parasitics};

/// What the timer tells the estimator about one net that has a wire model.
#[derive(Clone, Debug, PartialEq)]
pub struct NetSpec {
    /// The net name, for messages.
    pub name: String,
    /// The driver, then the sinks in the timer's order: the location (`None` if unplaced), the
    /// pin ID that breaks ties in the tree and the name for messages.
    pub pins: Vec<NetPin>,
    /// The capacitance of each sink by edge at the sinks, in fF, in sink order.
    pub sink_caps: [Vec<f64>; 2],
    /// Whether the net takes the unit RC of the clock network (its driver is a member).
    pub clock_unit: bool,
    /// Whether a buffered-net model may time the net: false with the model off and for a net of
    /// the clock network, an ideal net or a constant net.
    pub buffered_ok: bool,
    /// The drive class of the driver for the buffered-net model; 0 when `buffered_ok` is false.
    /// A resize to another class changes the spec, so that one net is built again.
    pub drive: u8,
    /// The RC network stored for the net in the RC corner of the timer, if any. It is used
    /// before the estimate ([`wire_of_rc`]).
    pub stored: Option<std::sync::Arc<craft_db::RcNet>>,
}

impl NetSpec {
    /// The number of sinks of the net: its pins but the driver.
    #[must_use]
    pub fn sinks(&self) -> usize {
        self.pins.len().saturating_sub(1)
    }
}

/// What the models of a timer are built with besides the spec of a net: its wire knobs as unit
/// RCs and tree parameters. An estimator keeps the one its entries were built with and drops
/// them for another.
#[derive(Clone, Debug, PartialEq)]
pub struct WireCtx {
    /// The unit RC of signal nets.
    pub unit: UnitRc,
    /// The unit RC of the nets of the clock network, or why it cannot be made.
    pub clock_unit: Result<UnitRc, Diagnostic>,
    /// The note (`TIM0463`) of a clock unit that takes a rate of the signal estimate, `None`
    /// when it takes none. For the reader that gives a clock net a wire: the timer when it has
    /// one on the estimate, and the clock tree builder.
    pub clock_note: Option<Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The tree builder parameters.
    pub knobs: SteinerKnobs,
    /// The table of the capacitance per um of signal nets by Steiner length, when the kit has
    /// one and no explicit value or layer range replaces it.
    pub c_table: Option<std::sync::Arc<CTable>>,
    /// The detour factors of signal nets by sink count: the knob's, else the kit's, else none
    /// (the factor 1, with the note `TIM0449`).
    pub detour: Option<std::sync::Arc<Detour>>,
    /// The notes of the wire knobs, given by the timer at its build: a kit with no table
    /// (`TIM0442`), no detour factors (`TIM0449`), and the warnings of the via stacks: cut layers
    /// with no resistance (`TIM0456`), no cut layer between two layers (`TIM0459`).
    pub notes: Vec<Diagnostic>,
    /// The density term of the capacitance of signal wires (`wire.signal_c_slope_ff`): the
    /// slope and the map of the timer, `None` without a slope. Set when the timer has built the
    /// map ([`density`]).
    pub density: Option<DensityTerm>,
    /// The estimate from the extraction tables and the global route, when the estimator of the
    /// timer has one ([`Estimator::set_table`]): it replaces the unit RC, the table by length,
    /// the detour factors and the density term for the nets it applies to.
    pub table: Option<std::sync::Arc<TableWire>>,
}

impl WireCtx {
    /// What the estimator reads, with the FLUTE tables `lut`.
    #[must_use]
    pub fn env<'a>(&'a self, lut: &'a Lut) -> ParaEnv<'a> {
        ParaEnv {
            unit: &self.unit,
            clock_unit: &self.clock_unit,
            dbu_per_um: self.dbu_per_um,
            knobs: self.knobs,
            c_table: self.c_table.as_deref(),
            detour: self.detour.as_deref(),
            density: self.density.as_ref(),
            table: self.table.as_deref(),
            lut,
        }
    }

    /// The unit RC `u` (the signal unit, or the clock unit when `clock`) for a net of Steiner
    /// length `length_um` and `sinks` sinks, per um of that Steiner length: the detour factor
    /// and the signal tables apply to a signal net, never to a clock net. `over` is the box of
    /// the pins of the net where the density term reads the map; `None` is a wire with no place
    /// yet (a planning rate), which has no density term. The one rule of the estimate and of the
    /// planning that reads a rate by length.
    #[must_use]
    pub fn unit_at(
        &self,
        u: &UnitRc,
        clock: bool,
        length_um: f64,
        sinks: usize,
        over: Option<Rect>,
    ) -> UnitRc {
        if let Some(t) = self.table.as_deref().filter(|t| t.applies(clock)) {
            t.mean_unit(over)
        } else if clock {
            *u
        } else {
            signal_unit(
                u,
                self.c_table.as_deref(),
                self.detour.as_deref(),
                length_um,
                sinks,
                extra_c(self.density.as_ref(), over),
            )
        }
    }
}

/// What the estimator reads besides the spec of a net.
pub struct ParaEnv<'a> {
    /// The unit RC of signal nets.
    pub unit: &'a UnitRc,
    /// The unit RC of the nets of the clock network. An error is raised only when a net that
    /// uses it is built.
    pub clock_unit: &'a Result<UnitRc, Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The tree builder parameters.
    pub knobs: SteinerKnobs,
    /// The table of the signal capacitance by Steiner length, if any.
    pub c_table: Option<&'a CTable>,
    /// The detour factors of signal nets by sink count, if any.
    pub detour: Option<&'a Detour>,
    /// The density term of the signal capacitance, if any.
    pub density: Option<&'a DensityTerm>,
    /// The estimate from the extraction tables, if any.
    pub table: Option<&'a TableWire>,
    /// The FLUTE tables.
    pub lut: &'a Lut,
}

impl ParaEnv<'_> {
    /// The RC tree of `tree`: with the estimate from the tables each edge priced by its tiles,
    /// else the rates of `unit` ([`RcTree::build`]).
    #[must_use]
    pub fn build_tree(&self, clock: bool, tree: &Tree, unit: &UnitRc, caps: &[f64]) -> RcTree {
        match self.table.filter(|t| t.applies(clock)) {
            Some(t) => RcTree::build_with(
                tree,
                &t.tree_unit(),
                self.dbu_per_um,
                caps,
                Some(&|a, b| t.edge(a, b)),
            ),
            None => RcTree::build(tree, unit, self.dbu_per_um, caps),
        }
    }

    /// The unit RC of a net that uses the clock unit (`clock`) or the signal one.
    ///
    /// # Errors
    /// `TIM0403` or `TIM0408` for the clock estimate, when it is the one in use and its layers
    /// cannot give a unit RC.
    pub fn unit_of(&self, clock: bool) -> Result<&UnitRc, Diagnostic> {
        if clock {
            self.clock_unit.as_ref().map_err(Clone::clone)
        } else {
            Ok(self.unit)
        }
    }

    /// The unit RC of a net of Steiner length `length_um` and `sinks` sinks, per um of that
    /// Steiner length: the clock unit for a clock net (`clock`, never a table or a detour),
    /// else the signal unit of the detoured length ([`signal_unit`]). A lookup in each table,
    /// whatever the design. `over` is the box of the pins of the net, where the density term
    /// reads the map (`None`: no term).
    ///
    /// # Errors
    /// As [`ParaEnv::unit_of`].
    pub fn unit_at(
        &self,
        clock: bool,
        length_um: f64,
        sinks: usize,
        over: Option<Rect>,
    ) -> Result<UnitRc, Diagnostic> {
        if let Some(t) = self.table.filter(|t| t.applies(clock)) {
            return Ok(t.mean_unit(over));
        }
        let unit = self.unit_of(clock)?;
        if clock {
            return Ok(*unit);
        }
        Ok(signal_unit(
            unit,
            self.c_table,
            self.detour,
            length_um,
            sinks,
            extra_c(self.density, over),
        ))
    }

    /// [`ParaEnv::unit_at`] for the net of `tree` with `sinks` sinks, at its length and over the
    /// box of its nodes (the box of its pins).
    ///
    /// # Errors
    /// As [`ParaEnv::unit_of`].
    pub fn unit_for_tree(
        &self,
        clock: bool,
        tree: &Tree,
        sinks: usize,
    ) -> Result<UnitRc, Diagnostic> {
        if let Some(t) = self.table.filter(|t| t.applies(clock)) {
            return Ok(t.tree_unit());
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "a length in DBU, far below 2^52"
        )]
        let um = tree.length() as f64 / self.dbu_per_um;
        // The box is only for the density term of a signal net.
        let over = if clock || self.density.is_none() {
            None
        } else {
            density::box_of(tree.nodes.iter().copied())
        };
        self.unit_at(clock, um, sinks, over)
    }
}

/// The rise of the capacitance per um of a net over `over` from the density term, 0 without a
/// term or a box.
fn extra_c(term: Option<&DensityTerm>, over: Option<Rect>) -> f64 {
    match (term, over) {
        (Some(t), Some(o)) => t.extra_c(o),
        _ => 0.0,
    }
}

/// The unit RC of a signal net of Steiner length `length_um` and `sinks` sinks, per um of that
/// Steiner length. The length the net is expected to have when routed is the Steiner length
/// times the detour factor of its sink count (`detour`, none is the factor 1); the table `c`
/// is read at that length, and the rates are multiplied by the factor, so the net carries the
/// resistance and the capacitance of the detoured length. The via stacks and the sink stub are
/// unchanged. The capacitance per um of the detoured length takes the rise `extra_c` of the
/// wire density (`slope * rho`, [`density`]) after the table, so a net carries
/// `(c + slope * rho) * L * factor`; 0 adds nothing, bit for bit. The one place that applies the
/// detour factor, the table by length and the density term.
#[must_use]
pub fn signal_unit(
    unit: &UnitRc,
    c: Option<&CTable>,
    detour: Option<&Detour>,
    length_um: f64,
    sinks: usize,
    extra_c: f64,
) -> UnitRc {
    let with_density = |mut u: UnitRc| {
        if extra_c != 0.0 {
            u.h.1 += extra_c;
            u.v.1 += extra_c;
        }
        u
    };
    match detour {
        None => with_density(unit.with_table(c, length_um)),
        Some(d) => {
            let factor = d.factor(sinks);
            with_density(unit.with_table(c, length_um * factor)).detoured(factor)
        }
    }
}

/// What the wire models of a timer with the knobs `knobs` and `wire` are built with: the signal
/// estimate, the clock estimate and the tree parameters. The characterisation of the
/// buffered-net model reads the same function, whatever `timing.wire` says.
///
/// The resistance and the capacitance of signal wires have their own sources. The resistance is
/// `wire.signal_r_kohm_per_um` (a rate per um with no via), else the resistance per segment of
/// the layers of the library ([`segment_r`]: the lowest horizontal and vertical layer of
/// `wire.signal_layer_range`, or above the pin layer, and the via stacks between them). The
/// capacitance is `wire.signal_c_ff_per_um`, else, for a library with a model of its wires, that of
/// the same two layers, else the mean of the layers of
/// `wire.signal_layer_range`, else the table of the kit by net length, else the mean of every
/// routing layer.
///
/// The rates of the nets of the clock network are the explicit `wire.clock_*` pair, else the
/// mean of the layers of `wire.clock_layer_range`, else the clock row of the kit
/// (`kit_clock_unit`), which no signal knob changes, else the rates of the signal unit, with
/// the note `TIM0463` in [`WireCtx::clock_note`]. A clock net has no via and no stub.
///
/// A library with a model takes no value of a knob (`TIM0461`) and no table or clock row of a
/// kit: a clock net without `wire.clock_layer_range` has the rates of the model, with no note.
///
/// # Errors
/// `TIM0461`; `TIM0414` to `TIM0418` for the wire knobs; `TIM0413` for half a clock pair; `TIM0403` or
/// `TIM0408` for a capacitance, and `TIM0457` or `TIM0458` for a resistance, that the layers do
/// not give; an invariant error for a library set with no library.
pub fn wire_ctx(
    libs: &craft_db::LibSet,
    knobs: &crate::knobs::TimingKnobs,
    wire: &crate::knobs::WireKnobs,
) -> Result<WireCtx, Diagnostic> {
    use crate::wire::unit_rc::{layer_range, routing_layers, segment_c};
    /// The knob of the routing layers of signal nets.
    const SIGNAL_RANGE: &str = "wire.signal_layer_range";
    /// The knob of the routing layers of clock nets.
    const CLOCK_RANGE: &str = "wire.clock_layer_range";
    let first = libs
        .libs
        .first()
        .ok_or_else(|| Diagnostic::new(crate::codes::INVARIANT, "the library set has no library"))?
        .library
        .clone();
    let signal_range = layer_range(SIGNAL_RANGE, &wire.signal_layer_range)?;
    let clock_range = layer_range(CLOCK_RANGE, &wire.clock_layer_range)?;
    let of_model = first.rc_model.is_some();
    if of_model {
        only_the_model(wire)?;
    }
    let r_given = UnitRc::explicit_value("signal", "r_kohm_per_um", wire.signal_r_kohm_per_um)?;
    let c_given = UnitRc::explicit_value("signal", "c_ff_per_um", wire.signal_c_ff_per_um)?;
    if r_given.is_some() && c_given.is_some() && signal_range.is_some() {
        // Both values are the user's, so the range would choose nothing.
        UnitRc::explicit(
            "signal",
            wire.signal_r_kohm_per_um,
            wire.signal_c_ff_per_um,
            true,
        )?;
    }
    // The table of the kit is the default of the capacitance of signal wires. It applies when no
    // explicit capacitance is given, no layer range chooses the layers of the mean and
    // `wire.signal_c_table` is not `none`: an explicit capacitance or a layer range takes its
    // place for every length (the precedence the knob reference states).
    let kit_table = if !of_model && c_given.is_none() && wire.signal_c_table != "none" {
        CTable::for_library(&first.name)?
    } else {
        None
    };
    let c_table = kit_table.filter(|_| signal_range.is_none());
    let mut notes = Vec::new();
    let detour = signal_detour(wire, &first.name, &mut notes)?;
    let clock = UnitRc::explicit(
        "clock",
        wire.clock_r_kohm_per_um,
        wire.clock_c_ff_per_um,
        clock_range.is_some(),
    )?;
    // The names of both ranges are checked first, whether a net uses them or not.
    let signal_layers = routing_layers(&first.layers, signal_range, SIGNAL_RANGE)?;
    let clock_in_use = clock_range
        .map(|r| routing_layers(&first.layers, Some(r), CLOCK_RANGE))
        .transpose()?;
    // The capacitance per um of each direction.
    let (ch, cv) = match c_given {
        Some(c) => (c, c),
        None if of_model => segment_c(&first.layers, signal_range, SIGNAL_RANGE)?,
        // A wire without a length (a planning rate, the clock estimate without knobs of its
        // own and without a clock row) takes the layer mean. A kit whose layers give none (a
        // routing layer without RC) takes the last row of the table instead and says so.
        None if c_table.is_some() => lengthless_c(&signal_layers, c_table, &first.name, &mut notes),
        None => {
            let mean = UnitRc::from_layers(&signal_layers)?;
            (mean.h.1, mean.v.1)
        }
    };
    // The resistance: the rate of the user, or the segments of the layers.
    let (rh, rv, via) = if let Some(r) = r_given {
        (r, r, NO_VIA)
    } else {
        let (mut s, warnings) = segment_r(&first.layers, signal_range, SIGNAL_RANGE)?;
        notes.extend(warnings);
        let knob = (signal_range, SIGNAL_RANGE);
        notes.extend(crate::wire::unit_rc::stack_c(&first, knob, &mut s.via)?);
        (s.h, s.v, s.via)
    };
    let mut unit = UnitRc {
        h: (rh, ch),
        v: (rv, cv),
        via: NO_VIA,
        sink_c: 0.0,
    };
    // The clock mean is made lazily: a layer without RC is an error only when a net of
    // the clock network has a wire model. `unit` has no via stacks and no sink stub here.
    let (clock_unit, clock_note) = match (clock, clock_in_use) {
        (Some(u), _) => (Ok(u), None),
        (None, Some(l)) => (UnitRc::from_layers(&l), None),
        // The model is the one source of the rates of its library.
        (None, None) if of_model => (Ok(unit), None),
        (None, None) => {
            let (u, note) = kit_clock_unit(&first, &unit)?;
            (Ok(u), note)
        }
    };
    unit.via = via;
    unit.sink_c = wire.signal_c_sink_ff;
    // A kit with no table says it takes the layer mean, unless the capacitance is the user's
    // choice (explicit, or `wire.signal_c_table = none`).
    if !of_model && c_given.is_none() && wire.signal_c_table != "none" && kit_table.is_none() {
        notes.push(no_table(&first.name, &unit));
    }
    if !of_model {
        slope_note(wire, &first.name, &mut notes)?;
    }
    notes.extend(crate::wire::pd_unread(knobs));
    Ok(WireCtx {
        unit,
        clock_unit,
        clock_note,
        dbu_per_um: f64::from(first.dbu_per_micron),
        knobs: crate::wire::steiner_knobs(knobs),
        c_table: c_table.map(|t| std::sync::Arc::new(t.clone())),
        detour: detour.map(std::sync::Arc::new),
        notes,
        density: None,
        table: None,
    })
}

/// Checks that no knob gives a resistance or capacitance of wires, which the model of the library
/// does.
///
/// # Errors
/// `TIM0461` with the knobs.
fn only_the_model(wire: &crate::knobs::WireKnobs) -> Result<(), Diagnostic> {
    let set = |v: f64| v.to_bits() != (-1.0_f64).to_bits();
    let given = [
        ("wire.signal_r_kohm_per_um", set(wire.signal_r_kohm_per_um)),
        ("wire.signal_c_ff_per_um", set(wire.signal_c_ff_per_um)),
        ("wire.clock_r_kohm_per_um", set(wire.clock_r_kohm_per_um)),
        ("wire.clock_c_ff_per_um", set(wire.clock_c_ff_per_um)),
        (SLOPE, set(wire.signal_c_slope_ff)),
        ("wire.signal_c_sink_ff", wire.signal_c_sink_ff != 0.0),
    ];
    let given: Vec<&str> = given.iter().filter(|g| g.1).map(|g| g.0).collect();
    if given.is_empty() {
        return Ok(());
    }
    Err(Diagnostic::new(
        crate::codes::WIRE_RC_AND_MODEL,
        format!(
            "the library has a model of its wires, the one source of their resistance and \
             capacitance, and these knobs give other values: {}",
            given.join(", ")
        ),
    ))
}

/// The unit RC of the nets of the clock network without a `wire.clock_*` knob, on the signal
/// unit `signal` without vias and stub, and the note (`TIM0463`) when a rate is that of
/// `signal`.
///
/// The capacitance is the clock row of the kit. The resistance is that of the technology: the
/// rate per um of the lowest horizontal and the lowest vertical routing layer above the pin
/// layer. The signal knobs (an explicit value, a layer range, `wire.signal_c_table`) are a
/// choice for signal wires and change neither. The kit file has no resistance of clock nets:
/// what the extraction has above the rate of the layers is the vias at the pins, which do not
/// grow with the length (design page "Extraction"). Layers that give no resistance leave the
/// one of `signal`; a kit without a clock row leaves both rates.
///
/// # Errors
/// An invariant error for a malformed stored table.
fn kit_clock_unit(
    library: &craft_db::library::Library,
    signal: &UnitRc,
) -> Result<(UnitRc, Option<Diagnostic>), Diagnostic> {
    let Some(c) = crate::wire::c_table::clock_c_for_library(&library.name)? else {
        return Ok((*signal, Some(signal_rates(&library.name, signal, true))));
    };
    // The warnings are about the via stacks, which a clock net does not have.
    let (r, note) = match segment_r(&library.layers, None, "wire.clock_layer_range") {
        Ok((s, _)) => ((s.h, s.v), None),
        Err(_) => (
            (signal.h.0, signal.v.0),
            Some(signal_rates(&library.name, signal, false)),
        ),
    };
    let unit = UnitRc {
        h: (r.0, c),
        v: (r.1, c),
        ..*signal
    };
    Ok((unit, note))
}

/// The note (`TIM0463`) of clock nets that take the resistance per um of signal wires and, with
/// `both`, their capacitance per um too.
fn signal_rates(library: &str, signal: &UnitRc, both: bool) -> Diagnostic {
    let r = format!("{} kOhm horizontal and {} vertical", signal.h.0, signal.v.0);
    let text = if both {
        format!(
            "library `{library}` has no capacitance of clock nets and no `wire.clock_*` knob is \
             set; clock nets take the rates per um of signal wires: {r}, {:.4} fF horizontal and \
             {:.4} vertical",
            signal.h.1, signal.v.1
        )
    } else {
        format!(
            "library `{library}`: the routing layers give no resistance for clock nets and no \
             `wire.clock_*` knob is set; clock nets take the resistance per um of signal wires: {r}"
        )
    };
    Diagnostic::new(crate::codes::WIRE_CLOCK_AS_SIGNAL, text)
}

/// The detour factors of signal nets: the rows of the user, else those of the kit of `library`,
/// else none, with the note `TIM0449` added to `notes`.
///
/// # Errors
/// `TIM0450` for a bad row of the knob.
fn signal_detour(
    wire: &crate::knobs::WireKnobs,
    library: &str,
    notes: &mut Vec<Diagnostic>,
) -> Result<Option<Detour>, Diagnostic> {
    let detour = match Detour::by_sinks(DETOUR_BY_SINKS, &wire.signal_detour_by_sinks)? {
        Some(d) => Some(d),
        None => CTable::detour_for_library(library)?.cloned(),
    };
    if detour.is_none() {
        notes.push(no_detour(library));
    }
    Ok(detour)
}

/// The capacitance per um, horizontal and vertical, of a signal wire without a net length
/// when the kit table `table` gives the capacitance of the nets: the mean of `layers`, or,
/// when they give none, the last row of the table with the note `TIM0451` added to `notes`.
fn lengthless_c(
    layers: &[&craft_db::library::Layer],
    table: Option<&CTable>,
    library: &str,
    notes: &mut Vec<Diagnostic>,
) -> (f64, f64) {
    match UnitRc::from_layers(layers) {
        Ok(mean) => (mean.h.1, mean.v.1),
        Err(why) => {
            let last = table.and_then(|t| t.rows.last()).map_or(0.0, |r| r.rate);
            notes.push(no_layer_mean(library, last, &why));
            (last, last)
        }
    }
}

/// The note (`TIM0451`) of a kit table in use with a resistance of the user, on a library whose
/// routing layers give no mean capacitance: a wire without a length takes `rate`, the last row
/// of the table.
fn no_layer_mean(library: &str, rate: f64, why: &Diagnostic) -> Diagnostic {
    Diagnostic::new(
        crate::codes::WIRE_C_NO_LAYER_MEAN,
        format!(
            "library `{library}`: the routing layers give no mean capacitance ({}: {}); a signal \
             wire without a net length takes the last row of the table of the kit, {rate:.4} fF \
             per um",
            why.code().as_str(),
            why.message
        ),
    )
}

/// The slope of the capacitance per um of signal nets over the wire density, in fF
/// (`wire.signal_c_slope_ff`); `None` when it is unset (-1).
///
/// # Errors
/// `TIM0453` for a value below 0 other than -1, or not finite.
pub fn density_slope(wire: &crate::knobs::WireKnobs) -> Result<Option<f64>, Diagnostic> {
    let v = wire.signal_c_slope_ff;
    if v.to_bits() == (-1.0_f64).to_bits() {
        return Ok(None);
    }
    if !v.is_finite() || v < 0.0 {
        return Err(Diagnostic::new(
            crate::codes::WIRE_SLOPE,
            format!(
                "`{SLOPE}` is {v}; it is a rise of the capacitance in fF, a finite number of 0 \
                 or more (-1 is unset)"
            ),
        ));
    }
    Ok(Some(v))
}

/// The side of a tile of the density map in um (`wire.signal_density_tile_um`), for a slope above
/// 0: the slope is fitted with the tile, so the tile has no default.
///
/// # Errors
/// `TIM0454` when the tile is unset (-1).
pub fn density_tile(wire: &crate::knobs::WireKnobs) -> Result<f64, Diagnostic> {
    let v = wire.signal_density_tile_um;
    if v.to_bits() == (-1.0_f64).to_bits() {
        return Err(Diagnostic::new(
            crate::codes::WIRE_TILE,
            format!(
                "`{SLOPE}` is {} and `{TILE}` is not set; the slope is fitted with the tile it \
                 was measured at, so set both",
                wire.signal_c_slope_ff
            ),
        ));
    }
    Ok(v)
}

/// The knob of the tile of the density map.
const TILE: &str = "wire.signal_density_tile_um";

/// The note `TIM0452` in `notes` when no slope is set, the error of a bad one.
fn slope_note(
    wire: &crate::knobs::WireKnobs,
    library: &str,
    notes: &mut Vec<Diagnostic>,
) -> Result<(), Diagnostic> {
    if density_slope(wire)?.is_none() {
        notes.push(no_slope(library));
    }
    Ok(())
}

/// The knob of the slope of the signal capacitance over the wire density.
const SLOPE: &str = "wire.signal_c_slope_ff";

/// The note (`TIM0452`) of a timer with placed wires and no slope: the capacitance per um of a
/// signal net is the same at every wire density.
fn no_slope(library: &str) -> Diagnostic {
    Diagnostic::new(
        crate::codes::WIRE_NO_SLOPE,
        format!(
            "library `{library}`: `{SLOPE}` is not set; the capacitance per um of a signal wire is \
             the same at every wire density"
        ),
    )
}

/// The knob of the detour factor of signal nets by sink count.
const DETOUR_BY_SINKS: &str = "wire.signal_detour_by_sinks";

/// The note (`TIM0449`) of a library whose kit has no detour factors, with none given: every
/// signal net takes the factor 1.
fn no_detour(library: &str) -> Diagnostic {
    Diagnostic::new(
        crate::codes::WIRE_NO_DETOUR,
        format!(
            "library `{library}` has no detour factors by sink count and `{DETOUR_BY_SINKS}` \
             gives none; signal wires take the factor 1, the length of the minimum Steiner tree"
        ),
    )
}

/// The note (`TIM0442`) of a library with no kit table, whose signal wires take the layer mean
/// of `unit`.
fn no_table(library: &str, unit: &UnitRc) -> Diagnostic {
    Diagnostic::new(
        crate::codes::WIRE_C_NO_TABLE,
        format!(
            "library `{library}` has no table of the wire capacitance by net length; signal wires \
             take the mean of the routing layers, {:.4} fF per um horizontal and {:.4} vertical",
            unit.h.1, unit.v.1
        ),
    )
}

/// The Steiner tree of a net, with the driver as tree node 0 and the sinks, in sink order, as
/// the nodes after it.
///
/// # Errors
/// `TIM0401` when a pin of the net has no location.
pub fn net_tree(env: &ParaEnv<'_>, spec: &NetSpec) -> Result<Tree, Diagnostic> {
    let located: Vec<(Point, u32)> = located_pins(&spec.name, &spec.pins)?;
    Ok(steiner(&located, &env.knobs, env.lut))
}

/// The wire model of a net as the timer times it, with the fallbacks of its pi models.
///
/// # Errors
/// `TIM0401` for a pin without a location, then `TIM0403`/`TIM0408` for the unit RC.
pub fn wire_of_spec(
    env: &ParaEnv<'_>,
    spec: &NetSpec,
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    wire_of_spec_on(env, spec, &net_tree(env, spec)?)
}

/// [`wire_of_spec`] on the tree `tree` of the net, for a caller that has built it: the unit RC
/// of the net at the length of the tree and the sink count of the spec.
///
/// # Errors
/// `TIM0403`/`TIM0408` for the unit RC.
pub fn wire_of_spec_on(
    env: &ParaEnv<'_>,
    spec: &NetSpec,
    tree: &Tree,
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    wire_of_tree(
        env,
        spec.clock_unit,
        &spec.name,
        &env.unit_for_tree(spec.clock_unit, tree, spec.sinks())?,
        tree,
        &spec.sink_caps,
    )
}

/// Why a stored network is not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RcReject {
    /// A value is not finite or is negative, an index is out of range, or the tables differ in
    /// length.
    Malformed,
    /// Not every node is reached from the driver.
    Disconnected,
    /// A pin of the net has no node (its name).
    NoPin(String),
}

/// The index of the first node with the key `key` in `by` (sorted by key, then node).
fn first_of<K: Ord + Copy>(by: &[(K, u32)], key: K) -> Option<u32> {
    let i = by.partition_point(|e| e.0 < key);
    by.get(i).filter(|e| e.0 == key).map(|e| e.1)
}

/// The index of the node with the key `key` when exactly one node has it: a place with two
/// nodes (on different layers) does not say which one is the pin.
fn only_at<K: Ord + Copy>(by: &[(K, u32)], key: K) -> Option<u32> {
    let i = by.partition_point(|e| e.0 < key);
    let here = by.get(i).filter(|e| e.0 == key)?;
    by.get(i + 1).is_none_or(|e| e.0 != key).then_some(here.1)
}

/// The wire model of a net from its stored RC network `net`: the Elmore delays and the pi model
/// of the network, read as an RC tree from the driver.
///
/// Each pin of `spec` needs a node: an instance pin the node with its pin ID, a port the only
/// node without a pin at its location (two such nodes, on different layers, are not told apart).
/// The network must reach every node from the driver; values must be finite and not negative.
/// A tree is read from the driver in two sweeps; a network with a loop (more resistors than nodes
/// minus one) has its moments from the elimination of `wire::loops`. The capacitance of a node is its capacitance to ground plus the pin
/// capacitances of the pins on it, all lumped. Cost: linear in nodes and resistors, plus a sort;
/// a loop adds the elimination of the core that the links leave.
///
/// # Errors
/// [`RcReject`] for a network that is not usable; the caller then uses the estimate.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "n nodes, e edges, r resistance; one pass from the checks to the moments"
)]
pub fn wire_of_rc(
    spec: &NetSpec,
    net: &craft_db::RcNet,
) -> Result<(NetWire, Vec<Fallback>), RcReject> {
    let n = net.nodes.len();
    let ne = net.res.len();
    let ok_val = |v: f64| v.is_finite() && v >= 0.0;
    if n == 0
        || net.gnd.len() != n
        || !net.gnd.iter().all(|&v| ok_val(v))
        || net
            .res
            .iter()
            .any(|&(a, b, r)| a as usize >= n || b as usize >= n || a == b || !ok_val(r))
    {
        return Err(RcReject::Malformed);
    }
    if ne + 1 < n {
        return Err(RcReject::Disconnected);
    }
    // The node of every pin of the net.
    let mut by_pin: Vec<(u32, u32)> = Vec::new();
    let mut by_at: Vec<((i32, i32), u32)> = Vec::new();
    for (i, nd) in net.nodes.iter().enumerate() {
        let i = u32::try_from(i).map_err(|_| RcReject::Malformed)?;
        match nd.pin {
            Some(p) => by_pin.push((p.raw(), i)),
            None => by_at.push(((nd.at.x, nd.at.y), i)),
        }
    }
    by_pin.sort_unstable();
    by_at.sort_unstable();
    let mut pin_old = Vec::with_capacity(spec.pins.len());
    for p in &spec.pins {
        let found = if p.port {
            p.at.and_then(|a| only_at(&by_at, (a.x, a.y)))
        } else {
            first_of(&by_pin, p.id)
        };
        pin_old.push(found.ok_or_else(|| RcReject::NoPin(p.name.clone()))?);
    }
    if ne + 1 > n {
        return wire_of_loops(spec, net, &pin_old);
    }
    // Adjacency in rows (CSR), in the order of the resistors.
    let mut start = vec![0_u32; n + 1];
    for &(a, b, _) in &net.res {
        start[a as usize + 1] += 1;
        start[b as usize + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut adj = vec![(0_u32, 0_u32); 2 * ne];
    for (k, &(a, b, _)) in net.res.iter().enumerate() {
        let k = u32::try_from(k).map_err(|_| RcReject::Malformed)?;
        adj[fill[a as usize] as usize] = (b, k);
        fill[a as usize] += 1;
        adj[fill[b as usize] as usize] = (a, k);
        fill[b as usize] += 1;
    }
    // Breadth first from the driver: a parent gets a lower index than its children.
    let mut new_of = vec![u32::MAX; n];
    let mut order: Vec<u32> = Vec::with_capacity(n);
    let mut parent: Vec<u32> = Vec::with_capacity(n);
    let mut r: Vec<f64> = Vec::with_capacity(n);
    new_of[pin_old[0] as usize] = 0;
    order.push(pin_old[0]);
    parent.push(0);
    r.push(0.0);
    let mut head = 0;
    while head < order.len() {
        let u = order[head] as usize;
        for &(v, k) in &adj[start[u] as usize..start[u + 1] as usize] {
            if new_of[v as usize] == u32::MAX {
                new_of[v as usize] = u32::try_from(order.len()).map_err(|_| RcReject::Malformed)?;
                order.push(v);
                parent.push(u32::try_from(head).map_err(|_| RcReject::Malformed)?);
                r.push(net.res[k as usize].2);
            }
        }
        head += 1;
    }
    if order.len() != n {
        return Err(RcReject::Disconnected);
    }
    let node: Vec<u32> = pin_old.iter().map(|&o| new_of[o as usize]).collect();
    let mut fallbacks = Vec::new();
    let mut pi = [Pi::lumped(0.0); 2];
    let mut el = [Vec::new(), Vec::new()];
    for rf in Rf::ALL {
        let mut c: Vec<f64> = order.iter().map(|&o| net.gnd[o as usize]).collect();
        for (s, &cap) in spec.sink_caps[rf.idx()].iter().enumerate() {
            c[node[s + 1] as usize] += cap;
        }
        let rc = RcTree {
            parent: parent.clone(),
            r: r.clone(),
            edge_c: vec![0.0; n],
            pin_c: c.clone(),
            c,
            node: node.clone(),
        };
        let (p, fb) = pi_model(&rc);
        if let Some(f) = fb {
            fallbacks.push(f);
        }
        pi[rf.idx()] = p;
        let delays = elmore(&rc);
        el[rf.idx()] = (0..spec.sink_caps[rf.idx()].len())
            .map(|s| delays[rc.node[s + 1] as usize])
            .collect();
    }
    let mut w = NetWire::new(pi, el);
    w.rc = RcState::Stored;
    Ok((w, fallbacks))
}

/// The wire model of a stored network with a loop (more resistors than nodes minus one): the
/// moments come from the elimination of the whole network (`wire::loops`), so the Elmore delay
/// of every sink and the pi model are those of the network and no resistor is left out.
/// `pin_old[p]` is the node of pin `p` of `spec`.
fn wire_of_loops(
    spec: &NetSpec,
    net: &craft_db::RcNet,
    pin_old: &[u32],
) -> Result<(NetWire, Vec<Fallback>), RcReject> {
    let bad = |e: LoopError| match e {
        LoopError::Disconnected => RcReject::Disconnected,
        LoopError::Numeric => RcReject::Malformed,
    };
    let factor = Factor::new(net.nodes.len(), &net.res, pin_old[0]).map_err(bad)?;
    let mut fallbacks = vec![Fallback::StoredLoop];
    let mut pi = [Pi::lumped(0.0); 2];
    let mut el = [Vec::new(), Vec::new()];
    for rf in Rf::ALL {
        let mut c = net.gnd.clone();
        for (s, &cap) in spec.sink_caps[rf.idx()].iter().enumerate() {
            c[pin_old[s + 1] as usize] += cap;
        }
        let m = factor.moments(&c).map_err(bad)?;
        let (p, fb) = pi_of_moments(m.y);
        if let Some(f) = fb {
            fallbacks.push(f);
        }
        pi[rf.idx()] = p;
        el[rf.idx()] = (0..spec.sink_caps[rf.idx()].len())
            .map(|s| m.elmore[pin_old[s + 1] as usize])
            .collect();
    }
    let mut w = NetWire::new(pi, el);
    w.rc = RcState::Stored;
    Ok((w, fallbacks))
}

/// The wire of `spec`: its stored network when it has a usable one, else `estimate()`. An
/// unusable network gives the estimate, marked [`RcState::Unusable`] and with
/// [`Fallback::StoredRc`].
///
/// # Errors
/// The errors of `estimate`.
pub fn stored_or(
    spec: &NetSpec,
    estimate: impl FnOnce() -> Result<(NetWire, Vec<Fallback>), Diagnostic>,
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    let Some(net) = &spec.stored else {
        return estimate();
    };
    if let Ok(r) = wire_of_rc(spec, net) {
        return Ok(r);
    }
    let (mut w, mut fb) = estimate()?;
    w.rc = RcState::Unusable;
    fb.push(Fallback::StoredRc);
    Ok((w, fb))
}

/// The wire of `spec`, the net `key` of the database: the stored network when it has a usable
/// one ([`stored_or`]), else the estimated network of the global route when the tables have
/// one made for the pins where they are (marked [`RcState::Estimated`], never `Stored`), else
/// `estimate()`.
///
/// # Errors
/// The errors of `estimate`.
pub fn table_or(
    env: &ParaEnv<'_>,
    key: craft_core::id::NetId,
    spec: &NetSpec,
    estimate: impl FnOnce() -> Result<(NetWire, Vec<Fallback>), Diagnostic>,
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    if spec.stored.is_none()
        && let Some(t) = env.table.filter(|t| t.applies(spec.clock_unit))
    {
        if let Some(net) = t.network(key, &spec.pins)
            && let Ok((mut w, fb)) = wire_of_rc(spec, &net)
        {
            w.rc = RcState::Estimated;
            return Ok((w, fb));
        }
        t.count_tree();
    }
    stored_or(spec, estimate)
}

/// The strip bound of the wire of a net (`TIM0419`): no tree is built, and the cost is linear in
/// the pins.
///
/// Over the bounding box of the pins, `W` long along the lines and `H` across them, put `k`
/// lines across the box, one in the middle of each of `k` strips of width `H / k`, one trunk at
/// the driver across all strips, and from each of the `n` sinks a stub across to the nearest
/// line. That is a rectilinear tree through every pin of length
/// `L(k) = k W + H + n H / (2 k)`, so `L(k)` bounds the minimum rectilinear Steiner tree from
/// above; the strip argument is that of Few (1955, see the design page "Delay calculation").
/// `k` is the better of the two whole numbers around the minimum of `L` at
/// `sqrt(n H / (2 W))` (at least 1 and at most `n`), and the strips run along the direction that
/// gives the shorter tree (horizontal on a tie). Every part is priced at the larger resistance
/// and capacitance per um of the two directions, since only the whole length is bounded, not
/// its split between them. The path from the driver to any sink is at most
/// `H + W + H / (2 k)` long, so its resistance times the whole capacitance bounds the Elmore
/// delay of every sink of the strip tree from above (not of the minimum tree, whose paths can
/// be longer). The driver sees the whole capacitance lumped (no
/// shielding), the upper bound of its load.
///
/// # Errors
/// `TIM0401` for a pin without a location, then `TIM0403`/`TIM0408` for the unit RC.
pub fn bounded_wire(
    env: &ParaEnv<'_>,
    spec: &NetSpec,
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    let strips = strips_of(env, spec)?;
    // The strip length bounds the Steiner length of the net, so it reads the table.
    let over = if spec.clock_unit || env.density.is_none() {
        None
    } else {
        density::box_of(spec.pins.iter().filter_map(|p| p.at))
    };
    let unit = env.unit_at(spec.clock_unit, strips.length(), spec.sinks(), over)?;
    // Every part of the strip tree takes the larger unit RC of the two directions: only the
    // whole length is a bound of the minimum tree's, not its split between the directions.
    let (r, c) = (unit.h.0.max(unit.v.0), unit.h.1.max(unit.v.1));
    // The sink stubs: each sink adds its stub capacitance. The via stacks of the longest path:
    // up from the driver pin, a bend from the trunk onto a line and one onto the stub, and
    // down to the sink pin, each stack the larger of the two directions.
    #[allow(clippy::cast_precision_loss, reason = "a count of sinks")]
    let sinks = spec.pins.len().saturating_sub(1) as f64;
    // A stack at each pin and two bends for each sink, as many as the strip tree can have.
    let c_via =
        unit.via.pin_c[0].max(unit.via.pin_c[1]) * (sinks + 1.0) + 2.0 * unit.via.bend_c * sinks;
    let c_wire = c * strips.length() + unit.sink_c * sinks + c_via;
    let r_via = 2.0 * unit.via.pin[0].max(unit.via.pin[1]) + 2.0 * unit.via.bend;
    let r_path = r * (strips.path_along + strips.path_across) + r_via;
    let mut pi = [Pi::lumped(0.0); 2];
    let mut el = [Vec::new(), Vec::new()];
    for rf in Rf::ALL {
        let caps = &spec.sink_caps[rf.idx()];
        let total = c_wire + caps.iter().sum::<f64>();
        pi[rf.idx()] = Pi::lumped(total);
        el[rf.idx()] = vec![r_path * total; caps.len()];
    }
    Ok((NetWire::new(pi, el), vec![Fallback::Bound]))
}

/// The strip tree of [`bounded_wire`] for the pins of `spec`: one pass over the pins.
///
/// # Errors
/// `TIM0401` for a pin without a location.
pub(crate) fn strips_of(env: &ParaEnv<'_>, spec: &NetSpec) -> Result<Strips, Diagnostic> {
    let located = located_pins(&spec.name, &spec.pins)?;
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for (p, _) in &located {
        x0 = x0.min(i64::from(p.x));
        y0 = y0.min(i64::from(p.y));
        x1 = x1.max(i64::from(p.x));
        y1 = y1.max(i64::from(p.y));
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "a box side in DBU, far below 2^52"
    )]
    let (w, h) = if located.is_empty() {
        (0.0, 0.0)
    } else {
        (
            (x1 - x0) as f64 / env.dbu_per_um,
            (y1 - y0) as f64 / env.dbu_per_um,
        )
    };
    Ok(Strips::best(w, h, spec.pins.len().saturating_sub(1)))
}

/// The strip tree of [`bounded_wire`], in um: the length along the strips (the lines) and
/// across them (the trunk and the stubs), and the same for the longest driver-to-sink path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strips {
    /// The lines are vertical (and the trunk horizontal); only the choice of the shorter tree.
    pub vertical: bool,
    /// The number of strips.
    pub k: usize,
    /// The length of the lines.
    pub along: f64,
    /// The length of the trunk and the stubs.
    pub across: f64,
    /// The part of the longest path along the lines.
    pub path_along: f64,
    /// The part of the longest path across them.
    pub path_across: f64,
}

impl Strips {
    /// The tree of `k` strips across a box `w` long along the lines and `h` across them (um)
    /// for `n` sinks.
    #[allow(clippy::cast_precision_loss, reason = "counts of strips and sinks")]
    fn of(w: f64, h: f64, n: usize, k: usize, vertical: bool) -> Strips {
        let (kf, nf) = (k as f64, n as f64);
        let stub = h / (2.0 * kf);
        Strips {
            vertical,
            k,
            along: kf * w,
            across: h + nf * stub,
            path_along: w,
            path_across: h + stub,
        }
    }

    /// The whole length of the tree.
    #[must_use]
    pub fn length(&self) -> f64 {
        self.along + self.across
    }

    /// The shorter of the strip trees of both directions, each at its better whole `k`, for a
    /// box `w` wide and `h` high (um) and `n` sinks.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "w, h the box, n the sinks, k the strips, a and b two trees"
    )]
    pub fn best(w: f64, h: f64, n: usize) -> Strips {
        let n_max = n.max(1);
        let one = |w: f64, h: f64, vertical: bool| {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a strip count between 1 and n"
            )]
            let k0 = if w > 0.0 {
                ((n as f64) * h / (2.0 * w))
                    .sqrt()
                    .floor()
                    .clamp(1.0, n_max as f64) as usize
            } else {
                1
            };
            let a = Strips::of(w, h, n, k0, vertical);
            let b = Strips::of(w, h, n, (k0 + 1).min(n_max), vertical);
            if b.length() < a.length() { b } else { a }
        };
        let hor = one(w, h, false);
        let ver = one(h, w, true);
        if ver.length() < hor.length() {
            ver
        } else {
            hor
        }
    }
}

/// The error `TIM0001` of a tree of net `net` that has no node for sink `s` of `sinks`.
pub(crate) fn unreached(net: &str, tree: &Tree, s: usize, sinks: usize) -> Diagnostic {
    Diagnostic::new(
        crate::codes::INVARIANT,
        format!(
            "the Steiner tree of net `{net}` does not reach sink {s} of {sinks} ({} nodes, {} edges)",
            tree.nodes.len(),
            tree.edges.len()
        ),
    )
}

/// The pi model and the Elmore delays of the sinks of `tree`, the tree of net `net`, whose sink
/// capacitances by edge at the sinks are `caps` (in sink order).
///
/// # Errors
/// `TIM0001` when the tree has no node for a sink (fewer nodes than pins, or a pin that no
/// edge reaches): a tree builder that loses a pin is an error of the net, never an index.
pub(crate) fn wire_of_tree(
    env: &ParaEnv<'_>,
    clock: bool,
    net: &str,
    unit: &UnitRc,
    tree: &Tree,
    caps: &[Vec<f64>; 2],
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    let mut fallbacks = Vec::new();
    let mut pi = [Pi::lumped(0.0); 2];
    let mut el = [Vec::new(), Vec::new()];
    for rf in Rf::ALL {
        let mut cs = vec![0.0];
        cs.extend_from_slice(&caps[rf.idx()]);
        let rc = env.build_tree(clock, tree, unit, &cs);
        let (p, fb) = pi_model(&rc);
        if let Some(f) = fb {
            fallbacks.push(f);
        }
        pi[rf.idx()] = p;
        let delays = elmore(&rc);
        el[rf.idx()] = (0..caps[rf.idx()].len())
            .map(|s| {
                rc.node
                    .get(s + 1)
                    .and_then(|&n| delays.get(n as usize))
                    .copied()
                    .ok_or_else(|| unreached(net, tree, s, caps[rf.idx()].len()))
            })
            .collect::<Result<_, _>>()?;
    }
    Ok((NetWire::new(pi, el), fallbacks))
}

#[cfg(test)]
mod tree_reach_tests {
    use super::*;

    /// A tree that leaves a sink without an edge (what a tree builder with a fault returns) is
    /// the error `TIM0001` naming the net and the sink, not an index out of bounds.
    #[test]
    fn a_tree_that_does_not_reach_a_sink_is_an_error_naming_it() {
        let unit = UnitRc {
            h: (0.1, 0.2),
            v: (0.1, 0.2),
            via: NO_VIA,
            sink_c: 0.0,
        };
        let clock = Ok(unit);
        #[allow(clippy::unwrap_used, reason = "test code")]
        let lut = Lut::load().unwrap();
        let env = ParaEnv {
            unit: &unit,
            clock_unit: &clock,
            dbu_per_um: 1000.0,
            knobs: SteinerKnobs::new(11, 0.45),
            c_table: None,
            detour: None,
            density: None,
            table: None,
            lut,
        };
        let at = |x, y| Point { x, y };
        let caps = [vec![1.0, 1.0], vec![1.0, 1.0]];
        // Driver 0 and sinks 1 and 2; the second sink has no edge.
        let broken = Tree {
            nodes: vec![at(0, 0), at(1000, 0), at(1000, 0)],
            edges: vec![(0, 1)],
        };
        let Err(e) = wire_of_tree(&env, false, "w", &unit, &broken, &caps) else {
            panic!("a tree with an unreached sink gave a wire")
        };
        assert_eq!(e.code().as_str(), "TIM0001");
        assert_eq!(
            e.message,
            "the Steiner tree of net `w` does not reach sink 1 of 2 (3 nodes, 1 edges)"
        );
        // Fewer nodes than pins is the same error.
        let short = Tree {
            nodes: vec![at(0, 0), at(1000, 0)],
            edges: vec![(0, 1)],
        };
        assert!(wire_of_tree(&env, false, "w", &unit, &short, &caps).is_err());
        // The whole tree gives the wire.
        let whole = Tree {
            nodes: vec![at(0, 0), at(1000, 0), at(1000, 0)],
            edges: vec![(0, 1), (1, 2)],
        };
        assert!(wire_of_tree(&env, false, "w", &unit, &whole, &caps).is_ok());

        // The trees for a parasitics writer and the sizer, whose readers index the same map.
        let pin = |k: u32, x| NetPin {
            at: Some(at(x, 0)),
            id: k,
            name: format!("p{k}"),
            port: false,
        };
        let spec = NetSpec {
            name: "w".to_owned(),
            pins: vec![pin(0, 0), pin(1, 1000), pin(2, 1000)],
            sink_caps: caps,
            clock_unit: false,
            buffered_ok: false,
            drive: 0,
            stored: None,
        };
        let Err(e) = write::parasitics_of_tree(&env, 0, &spec, Vec::new(), broken) else {
            panic!("a tree with an unreached sink gave parasitics")
        };
        assert_eq!(e.code().as_str(), "TIM0001");
        assert_eq!(
            e.message,
            "the Steiner tree of net `w` does not reach sink 1 of 2 (3 nodes, 1 edges)"
        );
        assert!(write::parasitics_of_tree(&env, 0, &spec, Vec::new(), short).is_err());
        let p = write::parasitics_of_tree(&env, 0, &spec, Vec::new(), whole);
        assert_eq!(p.ok().map(|p| p.rc.node), Some(vec![0, 1, 2]));
    }
}

#[cfg(test)]
mod c_table_tests;

#[cfg(test)]
mod density_tests;

#[cfg(test)]
mod table_tests;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    /// The modules of the crate that `para/` and `wire/` may name.
    const ALLOWED: [&str; 6] = ["wire", "para", "codes", "types", "delay", "knobs"];

    /// Removes comments and string literals, and all white space.
    fn squeeze(text: &str) -> String {
        let b: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < b.len() {
            match (b[i], b.get(i + 1)) {
                ('/', Some('/')) => {
                    while i < b.len() && b[i] != '\n' {
                        i += 1;
                    }
                }
                ('/', Some('*')) => {
                    i += 2;
                    while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                        i += 1;
                    }
                    i += 2;
                }
                ('"', _) => {
                    i += 1;
                    while i < b.len() && b[i] != '"' {
                        i += if b[i] == '\\' { 2 } else { 1 };
                    }
                    i += 1;
                }
                (c, _) => {
                    if !c.is_whitespace() {
                        out.push(c);
                    }
                    i += 1;
                }
            }
        }
        out
    }

    /// `s` without the `#[cfg(test)] mod` items (a block or a file declaration); the rest of
    /// the file stays.
    fn without_test_mods(s: &str) -> String {
        const MARK: &str = "#[cfg(test)]mod";
        let mut out = String::new();
        let mut rest = s;
        while let Some(at) = rest.find(MARK) {
            out.push_str(&rest[..at]);
            let tail = &rest[at + MARK.len()..];
            let open = tail.find(['{', ';']).expect("a test module has a body");
            if tail.as_bytes()[open] == b';' {
                rest = &tail[open + 1..];
                continue;
            }
            let mut depth = 0;
            let mut end = tail.len();
            for (k, c) in tail[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + k + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            rest = &tail[end..];
        }
        out.push_str(rest);
        out
    }

    /// The first segment of every item of the path or group that starts at `s`.
    fn heads(s: &str) -> Vec<String> {
        let ident = |t: &str| -> String {
            t.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        };
        let Some(group) = s.strip_prefix('{') else {
            return vec![ident(s)];
        };
        let mut out = Vec::new();
        let mut depth = 1;
        let mut item_start = true;
        for (k, c) in group.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                ',' if depth == 1 => item_start = true,
                _ if item_start && depth == 1 => {
                    out.push(ident(&group[k..]));
                    item_start = false;
                }
                _ => {}
            }
        }
        out
    }

    /// The modules of the crate that the non-test code of a file names through `crate::` or
    /// `super::` and that are not in `ALLOWED`. `mod_rs`: `super` is the parent of the file's
    /// module, which is the crate root for a `mod.rs` directly below it.
    fn outside(text: &str, mod_rs: bool) -> Vec<String> {
        let s = without_test_mods(&squeeze(text));
        let mut bad = Vec::new();
        let mut check = |head: String| {
            if !ALLOWED.contains(&head.as_str()) {
                bad.push(head);
            }
        };
        for (at, _) in s.match_indices("crate::") {
            for h in heads(&s[at + "crate::".len()..]) {
                check(h);
            }
        }
        for (at, _) in s.match_indices("super::") {
            if s[..at].ends_with("super::") {
                continue; // counted by the first `super::` of the chain
            }
            let mut n = 0;
            let mut tail = &s[at..];
            while let Some(t) = tail.strip_prefix("super::") {
                n += 1;
                tail = t;
            }
            // In a plain file `super` is `wire` or `para`, whose siblings are fine; one more
            // `super` reaches the crate root.
            let root = if mod_rs { n >= 1 } else { n >= 2 };
            if root {
                for h in heads(tail) {
                    check(h);
                }
            }
        }
        bad
    }

    /// `para/` and `wire/` name no module of the timer, and no re-export of the crate root.
    #[test]
    fn para_uses_no_timer_module() {
        let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
        let mut files = 0;
        for sub in ["para", "wire"] {
            for e in std::fs::read_dir(dir.join(sub)).unwrap() {
                let p = e.unwrap().path();
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                // A file that only holds the tests of a module is a test module.
                if p.extension().is_none_or(|x| x != "rs") || name.ends_with("_tests.rs") {
                    continue;
                }
                files += 1;
                let text = std::fs::read_to_string(&p).unwrap();
                let bad = outside(&text, name == "mod.rs");
                assert_eq!(bad, Vec::<String>::new(), "{}", p.display());
            }
        }
        assert!(files >= 11);
    }

    #[test]
    fn the_scan_sees_a_wrapped_group() {
        let src = "use crate::{\n    types::Rf,\n    graph::Graph,\n};\n";
        assert_eq!(outside(src, false), vec!["graph".to_owned()]);
    }

    #[test]
    fn the_scan_sees_a_root_re_export() {
        for name in ["Graph", "Timer", "TimingSource", "Path", "Move"] {
            let src = format!("use crate::{name};\n");
            assert_eq!(outside(&src, false), vec![name.to_owned()]);
        }
    }

    #[test]
    fn the_scan_sees_a_super_chain() {
        assert_eq!(
            outside("use super::super::prop::wire;", false),
            vec!["prop".to_owned()]
        );
        assert_eq!(
            outside("use super::prop::wire;", true),
            vec!["prop".to_owned()]
        );
        assert_eq!(outside("use super::pi::Pi;", false), Vec::<String>::new());
    }

    #[test]
    fn the_scan_goes_on_after_a_test_module() {
        let src = "use crate::types::Rf;\n#[cfg(test)]\nmod tests {\n    use crate::prop::x;\n}\nfn f() { let _ = crate::graph::G; }\n";
        assert_eq!(outside(src, false), vec!["graph".to_owned()]);
        let src = "#[cfg(test)]\nmod a_tests;\nuse crate::incr::E;\n";
        assert_eq!(outside(src, false), vec!["incr".to_owned()]);
    }

    #[test]
    fn the_scan_skips_comments_and_allows_what_is_allowed() {
        let src = "// crate::prop::x\n/* crate::graph::y */\nuse crate::{codes::A, wire::{Fallback, pi::Pi}, delay::PackedLib};\n";
        assert_eq!(outside(src, false), Vec::<String>::new());
    }
}
