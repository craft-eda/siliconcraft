//! The modules that stand for library cells: which they are, and what `astli` is told of the
//! cells that the sources instantiate and do not declare.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use astli_ir::{ModuleId, Modules};
use astli_sema::{Hierarchy, Hir, ParameterEntry, ParameterValue, SymbolKind, SymbolRef, Value};
use astli_syntax::spelled_name;
use craft_api::diag::{Diagnostic, Location};
use craft_core::names::split_bus_bit;
use craft_db::library::{Master, PinDirection, PinUse};
use craft_frontend::cells::{BlackBoxes, no_body};
use craft_frontend::codes::{EXTERN_NO_CELL, EXTERN_PARAMETERS};

use crate::design::{Read, Tops};
use crate::lower::survey::Survey;
use crate::{Failure, Library, Place};

/// The modules below the tops, and which of them stand for a cell.
#[derive(Default)]
pub(crate) struct Bound {
    /// The cell of each module that stands for one.
    pub(crate) cells: BTreeMap<ModuleId, String>,
    /// The definitions with no module in the design: those that stand for a cell, and what only
    /// they instantiate. They may be models that no hardware can be made of.
    pub(crate) behind: Vec<SymbolRef>,
    /// Why modules have no cell.
    pub(crate) errors: Vec<Diagnostic>,
    pub(crate) warnings: Vec<Diagnostic>,
}

/// An `extern module` for each cell of `library` that `files` instantiate and do not declare, as
/// one source, the cells by name.
pub(crate) fn declarations(files: &[&Hir], library: Library<'_>) -> String {
    let Some(libs) = library.libs else {
        return String::new();
    };
    let mut named: BTreeSet<&str> = BTreeSet::new();
    let mut declared: BTreeSet<&str> = BTreeSet::new();
    for (_, symbol) in files.iter().flat_map(|file| file.symbols()) {
        match &symbol.kind {
            SymbolKind::Instance(of) if of.gate.is_none() => named.insert(&of.definition.text),
            SymbolKind::Definition { .. } => declared.insert(&symbol.name.text),
            _ => continue,
        };
    }
    let mut out = String::new();
    for name in named.difference(&declared) {
        if let Some(id) = libs.cell(name) {
            declare(name, libs.master(id), &mut out);
        }
    }
    out
}

/// Writes the declaration of the cell `name`: its signal pins, those of a bus `p[0]` to `p[n]` as
/// one vector `p`.
fn declare(name: &str, master: &Master, out: &mut String) {
    let signals = || {
        let pins = master.pins.iter();
        pins.filter_map(|pin| {
            let is_signal = matches!(pin.use_, PinUse::Signal | PinUse::Clock);
            let direction = match pin.direction {
                PinDirection::Input if is_signal => "input",
                PinDirection::Output if is_signal => "output",
                PinDirection::Inout if is_signal || pin.use_ == PinUse::Analog => "inout",
                _ => return None,
            };
            Some((pin.name.as_str(), direction))
        })
    };
    let mut buses: BTreeMap<&str, BTreeSet<(i32, &str)>> = BTreeMap::new();
    for (pin, direction) in signals() {
        if let Some((base, bit)) = split_bus_bit(pin, ('[', ']')) {
            buses.entry(base).or_default().insert((bit, direction));
        }
    }
    let is_scalar = |base: &str| signals().any(|(pin, _)| pin == base);
    buses.retain(|base, bits| {
        let direction = bits.first().map(|(_, d)| *d);
        let mut each = bits.iter().zip(0..);
        each.all(|((bit, d), k)| *bit == k && Some(*d) == direction) && !is_scalar(base)
    });
    let mut ports = Vec::new();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for (pin, direction) in signals() {
        let bus = split_bus_bit(pin, ('[', ']')).and_then(|(base, _)| buses.get_key_value(base));
        let (port, range) = match bus {
            Some((base, bits)) => (*base, format!("[{}:0] ", bits.len() - 1)),
            None => (pin, String::new()),
        };
        if done.insert(port) {
            ports.push(format!("{direction} wire {range}{}", spelled_name(port)));
        }
    }
    let _ = writeln!(
        out,
        "extern module {} ({});",
        spelled_name(name),
        ports.join(", ")
    );
}

/// Finds the modules below the tops `roots` that stand for a cell: those that an entry of the
/// black boxes names, and each `extern` module as the cell of its name.
///
/// # Errors
///
/// [`Failure::Request`] when a top is an `extern` module.
pub(crate) fn bind(
    read: &Read,
    tops: &Tops,
    modules: &Modules<'_>,
    surveys: &[Survey],
    roots: &[ModuleId],
    library: Library<'_>,
) -> Result<Bound, Failure> {
    let design = read.elaboration.design();
    let mut bound = Bound::default();
    let mut errors: Vec<(Place, Diagnostic)> = Vec::new();
    let name = |id| &*design.symbol(modules.definition(id)).name.text;
    let place = |id| {
        let definition = modules.definition(id);
        read.place(definition.file, design.symbol(definition).name.span)
    };
    let stands = |id: ModuleId| {
        let is_named = library.black_boxes.iter().any(|b| b.module == name(id));
        surveys[id.index()].prototype || is_named
    };
    let mut entries = BlackBoxes::new(library.black_boxes);
    // The instances of each module of the design.
    let mut instances: BTreeMap<ModuleId, u32> = roots.iter().map(|id| (*id, 0)).collect();
    let mut todo: Vec<ModuleId> = instances.keys().copied().collect();
    while let Some(id) = todo.pop() {
        let survey = &surveys[id.index()];
        if stands(id) {
            let (name, is_top) = (name(id), roots.contains(&id));
            let at = location(place(id));
            let parameters = parameters(read, tops, survey.frame);
            let texts: Vec<(&str, String)> = parameters
                .iter()
                .map(|p| (&*p.name, text(&p.value)))
                .collect();
            let pairs: Vec<(&str, &str)> = texts.iter().map(|(n, v)| (*n, v.as_str())).collect();
            let cell = match entries.cell_of(name, &pairs, is_top, &at) {
                Ok(Some(cell)) => Ok(cell.to_owned()),
                Ok(None) if is_top => {
                    let why = format!("the top `{name}` is an `extern` module");
                    return Err(Failure::Request(why));
                }
                Ok(None) => named_cell(name, &parameters, &pairs, library, &at),
                Err(d) => Err(d),
            };
            match cell {
                Ok(cell) => {
                    bound.cells.insert(id, cell);
                }
                Err(d) => errors.push((place(id), d)),
            }
            continue;
        }
        for (callee, count) in &survey.callees {
            let all = instances.entry(*callee).or_insert_with(|| {
                todo.push(*callee);
                0
            });
            *all = all.saturating_add(*count);
        }
    }
    let mut live: BTreeSet<SymbolRef> = BTreeSet::new();
    for (id, count) in instances.into_iter().filter(|(id, _)| !stands(*id)) {
        live.insert(modules.definition(id));
        if surveys[id.index()].is_empty && count > 0 {
            let error = no_body(name(id), count, location(place(id)));
            errors.push((place(id), error));
        }
    }
    let built: BTreeSet<SymbolRef> = modules.ids().map(|id| modules.definition(id)).collect();
    bound.behind = built.difference(&live).copied().collect();
    errors.sort_by(|(p, a), (q, b)| (p, &a.message).cmp(&(q, &b.message)));
    bound.errors = errors.into_iter().map(|(_, d)| d).collect();
    bound.warnings = entries.unused();
    Ok(bound)
}

pub(crate) fn location(place: Place) -> Location {
    Location::Span {
        file: place.path,
        start: place.start.into(),
        end: place.end.into(),
    }
}

/// The cell of the `extern` module `name`: the one of its name.
fn named_cell(
    name: &str,
    parameters: &[ParameterEntry],
    texts: &[(&str, &str)],
    library: Library<'_>,
    at: &Location,
) -> Result<String, Diagnostic> {
    if library.libs.is_none_or(|libs| libs.cell(name).is_none()) {
        let why = if library.libs.is_some() {
            "the loaded library set has no cell of its name"
        } else {
            "no library set is loaded to take the cell of its name from"
        };
        let message = format!("the `extern` module `{name}` stands for no library cell: {why}");
        return Err(Diagnostic::new(EXTERN_NO_CELL, message).at(at.clone()));
    }
    let given: Vec<String> = parameters
        .iter()
        .zip(texts)
        .filter(|(p, _)| !p.default)
        .map(|(_, (n, v))| format!("{n}={v}"))
        .collect();
    if given.is_empty() {
        return Ok(name.to_owned());
    }
    let message = format!(
        "the `extern` module `{name}` is given the parameters {}, and the library cell of its name has none",
        given.join(", ")
    );
    Err(Diagnostic::new(EXTERN_PARAMETERS, message).at(at.clone()))
}

/// The parameters of the module of the frame `frame` that an instance can set.
fn parameters(read: &Read, tops: &Tops, frame: usize) -> Vec<ParameterEntry> {
    let Some(frame) = tops.built.frames().get(frame) else {
        return Vec::new();
    };
    let hierarchy = Hierarchy::new(&read.elaboration, &[frame.body]);
    let definition = hierarchy
        .bodies
        .into_iter()
        .next()
        .and_then(|b| b.definition);
    let mut parameters = definition.map(|d| d.parameters).unwrap_or_default();
    parameters.retain(|p| !p.local);
    parameters
}

/// The value of a parameter as slang prints it, which the entries of the black boxes are written
/// in. A type is in the form of `astli`.
fn text(value: &ParameterValue) -> String {
    match value {
        ParameterValue::Type(ty) => ty.to_string(),
        ParameterValue::Value { value, .. } => value_text(value),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Bits(bits) => bits_text(bits),
        Value::Real(real) => real.to_string(),
        Value::String(bytes) => format!("\"{}\"", String::from_utf8_lossy(bytes)),
        Value::Array(all) | Value::Struct(all) => {
            let all: Vec<String> = all.iter().map(value_text).collect();
            format!("[{}]", all.join(","))
        }
        Value::Unknown(_) => value.to_string(),
    }
}

/// A plain number for an `int`. Else with the width: in decimal, but an unsigned value in binary
/// below 8 bits and in hexadecimal above 32, and one with some unknown bits in binary.
fn bits_text(bits: &astli_sema::Bits) -> String {
    use astli_sema::Bit;
    let (width, signed) = (bits.width(), bits.is_signed());
    let sign = if signed { "s" } else { "" };
    let first = bits.bit(0);
    let one_unknown = matches!(first, Bit::X | Bit::Z) && (1..width).all(|k| bits.bit(k) == first);
    if bits.has_unknown() && !one_unknown || width < 8 && !signed {
        let digits: String = (0..width)
            .rev()
            .map(|k| match bits.bit(k) {
                Bit::Zero => '0',
                Bit::One => '1',
                Bit::X => 'x',
                Bit::Z => 'z',
            })
            .collect();
        let short = digits.trim_start_matches('0');
        let digits = if bits.has_unknown() {
            &digits
        } else if short.is_empty() {
            "0"
        } else {
            short
        };
        return format!("{width}'{sign}b{digits}");
    }
    if one_unknown {
        let digit = if first == Bit::X { 'x' } else { 'z' };
        return format!("{width}'{sign}d{digit}");
    }
    if width > 32 && !signed {
        let digits: String = (0..width.div_ceil(4))
            .rev()
            .map(|digit| {
                let ones = (0..4).filter(|k| {
                    let at = digit * 4 + k;
                    at < width && bits.bit(at) == Bit::One
                });
                char::from_digit(ones.map(|k| 1 << k).sum(), 16).unwrap_or('0')
            })
            .collect();
        let digits = digits.trim_start_matches('0');
        return format!("{width}'h{}", if digits.is_empty() { "0" } else { digits });
    }
    let text = bits.to_string();
    if width == 32 && signed {
        text.replacen("32'sd", "", 1)
    } else {
        text
    }
}
