//! The link of the two halves of a design in `SystemVerilog` and VHDL: one Word IR of two.
//!
//! The reader of each language makes the Word IR of its modules ([`Half`]). An instance of a
//! module of the other language calls a placeholder ([`crate::cells::Cells::foreign`]), and the
//! reader says which ones there are and which of its own modules the other half can call
//! ([`Border`]). [`link`] finds the module for each placeholder by its name, connects by the names
//! of the ports, and copies the modules of both halves into one value.
//!
//! In a placeholder each output reads each input, so a combinational cycle through one can be
//! false. The check of cycles is for the linked value, which has the real modules.
//!
//! A name matches as it is, else without case: a basic identifier of VHDL has no case, an extended
//! one has (IEEE 1076-2008 15.4). A name that is none of several exactly and all of them without
//! case is an error.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::{Diagnostic, Location};
use sc_word::import::ports;
use sc_word::{OpId, OpKind, PartModule, Stand, StrId, WModuleId, WordIr};

use crate::codes::{
    MIXED_CYCLE, MIXED_DUPLICATE_MODULE, MIXED_NAME_CASE, MIXED_NO_MODULE, MIXED_PORT_DIRECTION,
    MIXED_PORT_FORM, MIXED_PORT_MISSING, MIXED_PORT_SHAPE, MIXED_PORT_UNKNOWN, RTL0267,
};
use crate::mixed::Lang;

/// The modules of one language.
#[derive(Debug)]
pub struct Half {
    /// The language of the sources.
    pub lang: Lang,
    /// The modules. Names are as the language spells them: an extended identifier of VHDL has its
    /// backslashes.
    pub ir: WordIr,
    /// The placeholders for modules of the other half.
    pub calls: Vec<Border>,
    /// The modules that the other half can call.
    pub roots: Vec<Border>,
}

/// A module at the border of the languages: a placeholder, or the module that it is to stand for.
#[derive(Clone, Debug)]
pub struct Border {
    /// The name in the sources.
    pub name: String,
    /// The module in the Word IR of its half.
    pub module: WModuleId,
    /// An instance of the placeholder, or the declaration of the module.
    pub at: Location,
    /// The ports whose bits have no agreed order in the other language, each with its form, such as
    /// `a record`. They need not be in the Word IR. An `inout` port is found there.
    pub refused: Vec<(String, String)>,
    /// The inputs that have a default value in the sources of the module.
    pub defaults: BTreeSet<String>,
}

/// A design of one Word IR.
#[derive(Debug)]
pub struct Linked {
    /// The modules of both halves, each after those it instantiates.
    pub ir: WordIr,
    /// For each half, in the order of the call, the module of `ir` for each of its modules. That of
    /// a placeholder is the module that it stood for.
    pub modules: [BTreeMap<WModuleId, WModuleId>; 2],
}

/// The characters of a name of VHDL, and whether it is an extended identifier, whose case counts
/// (IEEE 1076-2008 15.4.3).
#[must_use]
pub fn plain(name: &str) -> (String, bool) {
    let inner = name.strip_prefix('\\').and_then(|n| n.strip_suffix('\\'));
    match inner {
        Some(inner) => (inner.replace("\\\\", "\\"), true),
        None => (name.to_owned(), false),
    }
}

/// Names of one language that names of the other are looked for in.
struct Names {
    lang: Lang,
    exact: BTreeMap<String, Found>,
    /// Without case, where the name has none.
    folded: BTreeMap<String, Found>,
}

/// What a name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    /// The name of this index.
    One(usize),
    /// Several names that are equal without case.
    Several,
}

fn characters(lang: Lang, name: &str) -> (String, bool) {
    match lang {
        Lang::Vhdl => plain(name),
        Lang::Sv => (name.to_owned(), false),
    }
}

impl Names {
    fn new<'n>(lang: Lang, names: impl Iterator<Item = &'n str>) -> Names {
        let mut out = Names {
            lang,
            exact: BTreeMap::new(),
            folded: BTreeMap::new(),
        };
        for (i, name) in names.enumerate() {
            let (name, is_extended) = characters(lang, name);
            let maps = [
                (!is_extended).then_some((&mut out.folded, name.to_ascii_lowercase())),
                Some((&mut out.exact, name)),
            ];
            for (map, name) in maps.into_iter().flatten() {
                let more = |found: &mut Found| *found = Found::Several;
                map.entry(name).and_modify(more).or_insert(Found::One(i));
            }
        }
        out
    }

    /// What the name `name` of the other language stands for.
    fn find(&self, name: &str) -> Option<Found> {
        let other = match self.lang {
            Lang::Sv => Lang::Vhdl,
            Lang::Vhdl => Lang::Sv,
        };
        let (name, is_extended) = characters(other, name);
        if let Some(found) = self.exact.get(&name) {
            return Some(*found);
        }
        let folded = (!is_extended).then(|| self.folded.get(&name.to_ascii_lowercase()));
        folded.flatten().copied()
    }
}

/// Where an input or an output is: whether it is an input, its place among those, its width.
type Place = (bool, u32, u32);

/// The inputs and then the outputs of a module, each with its place.
fn places(ir: &WordIr, m: WModuleId) -> Vec<(&str, Place)> {
    let [inputs, outputs, _] = ports(ir, m);
    let lists = [(true, inputs), (false, outputs)];
    let each = lists.into_iter().flat_map(|(is_input, list)| {
        let list = (0..).zip(list);
        list.map(move |(k, (name, width))| (name, (is_input, k, width)))
    });
    each.collect()
}

fn direction(is_input: bool) -> &'static str {
    if is_input { "an input" } else { "an output" }
}

/// The ports of `border` that have no form in the other language.
fn refused(half: &Half, border: &Border) -> Vec<(String, String)> {
    let inouts = half.ir.inout_ports(border.module);
    let inouts = inouts
        .iter()
        .map(|p| (p.name.to_owned(), "an `inout` port".to_owned()));
    border.refused.iter().cloned().chain(inouts).collect()
}

/// Which port of `root` is which port of the placeholder `call`, or every reason that there is
/// none.
fn connect(
    (user, call): (&Half, &Border),
    (owner, root): (&Half, &Border),
    by: PartModule,
) -> Result<Stand, Vec<Diagnostic>> {
    let error = |code, text: String| {
        let text = format!(
            "{} instance of the {} module `{}`: {text}",
            user.lang.name(),
            owner.lang.name(),
            root.name
        );
        Diagnostic::new(code, text)
            .at(call.at.clone())
            .at(root.at.clone())
    };
    let mut forms = refused(user, call);
    forms.extend(refused(owner, root));
    if !forms.is_empty() {
        // One port is often refused on both sides, for one reason.
        forms.sort_by_cached_key(|(name, form)| (name.to_ascii_lowercase(), form.clone()));
        forms.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0) && a.1 == b.1);
        let errors = forms.into_iter().map(|(name, form)| {
            let text = format!(
                "port `{name}` is {form}, which does not pass from one language to the other"
            );
            error(MIXED_PORT_FORM, text)
        });
        return Err(errors.collect());
    }
    let have = places(&owner.ir, root.module);
    let names = Names::new(owner.lang, have.iter().map(|(name, _)| *name));
    let mut given: Vec<Option<&str>> = vec![None; have.len()];
    let mut errors = Vec::new();
    let mut stand = Stand {
        by,
        inputs: Vec::new(),
        outputs: Vec::new(),
    };
    for (name, (is_input, _, width)) in places(&user.ir, call.module) {
        let i = match names.find(name) {
            Some(Found::One(i)) => i,
            Some(Found::Several) => {
                let text =
                    format!("`{name}` fits several ports, whose names are equal without case");
                errors.push(error(MIXED_NAME_CASE, text));
                continue;
            }
            None => {
                let text = format!("the module has no port `{name}`");
                errors.push(error(MIXED_PORT_UNKNOWN, text));
                continue;
            }
        };
        let (real, (real_is_input, k, real_width)) = have[i];
        if let Some(before) = given[i].replace(name) {
            let text = format!("`{before}` and `{name}` are both the port `{real}`");
            errors.push(error(MIXED_NAME_CASE, text));
        } else if is_input != real_is_input {
            let (want, got) = (direction(real_is_input), direction(is_input));
            let text = format!("port `{real}` is {want} of the module and {got} of the instance");
            errors.push(error(MIXED_PORT_DIRECTION, text));
        } else if width != real_width {
            let text =
                format!("port `{real}` has {real_width} bits and the instance gives it {width}");
            errors.push(error(MIXED_PORT_SHAPE, text));
        } else if is_input {
            stand.inputs.push(k);
        } else {
            stand.outputs.push(k);
        }
    }
    let open = have.iter().zip(&given);
    for ((name, _), _) in open.filter(|((_, place), given)| place.0 && given.is_none()) {
        let who = match user.lang {
            Lang::Vhdl => "the component",
            Lang::Sv => "the instance",
        };
        let value = if root.defaults.contains(*name) {
            ", and its default value does not pass from one language to the other"
        } else {
            ""
        };
        let text = format!("{who} lacks the input `{name}`{value}; add the port and connect it");
        errors.push(error(MIXED_PORT_MISSING, text));
    }
    if errors.is_empty() {
        Ok(stand)
    } else {
        Err(errors)
    }
}

/// The library cells that both halves have: the one of the first half stands for the one of
/// the second.
fn shared_cells(
    halves: &[Half; 2],
    stands: &BTreeMap<PartModule, Stand>,
    errors: &mut Vec<Diagnostic>,
) -> BTreeMap<PartModule, Stand> {
    let cells = |h: usize| {
        let ir = &halves[h].ir;
        let all = ir.modules().into_iter();
        all.filter(move |m| ir.is_library(*m) && !stands.contains_key(&(h, *m)))
    };
    let first: BTreeMap<&str, WModuleId> =
        cells(0).map(|m| (halves[0].ir.module_name(m), m)).collect();
    let mut out = BTreeMap::new();
    for m in cells(1) {
        let name = halves[1].ir.module_name(m);
        let Some(&by) = first.get(name) else { continue };
        let (have, want) = (ports(&halves[0].ir, by), ports(&halves[1].ir, m));
        let map = |k: usize| -> Option<Vec<u32>> {
            let at: BTreeMap<_, _> = have[k].iter().zip(0..).collect();
            let all = have[k].len() == want[k].len();
            all.then(|| want[k].iter().map(|port| at.get(port).copied()).collect())?
        };
        match (map(0), map(1)) {
            (Some(inputs), Some(outputs)) if have[2] == want[2] => {
                let by = (0, by);
                let stand = Stand {
                    by,
                    inputs,
                    outputs,
                };
                out.insert((1, m), stand);
            }
            _ => {
                let text = format!(
                    "the library cell `{name}` has other ports in the SystemVerilog half of the design than in the VHDL half"
                );
                errors.push(Diagnostic::new(RTL0267, text));
            }
        }
    }
    out
}

/// The modules to copy, each after those it instantiates, and an error for each instance that
/// closes a cycle. The walk has its own stack.
fn callees_first(
    halves: &[Half; 2],
    stands: &BTreeMap<PartModule, Stand>,
) -> Result<Vec<PartModule>, Vec<Diagnostic>> {
    let children = |(h, m): PartModule| {
        let ir = &halves[h].ir;
        let calls = ir.ops_of(m).into_iter();
        let calls = calls.filter(|o| ir.op_kind(*o) == OpKind::Inst).map(|o| {
            let callee = (h, WModuleId::new(ir.op_attr(o)[0]));
            (stands.get(&callee).map_or(callee, |s| s.by), o)
        });
        calls.collect::<Vec<(PartModule, OpId)>>().into_iter()
    };
    let name = |(h, m): PartModule| halves[h].ir.module_name(m);
    let mut errors = Vec::new();
    let mut order = Vec::new();
    // The depth in the stack of an open module, `None` for one that is done.
    let mut seen: BTreeMap<PartModule, Option<usize>> = BTreeMap::new();
    let roots = [0, 1].into_iter().flat_map(|h| {
        let all = halves[h].ir.modules().into_iter();
        all.map(move |m| (h, m))
    });
    for root in roots.filter(|of| !stands.contains_key(of)) {
        if seen.contains_key(&root) {
            continue;
        }
        seen.insert(root, Some(0));
        let mut stack = vec![(root, children(root))];
        while let Some((of, calls)) = stack.last_mut() {
            let of = *of;
            let Some((callee, op)) = calls.next() else {
                seen.insert(of, None);
                order.push(of);
                stack.pop();
                continue;
            };
            let depth = stack.len();
            match seen.entry(callee) {
                Entry::Vacant(e) => {
                    e.insert(Some(depth));
                    stack.push((callee, children(callee)));
                }
                Entry::Occupied(e) => {
                    let Some(from) = *e.get() else { continue };
                    errors.push(cycle(&halves[of.0].ir, op, depth - from, |k| {
                        name(stack.get(from + k).map_or(callee, |s| s.0))
                    }));
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(order)
    } else {
        Err(errors)
    }
}

/// The error for the instance `op` of `ir` that closes a cycle of `n` modules, with the name of
/// each.
fn cycle<'n>(ir: &WordIr, op: OpId, n: usize, name: impl Fn(usize) -> &'n str) -> Diagnostic {
    // The ends of a long cycle are enough to find it.
    const SHOWN: usize = 8;
    let mut names: Vec<String> = (0..n.min(SHOWN))
        .map(|k| format!("`{}`", name(k)))
        .collect();
    if n > SHOWN {
        names.push(format!("{} more", n - SHOWN));
    }
    let text = format!(
        "modules instantiate each other without an end: {}, and `{}` again by the instance `{}`",
        names.join(", "),
        name(n),
        ir.str(StrId::new(ir.op_attr(op)[1]))
    );
    let error = Diagnostic::new(MIXED_CYCLE, text);
    match ir.op_span(op) {
        Some(span) => error.at(Location::Span {
            file: span.file.to_owned(),
            start: span.start.into(),
            end: span.end.into(),
        }),
        None => error,
    }
}

/// Links the halves of a design, one of each language, to one value.
///
/// A reader makes no datapath region, so the region tags stay as they are. A module keeps its name, so the readers give no name that the other half has. An output of a
/// module that its placeholder does not have is read by nothing. A library cell that both halves
/// instantiate is there once. The cost is linear in the two values.
///
/// # Errors
/// Every one of these, and of the first kind that there is:
/// - `RTL0464` for a placeholder whose name no module of the other half has, `RTL0463` for a name
///   that fits several or for two names for one port, `RTL0460` for a port
///   whose form does not pass the border, `RTL0432` for a port that the module does not have,
///   `RTL0461` for one of the other direction, `RTL0433` for one of another width, `RTL0462` for an
///   input that the placeholder lacks, `RTL0267` for a cell that the halves give different ports,
///   and `RTL0431` for a module that both halves have.
/// - `RTL0434` for modules that instantiate each other without an end.
/// - An error of [`sc_word::link`].
pub fn link(halves: &[Half; 2]) -> Result<Linked, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut stands: BTreeMap<PartModule, Stand> = BTreeMap::new();
    for (h, user) in halves.iter().enumerate() {
        let owner = &halves[1 - h];
        let roots = &owner.roots;
        let names = Names::new(owner.lang, roots.iter().map(|r| &*r.name));
        for call in &user.calls {
            let error = |code, text| vec![Diagnostic::new(code, text).at(call.at.clone())];
            let (name, lang) = (&call.name, owner.lang.name());
            let stand = match names.find(&call.name) {
                Some(Found::One(r)) => {
                    let by = (1 - h, roots[r].module);
                    connect((user, call), (owner, &roots[r]), by)
                }
                Some(Found::Several) => {
                    let text = format!(
                        "`{name}` fits several {lang} modules, whose names are equal without case"
                    );
                    Err(error(MIXED_NAME_CASE, text))
                }
                None => {
                    let text =
                        format!("`{name}` is instantiated, and no {lang} module has the name");
                    Err(error(MIXED_NO_MODULE, text))
                }
            };
            match stand {
                Ok(stand) => {
                    stands.insert((h, call.module), stand);
                }
                Err(all) => errors.extend(all),
            }
        }
    }
    if errors.is_empty() {
        let cells = shared_cells(halves, &stands, &mut errors);
        // A module of the border can itself be a cell of both halves.
        for stand in stands.values_mut() {
            if let Some(cell) = cells.get(&stand.by) {
                let through = |ports: &mut Vec<u32>, map: &[u32]| {
                    for k in ports {
                        *k = map[*k as usize];
                    }
                };
                through(&mut stand.inputs, &cell.inputs);
                through(&mut stand.outputs, &cell.outputs);
                stand.by = cell.by;
            }
        }
        stands.extend(cells);
        errors.extend(twice(halves, &stands));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let order = callees_first(halves, &stands)?;
    let parts = [&halves[0].ir, &halves[1].ir];
    let (ir, all) = sc_word::link(&parts, &order, &stands, |_, r| r).map_err(|d| vec![d])?;
    let mut modules = [BTreeMap::new(), BTreeMap::new()];
    for ((h, m), new) in all {
        modules[h].insert(m, new);
    }
    Ok(Linked { ir, modules })
}

/// The errors for the modules that both halves have under one name.
fn twice(halves: &[Half; 2], stands: &BTreeMap<PartModule, Stand>) -> Vec<Diagnostic> {
    let own = |h: usize| {
        let ir = &halves[h].ir;
        let all = ir.modules().into_iter();
        all.filter(move |m| !ir.is_library(*m) && !stands.contains_key(&(h, *m)))
            .map(|m| ir.module_name(m))
    };
    let first: BTreeSet<&str> = own(0).collect();
    let both = own(1).filter(|name| first.contains(name));
    let error = |name| {
        let text =
            format!("module `{name}` is defined in the SystemVerilog and in the VHDL sources");
        Diagnostic::new(MIXED_DUPLICATE_MODULE, text)
    };
    both.map(error).collect()
}
