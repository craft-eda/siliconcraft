//! The antenna check of a routed design: per net, oxide model and layer, the partial and the
//! cumulative area and side area ratios of the gates against the limits of the layer rules
//! (LEF/DEF 6.0, antenna statements). The method and its evidence are on the design page
//! `design/routing/antenna-check.md`.
//!
//! - [`tech`]: the rules of the library per layer and oxide model.
//! - [`union`]: the exact area and perimeter of a union of rectangles and the touching pairs.
//! - [`net`]: the check of one net.
//! - this module: the shapes and pins of a design grouped by net ([`gather`]) and the check of
//!   all nets in parallel ([`check`]).
//!
//! Work: nets are grouped by two parallel counting sorts (wires, pins) and checked in tasks cut
//! by cost (shapes and pin shapes of the net plus one), so a net with thousands of gates is a
//! task of its own and small nets share one. Results are joined in task order, the same at any
//! thread count. Serial parts: the notes and the net flags of the I/O pins, which grow with the
//! I/O pins and the layers, not with the shapes. Peak memory beyond the input: per running task
//! the largest net of its range (elements, union-find, pieces) plus the rows it keeps.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "indices of one net fit 32 bits; areas of a layout are far below 2^52 DBU squared"
)]

use sc_api::diag::Diagnostic;
use sc_core::geom::{Rect, place_rect};
use sc_db::library::PinDirection;
use sc_db::{Design, LibSet, MasterRef, PlaceStatus};
use sc_kernel::{Csr, Job, csr_from_pairs, try_map};

use crate::codes::{
    ANTENNA_NO_RULES, ANTENNA_TOO_MANY_SHAPES, INPUT_WITHOUT_GATE_AREA, IO_PIN_NOT_A_GATE,
    PIN_NOT_IN_MASTER, PIN_SHAPE_OUT_OF_RANGE, PIN_UNPLACED,
};
use crate::extract::shapes_of;
use crate::shape::{Class, Owner};

pub mod net;
pub mod tech;
pub mod union;

pub use net::{NetInput, NetStats, PinRef, Ratio, Row};
pub use tech::AntennaTech;

/// The kinds of violation, one diagnostic code each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Partial area ratio of a routing layer.
    PartialArea,
    /// Partial side area ratio.
    PartialSide,
    /// Cumulative area ratio of a routing layer.
    CumulativeArea,
    /// Cumulative side area ratio.
    CumulativeSide,
    /// Partial area ratio of a cut layer.
    CutPartial,
    /// Cumulative area ratio of a cut layer.
    CutCumulative,
}

impl Kind {
    /// Every kind, in code order.
    pub const ALL: [Kind; 6] = [
        Kind::PartialArea,
        Kind::PartialSide,
        Kind::CumulativeArea,
        Kind::CumulativeSide,
        Kind::CutPartial,
        Kind::CutCumulative,
    ];

    /// The diagnostic code of the kind.
    #[must_use]
    pub fn code(self) -> sc_api::diag::Code {
        use crate::codes as c;
        match self {
            Kind::PartialArea => c::ANTENNA_PARTIAL_AREA,
            Kind::PartialSide => c::ANTENNA_PARTIAL_SIDE,
            Kind::CumulativeArea => c::ANTENNA_CUMULATIVE_AREA,
            Kind::CumulativeSide => c::ANTENNA_CUMULATIVE_SIDE,
            Kind::CutPartial => c::ANTENNA_CUT_PARTIAL,
            Kind::CutCumulative => c::ANTENNA_CUT_CUMULATIVE,
        }
    }

    /// The name of the kind in files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Kind::PartialArea => "partial_area",
            Kind::PartialSide => "partial_side_area",
            Kind::CumulativeArea => "cumulative_area",
            Kind::CumulativeSide => "cumulative_side_area",
            Kind::CutPartial => "cut_partial_area",
            Kind::CutCumulative => "cut_cumulative_area",
        }
    }

    /// The position of the kind in [`Kind::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        Kind::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }
}

/// The violations of a row, in kind order, with their ratios.
#[must_use]
pub fn violations_of(row: &Row, cut: bool) -> Vec<(Kind, Ratio)> {
    let mut v = Vec::new();
    let (par, car) = if cut {
        (Kind::CutPartial, Kind::CutCumulative)
    } else {
        (Kind::PartialArea, Kind::CumulativeArea)
    };
    for (k, r) in [
        (par, Some(row.par)),
        (Kind::PartialSide, row.psr),
        (car, Some(row.car)),
        (Kind::CumulativeSide, row.csr),
    ] {
        if let Some(r) = r.filter(Ratio::violated) {
            v.push((k, r));
        }
    }
    v
}

/// The regular wiring and the cell pins of a design, by net.
pub struct Gathered<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    wires: Csr<(u16, Rect)>,
    pins: Csr<(u32, u32)>,
    /// The nets that have a top-level pin shape.
    io_nets: Vec<bool>,
    /// The diagnostics of the extraction.
    pub notes: Vec<Diagnostic>,
}

/// The wires and pins of `d` grouped by net.
///
/// # Errors
/// An extraction or sorting error, or a cancelled job.
pub fn gather<'a>(d: &'a Design, libs: &'a LibSet, job: &Job) -> Result<Gathered<'a>, Diagnostic> {
    job.check()?;
    let (shapes, notes) = shapes_of(d, libs, &|_, _| None)?;
    let nets = d.nets.len() as usize;
    let wire_pairs: Vec<(u32, (u16, Rect))> = shapes
        .iter()
        .filter(|s| s.class == Class::Routed)
        .filter_map(|s| match s.owner {
            Owner::Net(n) => Some((n, (s.layer, s.rect))),
            _ => None,
        })
        .collect();
    drop(shapes);
    let wires = csr_from_pairs(nets, &wire_pairs)?;
    drop(wire_pairs);
    let p = &d.pins;
    let pin_pairs: Vec<(u32, (u32, u32))> = (0..p.len())
        .filter(|&r| *p.alive.get(r))
        .filter_map(|r| {
            let n = (*p.net.get(r))?;
            Some((n.raw(), (p.inst.get(r).raw(), r)))
        })
        .collect();
    let pins = csr_from_pairs(nets, &pin_pairs)?;
    let mut io_nets = vec![false; nets];
    let io = &d.io_pins;
    for r in 0..io.len() {
        if *io.alive.get(r)
            && *io.status.get(r) != PlaceStatus::Unplaced
            && let Some(n) = d.ports.net_of(*io.port.get(r))
            && let Some(f) = io_nets.get_mut(n.raw() as usize)
        {
            *f = true;
        }
    }
    Ok(Gathered {
        d,
        libs,
        wires,
        pins,
        io_nets,
        notes,
    })
}

/// What the check found.
#[derive(Debug, Default)]
pub struct Checked {
    /// The rows, by net row, oxide model, pin and layer; every row when all rows were asked
    /// for, else those with a violation.
    pub rows: Vec<Row>,
    /// The violations per library layer and kind (in [`Kind::ALL`] order).
    pub counts: Vec<[u64; 6]>,
    /// The largest ratio over the limit per library layer.
    pub worst: Vec<f64>,
    /// The nets with regular wiring.
    pub nets_checked: u64,
    /// Of them, the nets with no gate on any layer.
    pub nets_without_gates: u64,
    /// The notes and warnings, in order.
    pub notes: Vec<Diagnostic>,
}

/// The pins a net load left out, by reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Left {
    /// The instance is not placed (or is not a live cell).
    Unplaced,
    /// The master has no pin of that name, or the instance is not a library cell.
    NotInMaster,
    /// A shape of the pin leaves the coordinate range (the shape alone is left out).
    ShapeOutOfRange,
}

impl Left {
    const ALL: [Left; 3] = [Left::Unplaced, Left::NotInMaster, Left::ShapeOutOfRange];

    fn index(self) -> usize {
        self as usize
    }
}

/// The pins and shapes a load left out: a count per reason and the first of each, as the
/// instance row and a key the source understands.
#[derive(Clone, Copy, Debug, Default)]
pub struct Dropped {
    /// The count per [`Left`].
    pub count: [u32; 3],
    /// The first of each.
    pub first: [Option<(u32, u32)>; 3],
}

impl Dropped {
    /// Counts one.
    pub fn add(&mut self, why: Left, inst: u32, key: u32) {
        let i = why.index();
        self.count[i] += 1;
        self.first[i].get_or_insert((inst, key));
    }
}

/// The nets a check reads. A design is one ([`Gathered`]); a test makes its own.
pub trait Nets: Sync {
    /// The number of net rows.
    fn count(&self) -> usize;
    /// The cost of net `n` (0 for a net without regular wiring); only the key of the split.
    fn cost(&self, n: usize) -> u32;
    /// The wires of net `n`; its pins and their placed shapes are pushed to the buffers and
    /// what it leaves out is added to `left`.
    fn load<'a>(
        &'a self,
        n: usize,
        pins: &mut Vec<PinRef<'a>>,
        shapes: &mut Vec<(u16, Rect)>,
        left: &mut Dropped,
    ) -> &'a [(u16, Rect)];
    /// True when net `n` has a top-level pin shape.
    fn has_io_pin(&self, n: usize) -> bool;
    /// The name of net `n`.
    fn net_name(&self, n: usize) -> String;
    /// The name `instance/pin` of a pin.
    fn pin_name(&self, inst: u32, pin: u16) -> String;
    /// The name of what [`Dropped`] holds for `why`: instance row and key.
    fn left_name(&self, why: Left, inst: u32, key: u32) -> String;
}

#[derive(Default)]
struct Part {
    rows: Vec<Row>,
    counts: Vec<[u64; 6]>,
    worst: Vec<f64>,
    checked: u64,
    no_gates: u64,
    inputs_without: u64,
    first_without: Option<(u32, u16)>,
    io_checked: u64,
    first_io: Option<u32>,
    left: Dropped,
}

/// Checks the nets of `g` with regular wiring against the antenna rules of the library.
/// `keep_all` keeps every row, else only the rows with a violation.
///
/// # Errors
/// A cancelled job.
pub fn check(g: &Gathered, keep_all: bool, job: &Job) -> Result<Checked, Diagnostic> {
    let libs = g.libs;
    let (t, mut notes) = AntennaTech::new(libs.layers(), libs.layer_rules(), libs.dbu_per_micron());
    notes.extend(g.notes.iter().cloned());
    let mut c = check_nets(g, &t, libs.layers().len(), keep_all, job)?;
    notes.append(&mut c.notes);
    c.notes = notes;
    Ok(c)
}

/// Checks `nets` against `t`; `layers` is the number of library layers.
///
/// # Errors
/// A cancelled job.
#[allow(clippy::too_many_lines, reason = "the tasks and the join in order")]
pub fn check_nets<N: Nets>(
    nets: &N,
    t: &AntennaTech,
    layers: usize,
    keep_all: bool,
    job: &Job,
) -> Result<Checked, Diagnostic> {
    let mut out = Checked {
        counts: vec![[0; 6]; layers],
        worst: vec![0.0; layers],
        ..Checked::default()
    };
    if t.models.is_empty() {
        out.notes.push(Diagnostic::new(
            ANTENNA_NO_RULES,
            "no layer of the library has antenna rules, so nothing is checked",
        ));
        return Ok(out);
    }
    let cost = sc_kernel::rows::row_offsets(nets.count(), |n| nets.cost(n))
        .ok_or_else(|| Diagnostic::new(ANTENNA_TOO_MANY_SHAPES, "too many shapes to count"))?;
    let ranges = sc_kernel::rows::cost_ranges(&cost);
    let parts = try_map(&ranges, |_, r| {
        job.check()?;
        let mut part = Part {
            counts: vec![[0; 6]; layers],
            worst: vec![0.0; layers],
            ..Part::default()
        };
        let mut rows: Vec<Row> = Vec::new();
        let mut pin_buf: Vec<PinRef> = Vec::new();
        let mut shape_buf: Vec<(u16, Rect)> = Vec::new();
        for n in r.clone() {
            pin_buf.clear();
            shape_buf.clear();
            let wires = nets.load(n, &mut pin_buf, &mut shape_buf, &mut part.left);
            if wires.is_empty() {
                continue;
            }
            rows.clear();
            let input = NetInput {
                net: n as u32,
                wires,
                pins: &pin_buf,
                pin_shapes: &shape_buf,
            };
            let stats = net::check_net(t, &input, &mut rows);
            part.checked += 1;
            if !stats.has_gate {
                part.no_gates += 1;
            }
            part.inputs_without += u64::from(stats.inputs_without_gate);
            if part.first_without.is_none() {
                part.first_without = stats.first_without_gate;
            }
            if nets.has_io_pin(n) {
                part.io_checked += 1;
                part.first_io.get_or_insert(input.net);
            }
            for row in &rows {
                let li = usize::from(row.layer);
                let cut = t.pos(row.layer).is_some_and(|p| t.stack[p].cut);
                let mut bad = false;
                for (k, _) in violations_of(row, cut) {
                    part.counts[li][k.index()] += 1;
                    bad = true;
                }
                for r in [Some(row.par), Some(row.car), row.psr, row.csr]
                    .into_iter()
                    .flatten()
                {
                    part.worst[li] = part.worst[li].max(r.excess());
                }
                if keep_all || bad {
                    part.rows.push(*row);
                }
            }
        }
        Ok(part)
    })?;
    let (mut without, mut first_without, mut io, mut first_io) = (0u64, None, 0u64, None);
    let mut left = Dropped::default();
    for p in parts {
        out.rows.extend(p.rows);
        for (a, b) in out.counts.iter_mut().zip(&p.counts) {
            for (x, y) in a.iter_mut().zip(b) {
                *x += y;
            }
        }
        for (a, b) in out.worst.iter_mut().zip(&p.worst) {
            *a = a.max(*b);
        }
        out.nets_checked += p.checked;
        out.nets_without_gates += p.no_gates;
        without += p.inputs_without;
        first_without = first_without.or(p.first_without);
        io += p.io_checked;
        first_io = first_io.or(p.first_io);
        for i in 0..3 {
            left.count[i] += p.left.count[i];
            left.first[i] = left.first[i].or(p.left.first[i]);
        }
    }
    for why in Left::ALL {
        let i = why.index();
        let Some((inst, key)) = left.first[i] else {
            continue;
        };
        let (code, text) = match why {
            Left::Unplaced => (
                PIN_UNPLACED,
                "pins of instances that are not placed are not read",
            ),
            Left::NotInMaster => (
                PIN_NOT_IN_MASTER,
                "pins that the master of their instance does not have (or whose instance is no library cell) are not read",
            ),
            Left::ShapeOutOfRange => (
                PIN_SHAPE_OUT_OF_RANGE,
                "pins have a shape outside the coordinate range, which is left out",
            ),
        };
        out.notes.push(Diagnostic::new(
            code,
            format!(
                "{} {text}; first: {}",
                left.count[i],
                nets.left_name(why, inst, key)
            ),
        ));
    }
    if let Some((inst, pin)) = first_without {
        out.notes.push(Diagnostic::new(
            INPUT_WITHOUT_GATE_AREA,
            format!(
                "{without} input pins on routed nets have no gate area and are not gates; first: {}",
                nets.pin_name(inst, pin)
            ),
        ));
    }
    if let Some(net) = first_io {
        out.notes.push(Diagnostic::new(
            IO_PIN_NOT_A_GATE,
            format!(
                "{io} routed nets reach top-level pins, which are not gates; first: net {}",
                nets.net_name(net as usize)
            ),
        ));
    }
    Ok(out)
}

/// The master pin of a pin row: its index, antenna data and direction, and its placed shapes.
struct PinData<'a> {
    index: u16,
    antenna: &'a sc_db::library::PinAntenna,
    direction: PinDirection,
    shapes: Vec<(u16, Rect)>,
    out_of_range: u32,
}

/// The pin of row `row` of instance `inst`, or why it is left out.
fn pin_shapes<'a>(g: &'a Gathered, inst: u32, row: u32) -> Result<PinData<'a>, Left> {
    let d = g.d;
    let t = &d.insts;
    if !*t.alive.get(inst) || *t.status.get(inst) == PlaceStatus::Unplaced {
        return Err(Left::Unplaced);
    }
    let MasterRef::LibCell(c) = *t.master.get(inst) else {
        return Err(Left::NotInMaster);
    };
    if c.raw() >= g.libs.cell_count() {
        return Err(Left::NotInMaster);
    }
    let m = g.libs.master(c);
    let name = d.names.get(d.pins.port.get(row).raw());
    let ix = m
        .pins
        .binary_search_by(|p| p.name.as_str().cmp(&**name))
        .map_err(|_| Left::NotInMaster)?;
    let index = u16::try_from(ix).map_err(|_| Left::NotInMaster)?;
    let mp = &m.pins[ix];
    let at = sc_core::geom::Point {
        x: *t.x.get(inst),
        y: *t.y.get(inst),
    };
    let o = *t.orient.get(inst);
    let mut shapes = Vec::with_capacity(mp.shapes.len());
    let mut out_of_range = 0;
    for s in &mp.shapes {
        match (
            u16::try_from(s.layer.index()),
            place_rect(s.rect, m.size, o, at),
        ) {
            (Ok(layer), Some(r)) => shapes.push((layer, r)),
            _ => out_of_range += 1,
        }
    }
    Ok(PinData {
        index,
        antenna: &mp.antenna,
        direction: mp.direction,
        shapes,
        out_of_range,
    })
}

impl Nets for Gathered<'_> {
    fn count(&self) -> usize {
        self.wires.rows()
    }

    fn cost(&self, n: usize) -> u32 {
        // The wire shapes plus eight per pin (a few shapes and a lookup each).
        let w = self.wires.row(n).len() as u32;
        if w == 0 {
            0
        } else {
            w + 8 * self.pins.row(n).len() as u32
        }
    }

    fn load<'a>(
        &'a self,
        n: usize,
        pins: &mut Vec<PinRef<'a>>,
        shapes: &mut Vec<(u16, Rect)>,
        left: &mut Dropped,
    ) -> &'a [(u16, Rect)] {
        let wires = self.wires.row(n);
        if wires.is_empty() {
            return wires;
        }
        for &(inst, row) in self.pins.row(n) {
            match pin_shapes(self, inst, row) {
                Err(why) => left.add(why, inst, row),
                Ok(p) => {
                    if p.out_of_range > 0 {
                        left.add(Left::ShapeOutOfRange, inst, u32::from(p.index));
                    }
                    let a = shapes.len() as u32;
                    shapes.extend(p.shapes);
                    pins.push(PinRef {
                        inst,
                        pin: p.index,
                        antenna: p.antenna,
                        input: p.direction == PinDirection::Input,
                        shapes: (a, shapes.len() as u32),
                    });
                }
            }
        }
        wires
    }

    fn has_io_pin(&self, n: usize) -> bool {
        self.io_nets[n]
    }

    fn net_name(&self, n: usize) -> String {
        self.d
            .names
            .get(self.d.nets.name.get(n as u32).raw())
            .to_string()
    }

    fn pin_name(&self, inst: u32, pin: u16) -> String {
        gate_name(self.d, self.libs, inst, pin)
    }

    fn left_name(&self, why: Left, inst: u32, key: u32) -> String {
        match why {
            Left::ShapeOutOfRange => gate_name(
                self.d,
                self.libs,
                inst,
                u16::try_from(key).unwrap_or(u16::MAX),
            ),
            Left::Unplaced | Left::NotInMaster => sc_core::hier_name::object_parts(
                self.d.names.get(self.d.insts.name.get(inst).raw()),
                self.d.names.get(self.d.pins.port.get(key).raw()),
            )
            .concat(),
        }
    }
}

/// The name `instance/pin` of pin `pin` of the master of instance row `inst`.
#[must_use]
pub fn gate_name(d: &Design, libs: &LibSet, inst: u32, pin: u16) -> String {
    let name = d.names.get(d.insts.name.get(inst).raw());
    let pin_name = match *d.insts.master.get(inst) {
        MasterRef::LibCell(c) if c.raw() < libs.cell_count() => libs
            .master(c)
            .pins
            .get(usize::from(pin))
            .map_or_else(|| format!("pin#{pin}"), |p| p.name.clone()),
        _ => format!("pin#{pin}"),
    };
    sc_core::hier_name::object_parts(name, &pin_name).concat()
}
