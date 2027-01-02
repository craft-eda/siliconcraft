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

use craft_api::diag::{Diagnostic, Location};
use craft_word::import::ports;
use craft_word::{OpId, OpKind, PartModule, Stand, StrId, WModuleId, WordIr};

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
    /// The inputs of a `SystemVerilog` module that have a default value. The link does not use the
    /// value for a component that lacks the input: it says so in the error.
    pub defaults: BTreeSet<String>,
    /// For a library cell: the ports of the library module that the module of the sources, which
    /// stands for the cell, does not have ([`crate::cells::Cells::black_box`] adds them). No
    /// instance of the other language can name them, and they are open.
    pub left_out: BTreeSet<String>,
}

/// A module that the other language can call, with what its reader has to know for an instance. The
/// ports themselves are in the Word IR.
#[derive(Clone, Debug)]
pub struct Root {
    /// The module.
    pub border: Border,
    /// The inputs that an instance can leave open, by the name of the port in the Word IR: the bits
    /// of the value that each has then (IEEE 1076-2008 6.5.6.3), bit 0 first. A bit of a metavalue
    /// is `None`: it is free.
    pub open: BTreeMap<String, Vec<Option<bool>>>,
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

/// Names of one language that names of the other are looked for in: a name matches as it is, else
/// without case where both have none.
#[derive(Debug)]
pub struct Names {
    lang: Lang,
    exact: BTreeMap<String, Found>,
    /// Without case, where the name has none.
    folded: BTreeMap<String, Found>,
}

/// What a name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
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
    /// The names `names` of `lang`.
    pub fn new<'n>(lang: Lang, names: impl Iterator<Item = &'n str>) -> Names {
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

    /// Whether the name `name` of the other language stands for one of these or fits several.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// What the name `name` of the other language stands for.
    pub(crate) fn find(&self, name: &str) -> Option<Found> {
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
        .filter(|p| !border.left_out.contains(p.name))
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
    let mut have = places(&owner.ir, root.module);
    have.retain(|(name, _)| !root.left_out.contains(*name));
    let names = Names::new(owner.lang, have.iter().map(|(name, _)| *name));
    let mut given: Vec<Option<&str>> = vec![None; have.len()];
    let mut errors = Vec::new();
    let mut stand = Stand {
        by,
        inputs: Vec::new(),
        outputs: Vec::new(),
        inouts: Vec::new(),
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
        let has_default = user.lang == Lang::Vhdl && root.defaults.contains(*name);
        let value = if has_default {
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

/// The ports of a library module by name: the kind (the index in what [`ports`] gives), the
/// position among those of the kind, and the width.
type CellPorts<'a> = BTreeMap<&'a str, (usize, u32, u32)>;

fn cell_ports(ir: &WordIr, m: WModuleId) -> CellPorts<'_> {
    let kinds = ports(ir, m).into_iter().enumerate();
    let each = kinds.flat_map(|(kind, list)| {
        let list = (0..).zip(list);
        list.map(move |(k, (name, width))| (name, (kind, k, width)))
    });
    each.collect()
}

/// The module `by` of a library cell in place of the module of the other half for the same cell,
/// whose ports are `want` in their order and `of` by name. `None` when it lacks one of them or
/// has an input more: an input has a driver, and an output or a pad can be open.
fn cell_stand(
    by: PartModule,
    have: &CellPorts<'_>,
    want: &[Vec<(&str, u32)>; 3],
    of: &CellPorts<'_>,
) -> Option<Stand> {
    let more = have
        .iter()
        .any(|(name, p)| p.0 == 0 && !of.contains_key(name));
    let map = |list: &[(&str, u32)]| -> Option<Vec<u32>> {
        list.iter()
            .map(|(name, _)| have.get(name).map(|p| p.1))
            .collect()
    };
    let stand = Stand {
        by,
        inputs: map(&want[0])?,
        outputs: map(&want[1])?,
        inouts: map(&want[2])?,
    };
    (!more).then_some(stand)
}

/// How the modules of one cell in the two halves differ when neither can stand for the other.
fn cell_differs(halves: &[Half; 2], cell: &str, all: &[CellPorts<'_>; 2]) -> Diagnostic {
    let show = |(kind, _, width): (usize, u32, u32)| {
        let kind = ["an input", "an output", "an `inout` port"][kind];
        format!("{kind} of {width} bit(s)")
    };
    let only = |h: usize| {
        let other = &all[1 - h];
        let own = all[h].iter().filter(|(name, _)| !other.contains_key(*name));
        own.map(move |(name, p)| (p.0, h, *name, *p))
    };
    let lang = |h: usize| halves[h].lang.name();
    let both = all[0].iter().find_map(|(name, a)| {
        let b = all[1].get(name)?;
        ((a.0, a.2) != (b.0, b.2)).then(|| {
            let (first, second) = (show(*a), show(*b));
            format!(
                "port `{name}` is {first} in the {} half and {second} in the {} half",
                lang(0),
                lang(1)
            )
        })
    });
    // An input before the others, as no cell can be without one.
    let what = both.or_else(|| {
        let (_, h, name, p) = only(0).chain(only(1)).min()?;
        Some(format!(
            "port `{name}` is {} in the {} half, and the {} half has no such port",
            show(p),
            lang(h),
            lang(1 - h)
        ))
    });
    let text = format!(
        "the two halves of the design give the library cell `{cell}` other ports: {}",
        what.unwrap_or_default()
    );
    Diagnostic::new(RTL0267, text)
}

/// The library cells that both halves have. Each half has one module for a cell, whose ports are
/// in the order of the first module or component that the half has for it, and a cell that the
/// sources instantiate by its name has no pads ([`crate::cells::Cells`]). So the link takes the
/// module of the half that has all the ports, the first half when both do, and finds the ports
/// of the other one by name.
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
    for second in cells(1) {
        let name = halves[1].ir.module_name(second);
        let Some(&first) = first.get(name) else {
            continue;
        };
        let of = [(0, first), (1, second)];
        let all = of.map(|(h, m)| cell_ports(&halves[h].ir, m));
        let is_same = all[0].iter().all(|(name, a)| {
            let b = all[1].get(name);
            b.is_none_or(|b| (a.0, a.2) == (b.0, b.2))
        });
        let stand = [0, 1].into_iter().filter(|_| is_same).find_map(|h: usize| {
            let (for_, m) = of[1 - h];
            let want = ports(&halves[for_].ir, m);
            Some((of[1 - h], cell_stand(of[h], &all[h], &want, &all[1 - h])?))
        });
        match stand {
            Some((of, stand)) => {
                out.insert(of, stand);
            }
            None => errors.push(cell_differs(halves, name, &all)),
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
///   input that the placeholder lacks, `RTL0267` for a cell whose ports the halves split in
///   different ways,
///   and `RTL0431` for a module that both halves have.
/// - `RTL0434` for modules that instantiate each other without an end.
/// - An error of [`craft_word::link`].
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
    let (ir, all) = craft_word::link(&parts, &order, &stands, |_, r| r).map_err(|d| vec![d])?;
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
