//! Lowering of the word-level form of `astli` to Word IR.
//!
//! The modules are surveyed first, in parallel: what each instantiates, and every construct that
//! has no form here. Then they are built, a module after those it instantiates. `astli` lowers
//! the modules in parallel, as many at once as there are threads, and the ops go into the one
//! Word IR in order, so the peak is the Word IR and one module per thread.

mod module;
mod names;
mod slices;
pub(crate) mod survey;
mod wires;

use std::collections::{BTreeMap, BTreeSet};

use astli_ir::{Module, ModuleId, Modules};
use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::copy_name::fresh_copy_name;
use sc_db::LibSet;
use sc_frontend::cells::Cells;
use sc_frontend::lower::sort_diags;
use sc_word::{OpId, ValueId, WModuleId, WordIr};

use crate::design::{Read, Tops};
use crate::{Failure, Finding};
use module::Interface;
use survey::Survey;

/// The Word IR with what was found on the way.
pub(crate) struct Lowered {
    pub(crate) ir: WordIr,
    pub(crate) tops: Vec<WModuleId>,
    pub(crate) parameter_sets: Vec<(String, String)>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) pads: Vec<Diagnostic>,
}

/// What the modules share while they are built.
struct Build<'a> {
    read: &'a Read,
    ir: WordIr,
    /// Per module of `astli` that is built.
    interfaces: BTreeMap<ModuleId, Interface>,
    /// The ops that nothing reads in the end: the placeholders of the pieces of the signals, and
    /// the selects that were tried and are not one-hot.
    unread: Vec<OpId>,
    /// The value that replaces each placeholder. They are replaced once for all modules: the
    /// pass over the operands costs the whole design.
    replaced: BTreeMap<ValueId, ValueId>,
    findings: Vec<Finding>,
    /// The notes of the ports on pad wires.
    pads: Vec<Diagnostic>,
}

/// The modules of the tops.
///
/// # Errors
///
/// [`Failure::Request`] when a top is a package.
pub(crate) fn roots(modules: &Modules<'_>, tops: &Tops) -> Result<Vec<ModuleId>, Failure> {
    let bodies = tops.bodies.iter();
    let roots: Option<Vec<ModuleId>> = bodies.map(|body| modules.of_body(*body)).collect();
    roots.ok_or_else(|| Failure::Request("a top is no module".to_owned()))
}

/// Lowers what the tops build. A module that `cells` names is the library module of its cell.
pub(crate) fn lower(
    read: &Read,
    modules: &Modules<'_>,
    surveys: &[Survey],
    roots: &[ModuleId],
    cells: &BTreeMap<ModuleId, String>,
    libs: Option<&LibSet>,
) -> Result<Lowered, Failure> {
    let order = callees_first(roots, |id| match cells.get(&id) {
        Some(_) => &[],
        None => &surveys[id.index()].callees,
    });
    let (standing, order): (Vec<_>, Vec<_>) =
        order.into_iter().partition(|id| cells.contains_key(id));
    let mut unsupported: Vec<_> = order
        .iter()
        .flat_map(|id| surveys[id.index()].unsupported.iter().cloned())
        .collect();
    if !unsupported.is_empty() {
        unsupported.sort_by(|a, b| (&a.place, &a.construct).cmp(&(&b.place, &b.construct)));
        unsupported.dedup();
        return Err(Failure::Unsupported(unsupported));
    }

    let definition = |id: ModuleId| {
        let symbol = modules.definition(id);
        read.elaboration
            .design()
            .symbol(symbol)
            .name
            .text
            .to_string()
    };
    let is_cell = |name: &str| libs.is_some_and(|libs| libs.cell(name).is_some());
    let (names, parameter_sets) = module_names(&order, definition, is_cell);
    let mut build = Build {
        read,
        ir: WordIr::new(),
        interfaces: BTreeMap::new(),
        unread: Vec::new(),
        replaced: BTreeMap::new(),
        findings: Vec::new(),
        pads: Vec::new(),
    };
    let mut library = Cells::new(libs);
    let mut errors = Vec::new();
    for id in standing {
        let md = modules.lower(id);
        match module::cell(&mut build, &md, &definition(id), &cells[&id], &mut library) {
            Ok(interface) => {
                build.interfaces.insert(id, interface);
            }
            Err(d) => errors.push(d),
        }
    }
    if !errors.is_empty() {
        return Err(Failure::Cells(errors));
    }
    for some in order.chunks(sc_kernel::pool::threads()) {
        let lowered: Vec<Module> = some
            .par_iter()
            .map(|id| {
                let mut md = modules.lower(*id);
                modules.settle_resets(&mut md);
                md
            })
            .collect();
        for md in &lowered {
            let callees = &surveys[md.id.index()].callees;
            if !callees
                .iter()
                .all(|(id, _)| build.interfaces.contains_key(id))
            {
                // One below has an error.
                continue;
            }
            match module::build(&mut build, md, &names[&md.id]) {
                Ok(interface) => {
                    build.interfaces.insert(md.id, interface);
                }
                Err(Failure::Pads(all)) => errors.extend(all),
                Err(other) => return Err(other),
            }
        }
    }
    if !errors.is_empty() {
        sort_diags(&mut errors);
        return Err(Failure::Pads(errors));
    }
    build
        .ir
        .replace_uses_map(&build.replaced)
        .map_err(Failure::Word)?;
    build.ir.kill_ops(&build.unread).map_err(Failure::Word)?;
    let tops = roots.iter().map(|id| build.interfaces[id].module).collect();
    let mut findings = build.findings;
    findings.sort_by(|a, b| (&a.place, a.code, &a.message).cmp(&(&b.place, b.code, &b.message)));
    findings.dedup();
    let mut pads = build.pads;
    sort_diags(&mut pads);
    Ok(Lowered {
        ir: build.ir,
        tops,
        parameter_sets,
        findings,
        pads,
    })
}

/// The modules below `roots`, each once and after those it instantiates. `astli` refuses a design
/// that instantiates itself without an end.
fn callees_first<'a>(
    roots: &[ModuleId],
    callees: impl Fn(ModuleId) -> &'a [(ModuleId, u32)],
) -> Vec<ModuleId> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    // A module, and whether what is below it is done.
    let mut todo: Vec<(ModuleId, bool)> = roots.iter().rev().map(|id| (*id, false)).collect();
    while let Some((id, done)) = todo.pop() {
        if done {
            out.push(id);
        } else if seen.insert(id) {
            todo.push((id, true));
            todo.extend(callees(id).iter().rev().map(|(id, _)| (*id, false)));
        }
    }
    out
}

/// The Word module name of each module, and `(module, definition)` for those that are not named
/// like their definition. The first module of a definition in the order of `astli`, from the top
/// down, has its name; the others are copies of it (`sc_core::copy_name`), none with the name of
/// a library cell.
fn module_names(
    modules: &[ModuleId],
    definition: impl Fn(ModuleId) -> String,
    is_cell: impl Fn(&str) -> bool,
) -> (BTreeMap<ModuleId, String>, Vec<(String, String)>) {
    let definitions: BTreeMap<ModuleId, String> =
        modules.iter().map(|id| (*id, definition(*id))).collect();
    let taken: BTreeSet<&str> = definitions.values().map(String::as_str).collect();
    let mut given: BTreeSet<String> = BTreeSet::new();
    let mut cursor: BTreeMap<&str, u32> = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut links = Vec::new();
    for (id, definition) in &definitions {
        let name = match cursor.get_mut(definition.as_str()) {
            None => {
                cursor.insert(definition, 1);
                definition.clone()
            }
            Some(next) => {
                let name = fresh_copy_name(definition, next, |n| {
                    taken.contains(n) || given.contains(n) || is_cell(n)
                });
                links.push((name.clone(), definition.clone()));
                name
            }
        };
        given.insert(name.clone());
        names.insert(*id, name);
    }
    links.sort();
    (names, links)
}
