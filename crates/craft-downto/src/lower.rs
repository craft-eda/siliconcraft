//! From the word report of `downto` to Word IR.
//!
//! One unit of the design is one module, or the library cell that its entity stands for. The units
//! are in the order of the design, each after those it instantiates. Every unit is looked at
//! whole, so one run reports every construct that has no form here, and then there is no Word IR.
//!
//! In a unit, each part of a signal that an item drives has a placeholder first, so the
//! expressions are built in the order of `downto`, each once and after its operands. The
//! placeholders are replaced in the end, in one pass. Nothing here recurses over an expression.
//! The ports of an instance are signals of the unit too, and its port map drives them or is driven
//! by them.

mod cases;
mod cells;
mod choice;
mod drivers;
mod emit;
mod expr;
mod free;
mod inst;
mod kinds;
mod meta;
mod nets;
mod ops;
mod outside;
mod packages;
mod shape;
mod slice;
mod state;
mod survey;
mod trace;
mod unit;
mod update;
mod wires;

use craft_api::diag::{Diagnostic, Location};
use craft_core::copy_name::module_names;
use craft_frontend::cells::{several_entities, several_libraries};
use craft_word::{WModuleId, WordIr};
use downto::api::UnitInfo;
use downto::design::{Binding, Design, SourceSpan};
use downto::word::WordUnit;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crate::{Failure, Library, Note, NoteKind, Source, Unsupported, regions};
use cells::Boxes;
use emit::Place;
use inst::Interface;

/// The part in hand has no form, and [`Log::unsupported`] or [`Build::fault`] says why.
#[derive(Clone, Copy, Debug)]
struct Stop;

type R<T> = Result<T, Stop>;

/// The Word IR with what was found on the way.
pub(crate) struct Lowered {
    pub(crate) ir: WordIr,
    pub(crate) top: WModuleId,
    pub(crate) parameter_sets: Vec<(String, String)>,
    pub(crate) notes: Vec<Note>,
    pub(crate) unused: Vec<Diagnostic>,
    pub(crate) pads: Vec<Diagnostic>,
}

/// Why there is no Word IR, with what else is known.
pub(crate) struct Left {
    pub(crate) failure: Failure,
    /// The errors of the cells beside the refused uses.
    pub(crate) cells: Vec<Diagnostic>,
    /// A warning for each entry of the black boxes that surely names nothing of the design.
    pub(crate) unused: Vec<Diagnostic>,
}

/// What the units share while they are built.
struct Build<'a> {
    ir: WordIr,
    fault: Option<Diagnostic>,
    log: Log<'a>,
    boxes: Boxes<'a>,
    /// Whether something is left out. There is a report or a fault for it.
    is_short: bool,
    /// The module of each unit so far; `None` for one whose ports have an error or that nothing
    /// needs.
    units: Vec<Option<Rc<Interface>>>,
    /// For each module with such ones, the output that has the enable of each three-state output.
    enables: BTreeMap<u32, Vec<Option<u32>>>,
}

/// What is found in the sources.
struct Log<'a> {
    design: &'a Design,
    /// How many of the files are of the caller; they come first by id.
    sources: u32,
    unsupported: Vec<Unsupported>,
    notes: Vec<Note>,
    /// The notes of the ports on pad wires, and the errors of what may not be on one.
    pads: Vec<Diagnostic>,
    pad_errors: Vec<Diagnostic>,
    /// The file and the byte of each attribute `keep` of an object of a unit.
    kept: BTreeSet<(u32, usize)>,
}

impl<'a> Log<'a> {
    /// The place of `span` when it is in a source of the caller, not in a bundled package.
    fn place(&self, span: SourceSpan) -> Option<Place<'a>> {
        let file = self.design.files.get(span.file as usize)?;
        (file.id.0 < self.sources).then(|| Place {
            path: &file.path,
            // The caller has checked that the offsets fit.
            start: u32::try_from(span.start).unwrap_or(u32::MAX),
            end: u32::try_from(span.end).unwrap_or(u32::MAX),
        })
    }

    fn report(&mut self, at: Place<'_>, construct: impl Into<String>) {
        self.unsupported.push(Unsupported {
            construct: construct.into(),
            path: at.path.clone(),
            range: at.start as usize..at.end as usize,
        });
    }

    fn note(&mut self, kind: NoteKind, at: Place<'_>, message: impl Into<String>) {
        self.add(kind, false, at, message.into());
    }

    /// As [`Self::note`], for a message that names the object or type at `at`.
    fn note_object(&mut self, kind: NoteKind, at: Place<'_>, message: impl Into<String>) {
        self.add(kind, true, at, message.into());
    }

    fn add(&mut self, kind: NoteKind, is_of_object: bool, at: Place<'_>, message: String) {
        self.notes.push(Note {
            kind,
            is_of_object,
            message,
            path: at.path.clone(),
            range: at.start as usize..at.end as usize,
        });
    }
}

/// Whether the text of the value of an attribute says no, as `false`, `"false"` or 0.
fn says_no(text: &str) -> bool {
    let text = text.trim_matches(['"', '\'']).to_lowercase();
    matches!(text.as_str(), "false" | "no" | "0")
}

/// What becomes of a unit.
enum Role {
    /// The module of this name.
    Module(String),
    /// The library cell that an entry of the black boxes gives for the entity.
    Cell,
    /// Only units of the role [`Role::Cell`] instantiate it.
    Unused,
}

/// The role of each unit, and the links between the modules of one entity.
fn roles(design: &Design, boxes: &Boxes<'_>) -> (Vec<Role>, Vec<(String, String)>) {
    let mut roles: Vec<Role> = design.units.iter().map(|_| Role::Unused).collect();
    let mut is_seen = vec![false; design.units.len()];
    // In the order of elaboration, so the first one of an entity has its name.
    let mut modules = Vec::new();
    let mut next: Vec<usize> = design.top.iter().map(|top| top.index()).collect();
    while let Some(i) = next.pop() {
        if std::mem::replace(&mut is_seen[i], true) {
            continue;
        }
        let du = &design.units[i];
        let (library, entity) = (du.unit.library.as_str(), du.unit.entity.as_str());
        if !boxes.entries_of(Some(library), entity).is_empty() {
            roles[i] = Role::Cell;
            continue;
        }
        next.extend(du.children.iter().rev().map(|child| child.index()));
        modules.push(i);
    }
    let of = |i: &usize| {
        let unit = &design.units[*i].unit;
        let entity = unit.entity.as_str();
        ((unit.library.as_str(), entity), entity)
    };
    let all: Vec<_> = modules.iter().map(of).collect();
    let (names, links) = module_names(&all, |name| boxes.is_cell(name));
    for (i, name) in modules.into_iter().zip(names) {
        roles[i] = Role::Module(name);
    }
    (roles, links)
}

/// Reports each entry of the black boxes that names several entities. They stand for no cell then.
/// A component with the name of the entity is the same thing, and one with another name is not.
fn check_entries<'a>(build: &mut Build<'a>, design: &'a Design, roles: &mut [Role]) {
    // The library, which a component has not, and the name, with the first place.
    type Names<'a> = BTreeMap<(Option<&'a str>, &'a str), SourceSpan>;
    let mut named: BTreeMap<&str, Names<'a>> = BTreeMap::new();
    let mut cells = Vec::new();
    for (i, du) in design.units.iter().enumerate() {
        match roles[i] {
            Role::Cell => {
                let name = (Some(du.unit.library.as_str()), du.unit.entity.as_str());
                let entries = build.boxes.entries_of(name.0, name.1);
                for entry in &entries {
                    let of = named.entry(entry).or_default();
                    of.entry(name).or_insert(du.span(du.unit.entity_span));
                }
                cells.push((i, entries));
            }
            Role::Module(_) => {
                for instance in &du.unit.instances {
                    if let Binding::BlackBox { component, .. } = instance.binding
                        && let Some(name) = cells::component_name(du, component)
                    {
                        for entry in build.boxes.entries_of(None, name) {
                            let of = named.entry(entry).or_default();
                            of.entry((None, name)).or_insert(du.span(instance.span));
                        }
                    }
                }
            }
            Role::Unused => {}
        }
    }
    let is_extended = |name: &str| name.starts_with('\\');
    for (entry, mut of) in named {
        let entities: Vec<_> = of.keys().filter(|(library, _)| library.is_some()).collect();
        let kinds: BTreeSet<bool> = entities.iter().map(|(_, e)| is_extended(e)).collect();
        let libraries: BTreeSet<_> = entities.iter().map(|(library, _)| *library).collect();
        let is_by_library = libraries.len() == entities.len();
        of.retain(|(library, name), _| library.is_some() || !kinds.contains(&is_extended(name)));
        if kinds.is_empty() || of.len() < 2 {
            continue;
        }
        let places = of.iter().filter_map(|(name, span)| {
            let at = build.log.place(*span)?;
            Some((*name, cells::location(at)))
        });
        let libraries = places
            .clone()
            .map(|((library, _), at)| Some((library?, at)));
        let error = match libraries.collect::<Option<Vec<_>>>() {
            Some(libraries) if is_by_library => several_libraries(entry, &libraries),
            _ => {
                let several = places.map(|((library, name), at)| {
                    let what = library.map_or_else(
                        || format!("the component {name}"),
                        |library| format!("the entity {library}.{name}"),
                    );
                    (what, at)
                });
                several_entities(entry, &several.collect::<Vec<_>>())
            }
        };
        build.boxes.errors.push(error);
        for (i, _) in cells.iter().filter(|(_, all)| all.contains(&entry)) {
            roles[*i] = Role::Unused;
        }
    }
}

/// Puts diagnostics in the order of the sources, each once: a unit can have several modules.
fn in_order(all: &mut Vec<Diagnostic>) {
    let key = |d: &Diagnostic| {
        let at = match d.locations.first() {
            Some(Location::Span { file, start, end }) => Some((file.clone(), *start, *end)),
            _ => None,
        };
        (at, d.message.clone())
    };
    all.sort_by_cached_key(key);
    all.dedup_by_key(|d| key(d));
}

/// The Word IR of `design`, which has no error, with the words of its units. The id of a source
/// is its position in `sources`, and `index` has the design units of them.
pub(crate) fn lower(
    design: &Design,
    units: Vec<WordUnit>,
    index: &[UnitInfo],
    sources: &[Source<'_>],
    library: Library<'_>,
) -> Result<Lowered, Left> {
    let mut boxes = Boxes::new(library);
    let (mut roles, parameter_sets) = roles(design, &boxes);
    boxes.modules(roles.iter().filter_map(|role| match role {
        Role::Module(name) => Some(name.as_str()),
        _ => None,
    }));
    let mut build = Build {
        ir: WordIr::new(),
        fault: None,
        log: Log {
            design,
            sources: u32::try_from(sources.len()).unwrap_or(u32::MAX),
            unsupported: sources.iter().flat_map(regions::unskipped).collect(),
            notes: Vec::new(),
            pads: Vec::new(),
            pad_errors: Vec::new(),
            kept: BTreeSet::new(),
        },
        boxes,
        is_short: false,
        units: Vec::with_capacity(design.units.len()),
        enables: BTreeMap::new(),
    };
    check_entries(&mut build, design, &mut roles);
    build.log.note_choices(index, &roles);
    for (i, ((du, word), role)) in design.units.iter().zip(units).zip(&roles).enumerate() {
        let is_top = design.top.is_some_and(|top| top.index() == i);
        let made = match role {
            Role::Module(name) => unit::build(&mut build, du, word, (name, is_top)),
            Role::Cell => build.entity(du, &word, is_top),
            Role::Unused => Err(Stop),
        };
        build.units.push(made.ok().map(Rc::new));
    }
    build.note_outside(sources, &roles);
    let Log {
        mut unsupported,
        mut notes,
        mut pads,
        mut pad_errors,
        ..
    } = build.log;
    in_order(&mut pads);
    in_order(&mut pad_errors);
    in_order(&mut build.boxes.errors);
    if !unsupported.is_empty() {
        unsupported.sort_by(|a, b| {
            let key = |u: &'_ Unsupported| (u.path.clone(), u.range.start, u.range.end);
            (key(a), &a.construct).cmp(&(key(b), &b.construct))
        });
        unsupported.dedup();
        return Err(Left {
            failure: Failure::Unsupported(unsupported),
            unused: build.boxes.absent(design),
            cells: build.boxes.errors,
        });
    }
    let absent = build.boxes.absent(design);
    let alone = |failure| {
        Err(Left {
            failure,
            cells: Vec::new(),
            unused: absent,
        })
    };
    if !build.boxes.errors.is_empty() {
        return alone(Failure::Cells(build.boxes.errors));
    }
    if !pad_errors.is_empty() {
        return alone(Failure::Pads(pad_errors));
    }
    if let Some(fault) = build.fault {
        return alone(Failure::Word(fault));
    }
    let top = design
        .top
        .and_then(|top| build.units.swap_remove(top.index()));
    let Some(top) = top.filter(|_| !build.is_short) else {
        return alone(Failure::Internal(
            "internal error in the VHDL frontend: a part of the design has no result and no reason"
                .to_owned(),
        ));
    };
    notes.sort_by(|a, b| {
        let key = |n: &'_ Note| (n.path.clone(), n.range.start, n.range.end, n.kind);
        (key(a), &a.message).cmp(&(key(b), &b.message))
    });
    notes.dedup();
    Ok(Lowered {
        ir: build.ir,
        top: top.module,
        parameter_sets,
        notes,
        unused: build.boxes.unused(),
        pads,
    })
}
