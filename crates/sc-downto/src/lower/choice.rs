//! The architecture of an entity that has several when nothing names one.

use downto::api::{UnitInfo, UnitKind};
use downto::design::{Binding, Design};
use std::collections::{BTreeMap, BTreeSet};

use super::{Log, NoteKind, Role};

impl Log<'_> {
    /// Notes each entity of which the design takes the last of several architectures because
    /// neither the unit around the instance nor a configuration names it (IEEE 1076-2008 7.3.3),
    /// once. `index` has the design units of the sources.
    pub(super) fn note_choices(&mut self, index: &[UnitInfo], roles: &[Role]) {
        let mut several: BTreeMap<_, Vec<&UnitInfo>> = BTreeMap::new();
        for info in index {
            if info.id.kind == UnitKind::Architecture {
                let entity = (info.id.library.as_str(), info.id.primary.as_str());
                several.entry(entity).or_default().push(info);
            }
        }
        several.retain(|_, all| all.len() > 1);
        if several.is_empty() {
            return;
        }
        let design = self.design;
        for i in unnamed(design, index, roles) {
            let du = &design.units[i];
            let (library, entity) = (du.unit.library.as_str(), du.unit.entity.as_str());
            // Without the entity its later units say nothing again.
            let Some(mut all) = several.remove(&(library, entity)) else {
                continue;
            };
            let Some(at) = self.place(du.span(du.unit.architecture_span)) else {
                continue;
            };
            all.sort_by_key(|info| (info.file.0, info.range.start));
            let names = all.iter().filter_map(|info| info.id.secondary.as_ref());
            let names: Vec<String> = names.map(ToString::to_string).collect();
            let message = format!(
                "entity {library}.{entity} has the architectures {}, and nothing names one: {} is \
                 used, the last one in the order of the sources",
                names.join(", "),
                du.unit.architecture
            );
            self.note_object(NoteKind::Architecture, at, message);
        }
    }
}

/// The modules among the units of `design` with an architecture that nothing names.
fn unnamed(design: &Design, index: &[UnitInfo], roles: &[Role]) -> BTreeSet<usize> {
    let is_module = |i: usize| matches!(roles[i], Role::Module(_));
    // The architectures that each design unit names, by its name.
    let named: BTreeMap<String, BTreeSet<String>> = (index.iter())
        .map(|info| {
            let binds = info.binds.iter().map(ToString::to_string);
            (info.id.to_string(), binds.collect())
        })
        .collect();
    let mut found = BTreeSet::new();
    let mut configurations = BTreeSet::new();
    if let Some(top) = design.top {
        if let Some(name) = &design.configuration {
            let library = &design.units[top.index()].unit.library;
            configurations.insert(format!("{library}.{name}"));
        } else {
            found.insert(top.index());
        }
    }
    let mut instances = Vec::new();
    for (_, du) in (design.units.iter().enumerate()).filter(|(i, _)| is_module(*i)) {
        let own = named.get(&du.name());
        for instance in &du.unit.instances {
            match instance.binding {
                Binding::Unit {
                    configuration: Some(name),
                    ..
                } => {
                    configurations.insert(du.unit.expanded_name(name));
                }
                Binding::Unit { unit, .. } => {
                    instances.push((own, du.children[unit.index()].index()));
                }
                Binding::BlackBox { .. } | Binding::Unknown(_) => {}
            }
        }
    }
    let of_configurations = configurations.iter().filter_map(|name| named.get(name));
    let of_configurations: Vec<_> = of_configurations.collect();
    for (own, child) in instances {
        let name = design.units[child].name();
        let mut all = own.into_iter().chain(of_configurations.iter().copied());
        if !all.any(|names| names.contains(&name)) {
            found.insert(child);
        }
    }
    found.retain(|i| is_module(*i));
    found
}
