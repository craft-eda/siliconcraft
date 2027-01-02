//! Library cell models: the pin directions and the clock gates of a Liberty library.
//!
//! A cell library gives the checker three things: the direction of each pin (so a gold instance
//! of a cell that no module defines binds its pins the way the cell has them), which cells are
//! integrated clock gates (so a gate clocks its registers like a [`crate::ir::ClockGate`] node
//! and the registers behind it are compared) and what the other cells compute
//! ([`functional_module`], in `function.rs`: the `function`, `three_state` and `ff` data of the
//! cell, blasted into a model module by this crate, never through the synthesis flow). What an
//! instance of a cell means for every reader is one rule, [`CellLib::model`] in `bind.rs`.
//!
//! A cell is a clock gate when it has the cell attribute `clock_gating_integrated_cell` with a
//! latch based, rising edge style (`latch_posedge` or `latch_posedge_precontrol`, each with an
//! optional `_obs` suffix) \[@liberty-rm, p. 103\]. Its pins are marked by `clock_gate_clock_pin`
//! \[@liberty-rm, p. 234\], `clock_gate_enable_pin`, `clock_gate_test_pin` and
//! `clock_gate_out_pin` \[@liberty-rm, p. 235\]. The gated clock is `clk & latch(en | te)`, the
//! form of [`crate::ir::ClockGate`]; a cell without a test pin has `te` = 0. Any other style
//! (no latch, falling edge, `postcontrol`, whose test enable bypasses the latch) is not this
//! form and the cell stays a plain cell: a clock that comes out of it is refused by the clock
//! trace.
//!
//! Cost: [`from_liberty`] reads every pin of every cell once and parses each function string
//! once, `O(size of the library text)`; a lookup is `O(log cells)`.

mod bind;
mod function;

pub use bind::{Binder, CellModel};
pub use function::functional_module;

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_liberty::expr::Expr;
use craft_liberty::{Cell, Library, Pin, SeqKind};

use crate::codes::EQV0334;
use crate::ir::{CellTarget, Conn, Dir, Inert, SigId};

/// The pins of an integrated clock gate cell, by the text of their names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GatePins {
    /// The clock input (`clock_gate_clock_pin`).
    pub clock: String,
    /// The enable input (`clock_gate_enable_pin`).
    pub enable: String,
    /// The test enable input (`clock_gate_test_pin`), if the cell has one.
    pub test: Option<String>,
    /// The gated clock output (`clock_gate_out_pin`).
    pub out: String,
}

/// A library cell: its pins with their directions and, for an integrated clock gate, the pins
/// of the gate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CellInfo {
    /// The cell name.
    pub name: String,
    /// The pins with their directions, in file order. A bus is listed under the name of the
    /// bus. A pin whose direction is neither `input` nor `output` (`inout`, `internal`) is not
    /// listed: the model has no such direction.
    pub pins: Vec<(String, Dir)>,
    /// The pins with the direction `inout`, in file order (a bus under the name of the bus). The
    /// model has no such direction: an `inout` pin is on a wire (`crate::ir::WireMember`).
    pub inouts: Vec<String>,
    /// The pins of the gate when the cell is an integrated clock gate of the rising edge latch
    /// form.
    pub clock_gate: Option<GatePins>,
}

/// What a cell computes, as the Liberty file states it. The expressions are parsed once, when
/// the library is read, and shared by every instance of the cell.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct CellLogic {
    /// The output pins in file order (a bus is listed under the name of the bus).
    pub outputs: Vec<OutputFn>,
    /// The `ff` or `latch` group, if the cell has one.
    pub seq: Option<SeqFn>,
    /// Why the cell cannot be blasted (a function that does not parse, a bus or a state table);
    /// [`functional_module`] raises `EQV0336` with this text.
    pub problem: Option<String>,
}

/// The `function` and `three_state` attributes of one output pin \[@liberty-rm, p. 248\],
/// \[@liberty-rm, p. 280\].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutputFn {
    /// The pin name.
    pub pin: String,
    /// The `function` expression.
    pub function: Option<Expr>,
    /// The `three_state` expression: the pin is high impedance while it is true.
    pub three_state: Option<Expr>,
}

/// An `ff` or `latch` group of a cell \[@liberty-rm, p. 157\], \[@liberty-rm, p. 183\].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SeqFn {
    /// Whether the group is a latch (a flip-flop otherwise).
    pub latch: bool,
    /// The names of the two state variables.
    pub state: (String, String),
    /// `clocked_on` (`enable` of a latch).
    pub clocked_on: Option<Expr>,
    /// `next_state` (`data_in` of a latch).
    pub next_state: Option<Expr>,
    /// `clear`.
    pub clear: Option<Expr>,
    /// `preset`.
    pub preset: Option<Expr>,
    /// Whether the group has `clocked_on_also`, the slave clock of a two-stage flip-flop.
    pub clocked_on_also: bool,
    /// `clear_preset_var1`, as written.
    pub clear_preset_var1: Option<String>,
    /// `clear_preset_var2`, as written.
    pub clear_preset_var2: Option<String>,
}

/// The cell library data of a run: the cells of a Liberty library by name.
#[derive(Debug, Default, Clone)]
pub struct CellLib {
    cells: Vec<CellInfo>,
    /// What each cell computes, by position in `cells`; empty for a library built by
    /// [`CellLib::from_cells`].
    logic: Vec<CellLogic>,
    index: BTreeMap<String, usize>,
    /// The modules of the gold RTL that stand for library cells.
    black_boxes: Vec<BlackBoxEntry>,
    /// The width and bit order of every pin and bus of a cell of a Liberty file, by cell and
    /// pin name, or why the `type` group of a bus gives none.
    shapes: BTreeMap<(String, String), Result<PinShape, String>>,
    /// The dependencies and clock pins of the cells that are not modelled, by cell name.
    targets: BTreeMap<String, CellTarget>,
    /// The cells that cannot change a logic value, by name.
    inert: BTreeMap<String, Inert>,
}

/// The width of a pin or bus of a cell and whether its members run from `width - 1` down to 0
/// (a scalar pin does). A bus that does not is refused where a connection binds it
/// (`EQV0347`), so a bit `k` of a pin is always bit `k` of its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinShape {
    /// The number of bits.
    pub width: u32,
    /// The members run from `width - 1` down to 0.
    pub runs_down: bool,
    /// The pin is a bus (a scalar pin has no bits to bind one by one).
    pub bus: bool,
    /// The number of the first member (`bit_from`, the most significant bit); 0 for a scalar.
    pub first: u32,
    /// The number of the last member (`bit_to`, the least significant bit); 0 for a scalar.
    pub last: u32,
}

impl PinShape {
    /// The place from the least significant bit (0) of member number `index`, or `None` when
    /// the bus has no such member. The members run from `first` to `last`, up or down.
    #[must_use]
    pub fn position(&self, index: u32) -> Option<u32> {
        let p = if self.first >= self.last {
            index.checked_sub(self.last)?
        } else {
            self.last.checked_sub(index)?
        };
        (p < self.width).then_some(p)
    }
}

/// A module definition of the gold RTL that stands for a library cell, as `elaborate`
/// states it for the implementation: each module of definition `module` whose parameters are
/// exactly `parameters`, apart from those named in `ignore`, is not mapped, and its instances
/// are instances of `cell`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlackBoxEntry {
    /// The name of the module definition.
    pub module: String,
    /// Parameter names and values, as the text that slang gives for the value or for the type of a
    /// type parameter.
    pub parameters: Vec<(String, String)>,
    /// The parameters a module may have with any value.
    pub ignore: Vec<String>,
    /// The library cell.
    pub cell: String,
}

impl BlackBoxEntry {
    /// Whether a module with the parameters `params` is this entry: every parameter outside
    /// `ignore` is listed with its value, and the entry lists no parameter the module lacks.
    #[must_use]
    pub fn matches(&self, params: &[(String, String)]) -> bool {
        let kept = params
            .iter()
            .filter(|(n, _)| !self.ignore.contains(n))
            .count();
        kept == self.parameters.len()
            && self.parameters.iter().all(|(n, v)| {
                !self.ignore.contains(n) && params.iter().any(|(pn, pv)| pn == n && pv == v)
            })
    }
}

impl CellLib {
    /// A library of the given cells (for a caller that has the cells from another source than
    /// a Liberty file). When a name repeats, the first cell counts.
    #[must_use]
    pub fn from_cells(cells: Vec<CellInfo>) -> CellLib {
        let mut index = BTreeMap::new();
        for (i, c) in cells.iter().enumerate() {
            index.entry(c.name.clone()).or_insert(i);
        }
        CellLib {
            cells,
            logic: Vec::new(),
            index,
            black_boxes: Vec::new(),
            shapes: BTreeMap::new(),
            targets: BTreeMap::new(),
            inert: BTreeMap::new(),
        }
    }

    /// Adds the cells `names` that a physical library has and this library lacks: cells without a
    /// signal pin, so an instance that connects a pin of one is refused as for a pin that the
    /// library does not list. A name that the library has already changes nothing.
    #[must_use]
    pub fn with_supply_cells(mut self, names: impl IntoIterator<Item = String>) -> CellLib {
        for name in names {
            if self.index.contains_key(&name) {
                continue;
            }
            self.index.insert(name.clone(), self.cells.len());
            self.inert.insert(name.clone(), Inert::Supply);
            // `logic` is empty for a library that did not come from a Liberty file.
            if self.logic.len() == self.cells.len() {
                self.logic.push(CellLogic::default());
            }
            self.cells.push(CellInfo {
                name,
                pins: Vec::new(),
                inouts: Vec::new(),
                clock_gate: None,
            });
        }
        self
    }

    /// Why the cell `name` cannot change a logic value, or `None` for a cell that can or that a
    /// Liberty file does not describe in full.
    #[must_use]
    pub fn inert(&self, name: &str) -> Option<Inert> {
        self.inert.get(name).copied()
    }

    /// Adds the dependencies and clock pins of the cells that are not modelled.
    #[must_use]
    pub fn with_targets(mut self, targets: impl IntoIterator<Item = CellTarget>) -> CellLib {
        for t in targets {
            self.targets.insert(t.name.to_string(), t);
        }
        self
    }

    /// The cell target of `name` in a design that is not a netlist (the RTL, the Word IR): with
    /// its dependencies and clock pins when the library has them, else a cell without them. Such
    /// a design has a cell with inputs only on purpose, so [`Inert::Inputs`] is not set.
    #[must_use]
    pub fn target(&self, name: &str) -> CellTarget {
        let mut t = self
            .targets
            .get(name)
            .cloned()
            .unwrap_or_else(|| CellTarget::new(name));
        t.inert = self.inert(name).filter(|i| *i == Inert::Supply);
        t
    }

    /// The width and bit order of the pin or bus `pin` of the cell `cell`, when the library came
    /// from a Liberty file and has the pin: `Err` with the reason when the `type` group of the
    /// bus does not number its members (`EQV0349` where a connection binds it).
    #[must_use]
    pub fn pin_shape(&self, cell: &str, pin: &str) -> Option<Result<PinShape, &str>> {
        self.shapes
            .get(&(cell.to_owned(), pin.to_owned()))
            .map(|s| s.as_ref().copied().map_err(String::as_str))
    }

    /// Adds the modules of the gold RTL that stand for cells of this library.
    #[must_use]
    pub fn with_black_boxes(mut self, entries: Vec<BlackBoxEntry>) -> CellLib {
        self.black_boxes = entries;
        self
    }

    /// The modules of the gold RTL that stand for cells of this library.
    #[must_use]
    pub fn black_boxes(&self) -> &[BlackBoxEntry] {
        &self.black_boxes
    }

    /// Whether `pin` of the cell named `cell` is an `inout` pin of the library.
    #[must_use]
    pub fn is_inout(&self, cell: &str, pin: &str) -> bool {
        self.get(cell)
            .is_some_and(|c| c.inouts.iter().any(|p| p == pin))
    }

    /// What the cell named `name` computes, when the library came from a Liberty file and has
    /// the cell. When a library holds one name twice, the first cell counts.
    #[must_use]
    pub fn logic(&self, name: &str) -> Option<&CellLogic> {
        self.index.get(name).and_then(|i| self.logic.get(*i))
    }

    /// The cell named `name`, if the library has it. When a library holds one name twice, the
    /// first cell counts.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&CellInfo> {
        self.index.get(name).map(|i| &self.cells[*i])
    }

    /// The cells, in file order.
    #[must_use]
    pub fn cells(&self) -> &[CellInfo] {
        &self.cells
    }

    /// Whether the library has no cell (the state of a run without a Liberty input).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Splits the connections of an instance of the clock gate cell `cell` into the gate and
    /// the rest. `conns` are the pins that the instance binds. The gate holds the signals of
    /// the clock, enable, test enable and gated clock
    /// pins; `rest` holds every other connection (the enable and the test enable among them).
    /// The clock and the gated clock are not kept: the gate node carries them. The cell
    /// instance stays when `rest` holds any pin besides the enable and the test enable
    /// ([`GateSplit::keeps_instance`]): a gate with only those is modelled whole by the gate
    /// node, its enable reaches the registers it clocks, and the miter compares it through
    /// them.
    ///
    /// # Errors
    ///
    /// The reason, as text, when `cell` is not a clock gate of this library or the instance
    /// does not bind the clock, enable or gated clock pin of the gate with the direction of
    /// the library.
    pub fn split_gate(&self, cell: &str, conns: &[Conn]) -> Result<GateSplit, String> {
        let Some(info) = self.get(cell) else {
            return Err(format!("the library has no cell `{cell}`"));
        };
        let Some(g) = &info.clock_gate else {
            return Err(format!("the cell `{cell}` is not an integrated clock gate"));
        };
        let find = |pin: &str, dir: Dir| {
            conns
                .iter()
                .find(|c| c.port == pin && c.dir == dir)
                .map(|c| c.sig)
        };
        let need = |what: &str, pin: &str, dir: Dir| {
            find(pin, dir).ok_or_else(|| {
                format!("the clock gate `{cell}` does not bind its {what} pin `{pin}` as an {dir}")
            })
        };
        let clk = need("clock", &g.clock, Dir::In)?;
        let en = need("enable", &g.enable, Dir::In)?;
        let gclk = need("gated clock", &g.out, Dir::Out)?;
        let te = match g.test.as_deref() {
            None => TestPin::None,
            Some(t) => find(t, Dir::In).map_or(TestPin::Open, TestPin::Bound),
        };
        let gone = [(g.clock.as_str(), Dir::In), (g.out.as_str(), Dir::Out)];
        let rest: Vec<Conn> = conns
            .iter()
            .filter(|c| !gone.iter().any(|(p, d)| *p == c.port && *d == c.dir))
            .cloned()
            .collect();
        let gate_input =
            |c: &Conn| c.dir == Dir::In && (c.port == g.enable || g.test.as_ref() == Some(&c.port));
        let other_pins = rest.iter().any(|c| !gate_input(c));
        Ok(GateSplit {
            clk,
            en,
            te,
            gclk,
            rest,
            other_pins,
        })
    }
}

/// The test enable of an instance of a clock gate cell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TestPin {
    /// The cell has no test pin: the test enable is 0.
    None,
    /// The instance leaves the test pin open: it reads a net without a driver, not 0.
    Open,
    /// The signal on the pin.
    Bound(SigId),
}

/// An instance of a clock gate cell, taken apart by [`CellLib::split_gate`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GateSplit {
    /// The signal on the clock pin.
    pub clk: SigId,
    /// The signal on the enable pin.
    pub en: SigId,
    /// The test enable.
    pub te: TestPin,
    /// The signal that the gated clock pin drives.
    pub gclk: SigId,
    /// The other connections, which stay on the cell instance if it is kept.
    pub rest: Vec<Conn>,
    /// Whether `rest` holds a pin besides the enable and the test enable.
    other_pins: bool,
}

impl GateSplit {
    /// Whether the cell instance of the other pins stays: when it holds any pin besides the
    /// enable and the test enable, so the miter pairs it with the other side and compares
    /// that pin. With only those two the instance holds nothing the gate node does not model,
    /// and it is dropped on every side alike, so a library gate pairs with an RTL gate (a
    /// latch and an `and`) as well as with the same cell.
    #[must_use]
    pub fn keeps_instance(&self) -> bool {
        self.other_pins
    }
}

impl std::fmt::Display for Dir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Dir::In => "input",
            Dir::Out => "output",
        })
    }
}

/// The cells of `lib`: pin directions and clock gates.
///
/// # Errors
///
/// `EQV0334` for each cell that has `clock_gating_integrated_cell` in a supported style but
/// does not mark exactly one clock pin, one enable pin and one gated clock pin with the right
/// direction, or marks more than one test pin.
pub fn from_liberty(lib: &Library) -> Result<CellLib, Vec<Diagnostic>> {
    let mut out = CellLib::default();
    let mut errs = Vec::new();
    for cell in &lib.cells {
        let pins = pins_of(cell);
        let clock_gate = match gate_style(cell) {
            Some(()) => match gate_pins(cell, &pins) {
                Ok(g) => Some(g),
                Err(why) => {
                    errs.push(Diagnostic::new(
                        EQV0334,
                        format!("the clock gate cell `{}` {why}", cell.name),
                    ));
                    None
                }
            },
            None => None,
        };
        if !out.index.contains_key(&cell.name) {
            out.index.insert(cell.name.clone(), out.cells.len());
            if let Some(i) = inert_of(cell) {
                out.inert.insert(cell.name.clone(), i);
            }
            for p in &pins {
                // A bus whose members the type does not number is refused where it is bound.
                let shape = if cell.buses.iter().any(|b| b.attrs.name == p.name) {
                    bus_shape(lib, cell, &p.name)
                } else {
                    Ok(PinShape {
                        width: 1,
                        runs_down: true,
                        bus: false,
                        first: 0,
                        last: 0,
                    })
                };
                out.shapes
                    .insert((cell.name.clone(), p.name.clone()), shape);
            }
        }
        for name in inouts_of(cell) {
            let shape = if cell.buses.iter().any(|b| b.attrs.name == name) {
                bus_shape(lib, cell, &name)
            } else {
                Ok(PinShape {
                    width: 1,
                    runs_down: true,
                    bus: false,
                    first: 0,
                    last: 0,
                })
            };
            out.shapes.insert((cell.name.clone(), name), shape);
        }
        out.logic.push(logic_of(cell, &pins));
        out.cells.push(CellInfo {
            name: cell.name.clone(),
            pins: pins.iter().map(|p| (p.name.clone(), p.dir)).collect(),
            inouts: inouts_of(cell),
            clock_gate,
        });
    }
    if errs.is_empty() { Ok(out) } else { Err(errs) }
}

/// The shape of the bus `name` of `cell` from its `type` group (the cell's, else the library's):
/// `bit_from` is the most significant bit and `bit_to` the least (Liberty Reference Manual
/// R-2020.09, p. 91). Both must be given as whole numbers; a `bit_width` must equal the range they
/// give and a `downto` must agree with their order. There is no default: `Err` with the reason
/// otherwise.
///
/// # Errors
/// The reason, as text, when the type does not number the members of the bus.
pub fn bus_shape(lib: &Library, cell: &Cell, name: &str) -> Result<PinShape, String> {
    let bus = cell
        .buses
        .iter()
        .find(|b| b.attrs.name == name)
        .ok_or_else(|| format!("`{name}` is no bus of the cell"))?;
    let ty = bus
        .bus_type
        .as_ref()
        .ok_or_else(|| "the bus names no `type` group".to_owned())?;
    let t = cell
        .types
        .iter()
        .chain(&lib.types)
        .find(|t| t.name == ty.value)
        .ok_or_else(|| {
            format!(
                "the cell and its file define no `type` group `{}`",
                ty.value
            )
        })?;
    let int = |what: &str, n: Option<f64>| -> Result<i64, String> {
        match n {
            None => Err(format!("the type `{}` has no `{what}`", t.name)),
            Some(v) if v.fract() == 0.0 && (0.0..4_294_967_296.0).contains(&v) =>
            {
                #[allow(clippy::cast_possible_truncation, reason = "range checked")]
                Ok(v as i64)
            }
            Some(v) => Err(format!(
                "`{what}` of the type `{}` is {v}, not a whole number from 0 below 2^32",
                t.name
            )),
        }
    };
    let from = int("bit_from", t.bit_from.as_ref().map(|n| n.value))?;
    let to = int("bit_to", t.bit_to.as_ref().map(|n| n.value))?;
    let width = (from - to).abs() + 1;
    // Exact: the width is at most 2^32, well inside the 52 bits of an `f64`.
    #[allow(clippy::cast_precision_loss, reason = "at most 2^32")]
    let width_f = width as f64;
    if let Some(w) = &t.bit_width
        && (w.value - width_f).abs() > 0.0
    {
        return Err(format!(
            "`bit_width` of the type `{}` is {}, but `bit_from` {from} and `bit_to` {to} give {width}",
            t.name, w.value
        ));
    }
    match t.downto {
        Some(true) if from < to => {
            return Err(format!(
                "the type `{}` has `downto : true`, but `bit_from` {from} is below `bit_to` {to}",
                t.name
            ));
        }
        Some(false) if from > to => {
            return Err(format!(
                "the type `{}` has `downto : false`, but `bit_from` {from} is above `bit_to` {to}",
                t.name
            ));
        }
        _ => {}
    }
    Ok(PinShape {
        width: u32::try_from(width).map_err(|_| "the bus is too wide".to_owned())?,
        runs_down: to == 0,
        bus: true,
        first: u32::try_from(from).map_err(|_| "the bus is too wide".to_owned())?,
        last: u32::try_from(to).map_err(|_| "the bus is too wide".to_owned())?,
    })
}

/// Parses an expression, with the reason as text when it does not parse.
fn parse_expr(what: &str, text: &craft_format::Spanned<String>) -> Result<Expr, String> {
    craft_liberty::expr::parse(&text.value, text.span, "liberty")
        .map_err(|d| format!("{what}: {}", d.message))
}

fn opt_expr(
    what: &str,
    text: Option<&craft_format::Spanned<String>>,
) -> Result<Option<Expr>, String> {
    text.map(|t| parse_expr(what, t)).transpose()
}

/// The `function`, `three_state` and `ff` or `latch` data of a cell. A function that does not
/// parse, a bus with a function or a state table gives a `problem` instead, so that one odd cell
/// of a library does not keep the library from being read. A bus without a function (a memory
/// view) is a pin of a black box.
fn logic_of(cell: &Cell, pins: &[PinRow<'_>]) -> CellLogic {
    let mut out = CellLogic::default();
    if let Err(why) = fill_logic(cell, pins, &mut out) {
        out.problem = Some(why);
    }
    out
}

fn fill_logic(cell: &Cell, pins: &[PinRow<'_>], out: &mut CellLogic) -> Result<(), String> {
    let has_function = |p: &Pin| p.function.is_some() || p.three_state.is_some();
    let functional = cell.seq.is_some()
        || cell.pins.iter().any(has_function)
        || cell
            .buses
            .iter()
            .any(|b| has_function(&b.attrs) || b.pins.iter().any(has_function));
    if functional && !cell.buses.is_empty() {
        return Err(
            "the cell has a function and a bus or bundle group, which the checker does not blast"
                .into(),
        );
    }
    if cell.has_statetable {
        return Err("the cell has a statetable group, which the checker does not blast".into());
    }
    // An `inout` pin of a cell without a function is a wire pin (see `crate::wires`); a cell with
    // a function and an `inout` pin is a bidirectional driver, which the model does not have.
    if let Some(p) = cell.pins.iter().find(|p| {
        let dir = p.direction.as_deref().map(str::trim);
        !(matches!(dir, Some("input" | "output")) || (!functional && dir == Some("inout")))
    }) {
        return Err(format!(
            "the pin `{}` has direction `{}`, but the model has only input and output",
            p.name,
            p.direction.as_deref().unwrap_or("(none)")
        ));
    }
    for p in pins.iter().filter(|p| p.dir == Dir::Out) {
        out.outputs.push(OutputFn {
            pin: p.name.clone(),
            function: opt_expr(
                &format!("function of pin `{}`", p.name),
                p.src.function.as_ref(),
            )?,
            three_state: opt_expr(
                &format!("three_state of pin `{}`", p.name),
                p.src.three_state.as_ref(),
            )?,
        });
    }
    if let Some(s) = &cell.seq {
        let e = |what: &str, t: Option<&craft_format::Spanned<String>>| opt_expr(what, t);
        out.seq = Some(SeqFn {
            latch: s.kind == SeqKind::Latch,
            state: s.state.clone(),
            clocked_on: e("clocked_on", s.clocked_on.as_ref())?,
            next_state: e("next_state", s.next_state.as_ref())?,
            clear: e("clear", s.clear.as_ref())?,
            preset: e("preset", s.preset.as_ref())?,
            clocked_on_also: s.clocked_on_also.is_some(),
            clear_preset_var1: s.clear_preset_var1.as_ref().map(|v| v.value.clone()),
            clear_preset_var2: s.clear_preset_var2.as_ref().map(|v| v.value.clone()),
        });
    }
    Ok(())
}

/// A pin with its direction and the gate attributes of its group.
struct PinRow<'a> {
    name: String,
    dir: Dir,
    src: &'a Pin,
}

fn dir_of(text: Option<&str>) -> Option<Dir> {
    match text.map(str::trim) {
        Some("input") => Some(Dir::In),
        Some("output") => Some(Dir::Out),
        _ => None,
    }
}

/// The pins of the cell with an input or output direction: the `pin` groups, then each bus
/// under the name of the bus. A bus takes the direction of its own attribute, else of its first
/// member pin that has one.
fn pins_of(cell: &Cell) -> Vec<PinRow<'_>> {
    let mut v: Vec<PinRow<'_>> = cell
        .pins
        .iter()
        .filter_map(|p| {
            dir_of(p.direction.as_deref()).map(|dir| PinRow {
                name: p.name.clone(),
                dir,
                src: p,
            })
        })
        .collect();
    for b in &cell.buses {
        let dir = dir_of(b.attrs.direction.as_deref())
            .or_else(|| b.pins.iter().find_map(|p| dir_of(p.direction.as_deref())));
        if let Some(dir) = dir {
            v.push(PinRow {
                name: b.attrs.name.clone(),
                dir,
                src: &b.attrs,
            });
        }
    }
    v
}

/// Why `cell` cannot change a logic value. Every group that can hold a state and every pin that is
/// not said to be an input keeps the cell in the check: a pin without a direction, a pin with a
/// `function` or a `three_state`, a bus whose own group gives no direction (its members may not all
/// be listed) and a bus with a member that says something else. The supply pins (`pg_pin`) are no
/// signal pins.
fn inert_of(cell: &Cell) -> Option<Inert> {
    let input = |p: &Pin| {
        dir_of(p.direction.as_deref()) == Some(Dir::In)
            && p.function.is_none()
            && p.three_state.is_none()
    };
    let member = |p: &Pin| {
        (p.direction.is_none() || dir_of(p.direction.as_deref()) == Some(Dir::In))
            && p.function.is_none()
            && p.three_state.is_none()
    };
    if cell.seq.is_some()
        || cell.has_statetable
        || cell.has_state_group
        || cell.clock_gating_integrated_cell.is_some()
    {
        return None;
    }
    if cell.pins.is_empty() && cell.buses.is_empty() {
        return Some(Inert::Supply);
    }
    let all = cell.pins.iter().all(input)
        && cell
            .buses
            .iter()
            .all(|b| input(&b.attrs) && b.pins.iter().all(member));
    all.then_some(Inert::Inputs)
}

/// The pins and buses of `cell` that are `inout` pins, in file order. A pin of a supply group
/// is no pin of the cell here.
fn inouts_of(cell: &Cell) -> Vec<String> {
    let is = |d: &Option<String>| d.as_deref().is_some_and(|d| d.trim() == "inout");
    let mut v: Vec<String> = cell
        .pins
        .iter()
        .filter(|p| is(&p.direction))
        .map(|p| p.name.clone())
        .collect();
    for b in &cell.buses {
        if is(&b.attrs.direction) || b.pins.iter().any(|p| is(&p.direction)) {
            v.push(b.attrs.name.clone());
        }
    }
    v
}

/// Whether the cell is a clock gate of the form of [`crate::ir::ClockGate`].
fn gate_style(cell: &Cell) -> Option<()> {
    let style = cell.clock_gating_integrated_cell.as_ref()?;
    let s = style.value.trim();
    let s = s.strip_suffix("_obs").unwrap_or(s);
    matches!(s, "latch_posedge" | "latch_posedge_precontrol").then_some(())
}

fn gate_pins(_cell: &Cell, pins: &[PinRow<'_>]) -> Result<GatePins, String> {
    let marked = |f: fn(&Pin) -> Option<bool>, dir: Dir| -> Vec<&PinRow<'_>> {
        pins.iter()
            .filter(|p| f(p.src) == Some(true) && p.dir == dir)
            .collect()
    };
    let one = |what: &str, attr: &str, v: Vec<&PinRow<'_>>| -> Result<String, String> {
        match v.as_slice() {
            [p] => Ok(p.name.clone()),
            [] => Err(format!(
                "has no {what} pin marked `{attr}` with that direction"
            )),
            _ => Err(format!("marks several {what} pins with `{attr}`")),
        }
    };
    let clock = one(
        "clock input",
        "clock_gate_clock_pin",
        marked(|p| p.clock_gate_clock_pin, Dir::In),
    )?;
    let enable = one(
        "enable input",
        "clock_gate_enable_pin",
        marked(|p| p.clock_gate_enable_pin, Dir::In),
    )?;
    let out = one(
        "gated clock output",
        "clock_gate_out_pin",
        marked(|p| p.clock_gate_out_pin, Dir::Out),
    )?;
    let tests = marked(|p| p.clock_gate_test_pin, Dir::In);
    let test = match tests.as_slice() {
        [] => None,
        [p] => Some(p.name.clone()),
        _ => return Err("marks several test enable pins with `clock_gate_test_pin`".to_owned()),
    };
    Ok(GatePins {
        clock,
        enable,
        test,
        out,
    })
}
