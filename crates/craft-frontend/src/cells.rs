//! The modules of the RTL that stand for library cells, for every reader that gives Word IR.
//!
//! A module stands for a cell when an entry of the `black_boxes` of `elaborate` names it
//! ([`BlackBoxes`]). [`Cells`] holds the library modules of the Word IR: one per cell, with the
//! ports of the first module that stands for it and one more for each output or pad that this
//! leaves out or, for a cell that the RTL instantiates by its name first, one port per pin.
//! [`Cells::black_box`] gives each port of a later module its place among them. Nothing here
//! reads the exchange of slang.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use craft_api::diag::{Diagnostic, Location};
use craft_db::LibSet;
use craft_db::library::{ArcKind, FnVar, Function, Master, MasterPin, PinDirection, PinUse};
use craft_word::{OpSpec, ValueId, WModuleId, WordIr};

use crate::codes::{
    BLACK_BOX_DUPLICATE, RTL0226, RTL0266, RTL0267, RTL0268, RTL0269, RTL0270, RTL0271, RTL0278,
    VHDL_BLACK_BOX_LIBRARY,
};

/// A module definition of the RTL that stands for a library cell: each module of definition
/// `module` whose parameters are exactly `parameters`, apart from those named in `ignore`, is
/// not lowered, and its instances are instances of the library cell `cell`
/// ([`Cells::black_box`] has the port rule).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlackBox {
    /// The name of the module definition.
    pub module: String,
    /// Parameter names and values, as the text that slang gives for the value. A module
    /// matches when it has each of them with that value and no other parameter outside
    /// `ignore`.
    pub parameters: Vec<(String, String)>,
    /// The parameters that do not change what the cell is (a simulation setting), which a
    /// module may have with any value.
    pub ignore: Vec<String>,
    /// The library cell.
    pub cell: String,
}

impl BlackBox {
    /// Whether the entry matches the module of definition `module` with `parameters`: the same
    /// definition, and exact: every parameter of the module that the entry does not leave out is
    /// listed with its value, and the entry lists no parameter the module does not have. The one
    /// rule that decides what a black box is.
    #[must_use]
    pub fn matches(&self, module: &str, parameters: &[(&str, &str)]) -> bool {
        if self.module != module {
            return false;
        }
        let ignored = |name: &str| self.ignore.iter().any(|i| i == name);
        let kept = parameters.iter().filter(|(n, _)| !ignored(n)).count();
        kept == self.parameters.len()
            && self
                .parameters
                .iter()
                .all(|(n, v)| !ignored(n) && parameters.contains(&(n.as_str(), v.as_str())))
    }
}

/// The cells that modules of the sources can stand for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Library<'a> {
    /// The loaded library set.
    pub libs: Option<&'a LibSet>,
    /// The `black_boxes` of `elaborate`.
    pub black_boxes: &'a [BlackBox],
}

/// The black-box entries of a run, and which of them matched a module.
#[derive(Debug)]
pub struct BlackBoxes<'a> {
    entries: &'a [BlackBox],
    used: Vec<bool>,
}

impl<'a> BlackBoxes<'a> {
    /// The entries, none matched yet.
    #[must_use]
    pub fn new(entries: &'a [BlackBox]) -> BlackBoxes<'a> {
        BlackBoxes {
            entries,
            used: vec![false; entries.len()],
        }
    }

    /// The cell of the module of definition `module` with `parameters`: `None` when no entry
    /// names its definition. Marks the entries that match.
    ///
    /// # Errors
    /// `RTL0266` when entries name the definition and none matches, `RTL0269` for a top, and
    /// `RTL0270` when entries of several cells match.
    pub fn cell_of(
        &mut self,
        module: &str,
        parameters: &[(&str, &str)],
        is_top: bool,
        at: &Location,
    ) -> Result<Option<&'a str>, Diagnostic> {
        self.cell_by(module, parameters, is_top, at, |b| {
            b.matches(module, parameters)
        })
    }

    /// [`Self::cell_of`] with a match rule of the caller, such as one for names without case.
    ///
    /// # Errors
    /// As [`Self::cell_of`].
    pub fn cell_by(
        &mut self,
        module: &str,
        parameters: &[(&str, &str)],
        is_top: bool,
        at: &Location,
        fits: impl Fn(&BlackBox) -> bool,
    ) -> Result<Option<&'a str>, Diagnostic> {
        if !self.entries.iter().any(|b| b.module == module) {
            return Ok(None);
        }
        let mut cells: Vec<&str> = Vec::new();
        for (b, used) in self.entries.iter().zip(&mut self.used) {
            if fits(b) {
                *used = true;
                if !cells.contains(&b.cell.as_str()) {
                    cells.push(&b.cell);
                }
            }
        }
        let error = |code, message: String| Diagnostic::new(code, message).at(at.clone());
        match cells.as_slice() {
            [] => Err(error(
                RTL0266,
                format!(
                    "module `{module}` is a black box, but no black-box entry matches its parameters: {}",
                    param_text(parameters)
                ),
            )),
            [_] if is_top => Err(error(
                RTL0269,
                format!(
                    "module `{module}` is a black box and a top module, so no instance of it can be a cell"
                ),
            )),
            [cell] => Ok(Some(cell)),
            more => Err(error(
                RTL0270,
                format!(
                    "module `{module}` ({}) matches black-box entries of the cells {}",
                    param_text(parameters),
                    more.iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        }
    }

    /// One warning `RTL0268` for each entry that matched no module, in the order of the entries.
    #[must_use]
    pub fn unused(&self) -> Vec<Diagnostic> {
        self.unused_where(|_| true)
    }

    /// [`Self::unused`] for the entries for which `is_sure` holds, such as in a design that is
    /// refused and not read as a whole.
    #[must_use]
    pub fn unused_where(&self, is_sure: impl Fn(&BlackBox) -> bool) -> Vec<Diagnostic> {
        let unused = self.entries.iter().zip(&self.used);
        let unused = unused.filter(|(b, is_used)| !**is_used && is_sure(b));
        unused
            .map(|(b, _)| {
                let parameters: Vec<(&str, &str)> = b
                    .parameters
                    .iter()
                    .map(|(n, v)| (n.as_str(), v.as_str()))
                    .collect();
                Diagnostic::new(
                    RTL0268,
                    format!(
                        "black-box entry `{}` ({}) for cell `{}` matches no module of the design",
                        b.module,
                        param_text(&parameters),
                        b.cell
                    ),
                )
            })
            .collect()
    }
}

/// `NAME=VALUE` pairs joined by `, `, or `no parameters`.
fn param_text(params: &[(&str, &str)]) -> String {
    if params.is_empty() {
        return "no parameters".to_owned();
    }
    params
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The error `RTL0278` for the module `module`, which has an output and no body and is
/// instantiated `instances` times. Such a module is a library cell or a black box that was not
/// bound, and its outputs would be undriven.
#[must_use]
pub fn no_body(module: &str, instances: u32, at: Location) -> Diagnostic {
    Diagnostic::new(
        RTL0278,
        format!(
            "module `{module}` has ports and no body, so none of its outputs is driven, and it is instantiated {instances} time(s); bind it to a library cell or declare it a macro (a `black_boxes` entry of `elaborate`)"
        ),
    )
    .at(at)
    .with_payload(serde_json::json!({ "module": module, "instances": instances }))
}

/// The error `RTL0465` for the entry of the entity `entity` of VHDL, of which each of `libraries`
/// has one at the place beside it.
#[must_use]
pub fn several_libraries(entity: &str, libraries: &[(&str, Location)]) -> Diagnostic {
    let names: Vec<&str> = libraries.iter().map(|(name, _)| *name).collect();
    let message = format!(
        "black-box entry `{entity}` names an entity of several libraries: {}; name it as `library.entity`",
        names.join(", ")
    );
    let places = libraries.iter().map(|(_, at)| at.clone());
    places.fold(
        Diagnostic::new(VHDL_BLACK_BOX_LIBRARY, message),
        Diagnostic::at,
    )
}

/// The error `RTL0465` for the entry `entry` that names each of `of`, entities and components of
/// VHDL with their names and places, where a library does not say which one it means.
#[must_use]
pub fn several_entities(entry: &str, of: &[(String, Location)]) -> Diagnostic {
    let names: Vec<&str> = of.iter().map(|(name, _)| name.as_str()).collect();
    let message = format!(
        "black-box entry `{entry}` names {}, and an entry stands for one of them; give the others another name",
        names.join(" and ")
    );
    let places = of.iter().map(|(_, at)| at.clone());
    places.fold(
        Diagnostic::new(VHDL_BLACK_BOX_LIBRARY, message),
        Diagnostic::at,
    )
}

/// The error `RTL0012` for the entry `of`, which names a parameter twice: as `name` and as
/// `again`, which differ in their case only, or not at all.
#[must_use]
pub fn parameter_twice(of: &BlackBox, name: &str, again: &str) -> Diagnostic {
    let mut message = format!(
        "black-box entry `{}` for cell `{}` names the parameter `{name}` twice",
        of.module, of.cell
    );
    if again != name {
        let _ = write!(message, ", also as `{again}`: a name of VHDL has no case");
    }
    Diagnostic::new(BLACK_BOX_DUPLICATE, message)
}

/// The direction of a port of a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dir {
    /// An input.
    In,
    /// An output.
    Out,
    /// An inout.
    InOut,
}

/// A port of the library module of a cell.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CellPort {
    /// The name.
    pub name: String,
    /// The direction.
    pub dir: Dir,
    /// The width in bits.
    pub width: u32,
}

/// The module of the RTL that stands for a cell, for the messages.
#[derive(Clone, Copy, Debug)]
pub struct Standing<'a> {
    /// The definition of the module.
    pub module: &'a str,
    /// The cell.
    pub cell: &'a str,
    /// Where the module is.
    pub at: &'a Location,
}

impl Standing<'_> {
    fn error(&self, code: craft_api::diag::Code, what: &str) -> Diagnostic {
        let message = format!(
            "black box `{}` as cell `{}`: {what}",
            self.module, self.cell
        );
        Diagnostic::new(code, message).at(self.at.clone())
    }

    /// Checks that bit `k` of the port `port` is the declared bit `k`: it is for a packed type of
    /// `width` bits whose every packed range, in `ranges` with its left and right bound, runs
    /// down to 0 (`[n:0]`) and whose ranges make up the width.
    ///
    /// # Errors
    /// `RTL0271` when it is not.
    pub fn check_ranges(
        &self,
        port: &str,
        ranges: &[(i64, i64)],
        width: u64,
    ) -> Result<(), Diagnostic> {
        let size = ranges.iter().fold(1u64, |n, (l, r)| {
            n.saturating_mul(l.abs_diff(*r).saturating_add(1))
        });
        if ranges.iter().all(|(l, r)| *r == 0 && l >= r) && width.is_multiple_of(size) {
            return Ok(());
        }
        let text = ranges.iter().fold(String::new(), |mut t, (l, r)| {
            let _ = write!(t, "[{l}:{r}]");
            t
        });
        Err(self.error(
            RTL0271,
            &format!(
                "port `{port}` is declared {text}; the bits bind to the pins `{port}[k]` only when every packed range runs down to 0 and the width is a whole number of the elements of the ranges"
            ),
        ))
    }

    /// The error `RTL0271` for the port `port`, whose type is `kind` (`an unpacked array`).
    #[must_use]
    pub fn unpacked(&self, port: &str, kind: &str) -> Diagnostic {
        self.error(
            RTL0271,
            &format!(
                "port `{port}` is {kind}, which has no packed bit order to bind to the pins `{port}[k]`"
            ),
        )
    }

    /// The error `RTL0271` for the port `port`, whose type has several leaves.
    #[must_use]
    pub fn several_leaves(&self, port: &str) -> Diagnostic {
        self.error(
            RTL0271,
            &format!("port `{port}` has several leaves, which have no packed bit order"),
        )
    }
}

/// A library module of the Word IR and its ports.
#[derive(Clone, Debug)]
pub struct CellModule {
    /// The library module.
    pub word: WModuleId,
    /// Its ports: those of the first module that stands for the cell in their order and then
    /// the outputs and pads that it leaves out, or those of the pins.
    pub ports: Vec<CellPort>,
    /// The pins of each port, bit 0 first.
    pins: Vec<Vec<usize>>,
}

/// The library modules of a run, by the name of the cell; each is made when it is first used.
#[derive(Debug)]
pub struct Cells<'a> {
    libs: Option<&'a LibSet>,
    made: BTreeMap<String, CellModule>,
    /// The placeholders, by the name of the module and the ports.
    foreign: BTreeMap<String, BTreeMap<Vec<CellPort>, WModuleId>>,
}

/// Whether a pin carries a signal.
pub(crate) fn is_signal(pin: &MasterPin) -> bool {
    matches!(pin.use_, PinUse::Signal | PinUse::Clock)
}

impl<'a> Cells<'a> {
    /// No module yet, with the cells of `libs`.
    #[must_use]
    pub fn new(libs: Option<&'a LibSet>) -> Cells<'a> {
        Cells {
            libs,
            made: BTreeMap::new(),
            foreign: BTreeMap::new(),
        }
    }

    /// The cell `cell` of the library set.
    #[must_use]
    pub fn master(&self, cell: &str) -> Option<&'a Master> {
        let libs = self.libs?;
        libs.cell(cell).map(|id| libs.master(id))
    }

    /// The library module of `cell`, which an instance names: one port of one bit per signal
    /// pin.
    ///
    /// # Errors
    /// `RTL0226` when the library set does not have the cell, and an error of the Word IR.
    pub fn library(
        &mut self,
        ir: &mut WordIr,
        cell: &str,
        at: &Location,
    ) -> Result<&CellModule, Diagnostic> {
        if !self.made.contains_key(cell) {
            let Some(master) = self.master(cell) else {
                let why = if self.libs.is_some() {
                    "it is not a cell of the loaded library set"
                } else {
                    "no library set is loaded to take it from"
                };
                return Err(Diagnostic::new(
                    RTL0226,
                    format!("module `{cell}` is instantiated and not defined, and {why}"),
                )
                .at(at.clone()));
            };
            let (pins, ports): (Vec<_>, Vec<_>) = master
                .pins
                .iter()
                .enumerate()
                .filter(|(_, pin)| is_signal(pin))
                .filter_map(|(k, pin)| {
                    let dir = match pin.direction {
                        PinDirection::Input => Dir::In,
                        PinDirection::Output => Dir::Out,
                        _ => return None,
                    };
                    let name = pin.name.clone();
                    let port = CellPort {
                        name,
                        dir,
                        width: 1,
                    };
                    Some((vec![k], port))
                })
                .unzip();
            let made = add_module(ir, cell, master, ports, pins)?;
            self.made.insert(cell.to_owned(), made);
        }
        Ok(&self.made[cell])
    }

    /// The library module of the cell that a module of the RTL stands for, and the place in it
    /// of each port of `ports`, in their order. A port `p` of one bit is the pin `p`, or `p[0]`
    /// when the cell has no pin `p`; a port of `w` bits is the pins `p[0]` to `p[w-1]`, bit `k`
    /// on `p[k]` (`sc_synth` reads the pins of a library port by the same rule). Every signal
    /// input of the cell is reached by a port; outputs and pads may be left out.
    ///
    /// The first module that stands for a cell gives the library module its ports, in their
    /// order, and the signal outputs and pads that it leaves out follow them. A later module
    /// shares the library module: each of its ports has the name and the width of one of these,
    /// in any order.
    ///
    /// # Errors
    /// `RTL0267` when a port does not fit the cell or the library module, and an error of the
    /// Word IR.
    pub fn black_box(
        &mut self,
        ir: &mut WordIr,
        of: Standing<'_>,
        mut ports: Vec<CellPort>,
    ) -> Result<(&CellModule, Vec<usize>), Diagnostic> {
        let bad = |what: &str| of.error(RTL0267, what);
        let Some(master) = self.master(of.cell) else {
            return Err(bad(if self.libs.is_some() {
                "the loaded library set has no such cell"
            } else {
                "no library set is loaded"
            }));
        };
        let mut pins = pins_of(master, &ports).map_err(|what| bad(&what))?;
        let mut names = BTreeSet::new();
        if let Some(twice) = ports.iter().find(|p| !names.insert(p.name.as_str())) {
            let name = &twice.name;
            return Err(bad(&format!("two ports are the port `{name}` of the cell")));
        }
        let at = if let Some(made) = self.made.get(of.cell) {
            places(master, made, &ports, &pins).map_err(|what| bad(&what))?
        } else {
            let at = (0..ports.len()).collect();
            for (port, list) in left_out(master, &pins) {
                ports.push(port);
                pins.push(list);
            }
            let made = add_module(ir, of.cell, master, ports, pins)?;
            self.made.insert(of.cell.to_owned(), made);
            at
        };
        Ok((&self.made[of.cell], at))
    }

    /// The library module that holds the place of the module `name` of the other language, as
    /// instances with `ports` see it, until [`crate::link::link`] puts the module there. Nothing is
    /// known of its paths, so each output reads each input. Two component declarations can give
    /// one module other ports, so there is a placeholder for each list of ports.
    ///
    /// # Errors
    /// An error of the Word IR.
    pub fn foreign(
        &mut self,
        ir: &mut WordIr,
        name: &str,
        ports: Vec<CellPort>,
    ) -> Result<WModuleId, Diagnostic> {
        let all = self.foreign.entry(name.to_owned()).or_default();
        if let Some(made) = all.get(&ports) {
            return Ok(*made);
        }
        // `#` is in no name of a cell and in no basic identifier. So the name is never that of a
        // module of the half.
        let own = format!("{name}#{}", all.len());
        let word = ir.add_library_module(&own)?;
        add_ports(ir, word, &ports, |_, inputs| {
            inputs.iter().map(|(_, v)| *v).collect()
        })?;
        all.insert(ports, word);
        Ok(word)
    }
}

/// The place in `made` of each of `ports`, which are on `pins`, or what differs.
fn places(
    master: &Master,
    made: &CellModule,
    ports: &[CellPort],
    pins: &[Vec<usize>],
) -> Result<Vec<usize>, String> {
    let by_name: BTreeMap<&str, usize> = made
        .ports
        .iter()
        .enumerate()
        .map(|(k, p)| (p.name.as_str(), k))
        .collect();
    let mut port_of_pin: BTreeMap<usize, usize> = BTreeMap::new();
    for (k, list) in made.pins.iter().enumerate() {
        port_of_pin.extend(list.iter().map(|pin| (*pin, k)));
    }
    let before = "where another module or an instance names this cell";
    let mut at = Vec::with_capacity(ports.len());
    for (CellPort { name, width, .. }, list) in ports.iter().zip(pins) {
        // The direction is that of the pins, so the same pins have the same direction.
        if let Some(&k) = by_name.get(name.as_str()) {
            let have = made.ports[k].width;
            if have != *width {
                return Err(format!(
                    "port `{name}` has {width} bit(s), and {have} bit(s) {before}"
                ));
            }
            at.push(k);
            continue;
        }
        let others: BTreeSet<usize> = list
            .iter()
            .filter_map(|pin| port_of_pin.get(pin).copied())
            .collect();
        if others.is_empty() {
            let pin = list.first().map_or("", |&k| master.pins[k].name.as_str());
            return Err(format!(
                "port `{name}` is on the pin `{pin}`, which has no port {before}"
            ));
        }
        let others: Vec<String> = others
            .iter()
            .map(|&k| format!("`{}` of {} bit(s)", made.ports[k].name, made.ports[k].width))
            .collect();
        return Err(format!(
            "port `{name}` of {width} bit(s) is on pins that are the port(s) {} {before}",
            others.join(", ")
        ));
    }
    Ok(at)
}

/// A port for each signal output and each pad of the cell that none of `pins` reaches, with
/// its pins, in the order of the first pin. The pins `p[0]` to `p[w-1]` of one direction, none
/// of them reached and with no pin `p` beside them, are one port `p` of `w` bits; every other
/// pin is a port of its own name.
fn left_out(master: &Master, pins: &[Vec<usize>]) -> Vec<(CellPort, Vec<usize>)> {
    let reached: BTreeSet<usize> = pins.iter().flatten().copied().collect();
    let dir_of = |pin: &MasterPin| match pin.direction {
        PinDirection::Output if is_signal(pin) => Some(Dir::Out),
        PinDirection::Inout if is_signal(pin) || pin.use_ == PinUse::Analog => Some(Dir::InOut),
        _ => None,
    };
    let bit = |name| craft_core::names::split_bus_bit(name, ('[', ']'));
    let mut buses: BTreeMap<&str, BTreeMap<i32, usize>> = BTreeMap::new();
    let mut scalars: BTreeSet<&str> = BTreeSet::new();
    for (k, pin) in master.pins.iter().enumerate() {
        match bit(&pin.name) {
            Some((base, index)) => drop(buses.entry(base).or_default().insert(index, k)),
            None => drop(scalars.insert(&pin.name)),
        }
    }
    // Per base: the pins of the bus, bit 0 first, when it is left out as a whole.
    let whole: BTreeMap<&str, Vec<usize>> = buses
        .into_iter()
        .filter_map(|(base, bits)| {
            let mut dir = None;
            let is_whole = !scalars.contains(base)
                && bits.iter().zip(0..).all(|((&index, &k), want)| {
                    let own = dir_of(&master.pins[k]);
                    let same = own.is_some() && *dir.get_or_insert(own) == own;
                    index == want && same && !reached.contains(&k)
                });
            is_whole.then(|| (base, bits.into_values().collect()))
        })
        .collect();
    let mut taken = BTreeSet::new();
    let mut out = Vec::new();
    for (k, pin) in master.pins.iter().enumerate() {
        let Some(dir) = dir_of(pin) else { continue };
        if reached.contains(&k) || taken.contains(&k) {
            continue;
        }
        let bus = bit(&pin.name).and_then(|(base, _)| Some((base, whole.get(base)?)));
        let (name, list) = bus.map_or_else(
            || (pin.name.as_str(), vec![k]),
            |(base, list)| (base, list.clone()),
        );
        taken.extend(list.iter().copied());
        let port = CellPort {
            name: name.to_owned(),
            dir,
            width: u32::try_from(list.len()).unwrap_or(u32::MAX),
        };
        out.push((port, list));
    }
    out
}

/// Adds `ports` to the library module `word`, the inputs first. `reads` gives the inputs that
/// reach the output at a position of `ports`, from the position and the value of each input.
fn add_ports(
    ir: &mut WordIr,
    word: WModuleId,
    ports: &[CellPort],
    reads: impl Fn(usize, &[(usize, ValueId)]) -> Vec<ValueId>,
) -> Result<(), Diagnostic> {
    // The inputs first, so that an output can name the inputs it depends on.
    let mut inputs = Vec::new();
    for (k, CellPort { name, dir, width }) in ports.iter().enumerate() {
        if *dir == Dir::In {
            let width = *width;
            let op = ir.add_op(word, OpSpec::Input { name, width }, None, None)?;
            inputs.push((k, ValueId::new(ir.op_results(op).start)));
        }
    }
    for (k, CellPort { name, dir, width }) in ports.iter().enumerate() {
        let width = *width;
        match dir {
            Dir::In => {}
            Dir::InOut => {
                ir.add_inout(word, name, width)?;
            }
            Dir::Out => {
                let deps = &reads(k, &inputs);
                let output = OpSpec::LibraryOutput { name, width, deps };
                ir.add_op(word, output, None, None)?;
            }
        }
    }
    Ok(())
}

/// The pins of each port, bit 0 first, or what does not fit.
fn pins_of(master: &Master, ports: &[CellPort]) -> Result<Vec<Vec<usize>>, String> {
    let pin_of = |name: &str| master.pins.iter().position(|p| p.name == name);
    let mut pins: Vec<Vec<usize>> = Vec::with_capacity(ports.len());
    for CellPort { name, dir, width } in ports {
        let names: Vec<String> = if *width == 1 && pin_of(name).is_some() {
            vec![name.clone()]
        } else {
            (0..*width)
                .map(|k| craft_core::names::bus_bit_name(name, k))
                .collect()
        };
        let mut list = Vec::with_capacity(names.len());
        for n in &names {
            let Some(k) = pin_of(n) else {
                return Err(format!(
                    "port `{name}` needs the pin `{n}`, which the cell lacks"
                ));
            };
            let pin = &master.pins[k];
            let (want, what, fits) = match dir {
                Dir::In => (PinDirection::Input, "input", is_signal(pin)),
                Dir::Out => (PinDirection::Output, "output", is_signal(pin)),
                // A pad pin is a signal or an analog pin; the supply pins are no ports.
                Dir::InOut => (
                    PinDirection::Inout,
                    "inout",
                    is_signal(pin) || pin.use_ == PinUse::Analog,
                ),
            };
            if !fits || pin.direction != want {
                return Err(format!(
                    "the pin `{n}` of port `{name}` is not a signal {what} of the cell"
                ));
            }
            list.push(k);
        }
        pins.push(list);
    }
    let reached: BTreeSet<usize> = pins.iter().flatten().copied().collect();
    let missed =
        master.pins.iter().enumerate().find(|(k, p)| {
            is_signal(p) && p.direction == PinDirection::Input && !reached.contains(k)
        });
    match missed {
        Some((_, p)) => Err(format!(
            "the signal input pin `{}` of the cell is reached by no port",
            p.name
        )),
        None => Ok(pins),
    }
}

/// The library module of `cell` with `ports`, each on its `pins`, bit 0 first.
fn add_module(
    ir: &mut WordIr,
    cell: &str,
    master: &Master,
    ports: Vec<CellPort>,
    pins: Vec<Vec<usize>>,
) -> Result<CellModule, Diagnostic> {
    let word = ir.add_library_module(cell)?;
    // An input reaches an output through a combinational arc of the cell. The data inputs
    // of the storage of a flop or a latch (the pins of `next_state`) reach the outputs
    // through the storage, which breaks the path; the other combinational arcs stay, such as
    // the clock to the output of a clock gate written with a latch.
    let storage: BTreeSet<usize> = master
        .seq
        .iter()
        .filter_map(|q| q.next_state.as_ref())
        .flat_map(function_pins)
        .collect();
    let port_of: BTreeMap<usize, usize> = pins
        .iter()
        .enumerate()
        .flat_map(|(port, list)| list.iter().map(move |pin| (*pin, port)))
        .collect();
    add_ports(ir, word, &ports, |port, inputs| {
        let mut deps: Vec<ValueId> = master
            .arcs
            .iter()
            .filter(|a| {
                a.kind == ArcKind::Combinational
                    && pins[port].contains(&usize::from(a.to))
                    && !storage.contains(&usize::from(a.from))
            })
            .filter_map(|a| {
                let from = port_of.get(&usize::from(a.from))?;
                let at = inputs.binary_search_by_key(from, |(port, _)| *port).ok()?;
                Some(inputs[at].1)
            })
            .collect();
        deps.sort_unstable();
        deps.dedup();
        deps
    })?;
    Ok(CellModule { word, ports, pins })
}

/// The pins that a logic function reads.
fn function_pins(f: &Function) -> Vec<usize> {
    let vars: &[FnVar] = match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(aig) => &aig.vars,
    };
    vars.iter()
        .filter_map(|v| match v {
            FnVar::Pin(p) => Some(usize::from(*p)),
            FnVar::State(_) => None,
        })
        .collect()
}
