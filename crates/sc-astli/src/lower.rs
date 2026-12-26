//! Lowering of the word-level form of `astli` to Word IR.
//!
//! The modules are surveyed first, in parallel: what each instantiates, and every construct that
//! has no form here. Then they are built, a module after those it instantiates. `astli` lowers
//! the modules in parallel, as many at once as there are threads, and the ops go into the one
//! Word IR in order, so the peak is the Word IR and one module per thread.

mod module;
mod names;
mod slices;
mod survey;

use std::collections::{BTreeMap, BTreeSet};

use astli_ir::{Module, ModuleId, Modules};
use rayon::prelude::*;
use sc_core::copy_name::fresh_copy_name;
use sc_word::{OpId, ValueId, WModuleId, WordIr};

use crate::design::{Read, Tops};
use crate::{Failure, Finding};
use module::Interface;

/// The Word IR with what was found on the way.
pub(crate) struct Lowered {
    pub(crate) ir: WordIr,
    pub(crate) tops: Vec<WModuleId>,
    pub(crate) parameter_sets: Vec<(String, String)>,
    pub(crate) findings: Vec<Finding>,
}

/// What the modules share while they are built.
struct Build<'a> {
    read: &'a Read,
    ir: WordIr,
    /// Per module of `astli` that is built.
    interfaces: BTreeMap<ModuleId, Interface>,
    /// The placeholders of the pieces of the signals, and the value that replaces each. They are
    /// replaced once for all modules: the pass over the operands costs the whole design.
    placeholders: Vec<OpId>,
    replaced: BTreeMap<ValueId, ValueId>,
    findings: Vec<Finding>,
}

/// Lowers what the tops build.
pub(crate) fn lower(read: &Read, tops: &Tops) -> Result<Lowered, Failure> {
    let modules = Modules::new(&read.elaboration, &tops.built);
    let roots: Vec<ModuleId> = tops
        .bodies
        .iter()
        .filter_map(|body| modules.of_body(*body))
        .collect();
    if roots.len() != tops.bodies.len() {
        return Err(Failure::Request("a top is no module".to_owned()));
    }
    let surveys = modules.each(|md| survey::Survey::of(read, &md));
    let order = callees_first(&roots, |id| &surveys[id.index()].callees);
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
    let (names, parameter_sets) = module_names(&order, definition);
    let mut build = Build {
        read,
        ir: WordIr::new(),
        interfaces: BTreeMap::new(),
        placeholders: Vec::new(),
        replaced: BTreeMap::new(),
        findings: Vec::new(),
    };
    for some in order.chunks(sc_kernel::pool::threads()) {
        let lowered: Vec<Module> = some.par_iter().map(|id| modules.lower(*id)).collect();
        for md in &lowered {
            let interface = module::build(&mut build, md, &names[&md.id])?;
            build.interfaces.insert(md.id, interface);
        }
    }
    build
        .ir
        .replace_uses_map(&build.replaced)
        .map_err(Failure::Word)?;
    build
        .ir
        .kill_ops(&build.placeholders)
        .map_err(Failure::Word)?;
    let tops = roots.iter().map(|id| build.interfaces[id].module).collect();
    let mut findings = build.findings;
    findings.sort_by(|a, b| (&a.place, a.code, &a.message).cmp(&(&b.place, b.code, &b.message)));
    findings.dedup();
    Ok(Lowered {
        ir: build.ir,
        tops,
        parameter_sets,
        findings,
    })
}

/// The modules below `roots`, each once and after those it instantiates. `astli` refuses a design
/// that instantiates itself without an end.
fn callees_first<'a>(
    roots: &[ModuleId],
    callees: impl Fn(ModuleId) -> &'a [ModuleId],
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
            todo.extend(callees(id).iter().rev().map(|id| (*id, false)));
        }
    }
    out
}

/// The Word module name of each module, and `(module, definition)` for those that are not named
/// like their definition. The first module of a definition in the order of `astli`, from the top
/// down, has its name; the others are copies of it (`sc_core::copy_name`).
fn module_names(
    modules: &[ModuleId],
    definition: impl Fn(ModuleId) -> String,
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
                let name =
                    fresh_copy_name(definition, next, |n| taken.contains(n) || given.contains(n));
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
