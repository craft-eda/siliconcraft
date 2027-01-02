//! The resolution of a [`Model`] against a design into the [`Intent`] (Clause 8, phases 1 to 3,
//! as far as they do not need the connectivity of the design).
//!
//! What it decides, by clause:
//! - domains by 5.7.2: the checks of the reader (`domain_problems`) run again on the model, so
//!   a model that did not come from a read cannot give an intent without a unique answer
//!   (UPF0046, UPF0047, UPF0074); the element roots stay roots;
//! - attributes by 5.7.7: each command gives entries with the rank of its class, the
//!   instance-based ranks are above the model-based ones, an equal rank with two values for one
//!   port is [`UPF0120`], an entry that a higher rank of the same target covers is dropped or
//!   gets the port in `except`; the attributes that the design already has come before those of
//!   UPF (8.3.1: they are put before the file, so UPF wins at an equal rank);
//! - the implicit supply ports of the library cells the design uses (8.3.1): the supply pins
//!   of each cell, once per cell;
//! - strategies and supply connections stay candidates with their class (5.7.6, 5.7.9).
//!
//! Cost and threads: the commands are grouped in one pass of the size of the model (serial: it
//! is the size of the intent). The domains are resolved in parallel, each by the work of its own
//! roots and handles. The cells the design uses are collected in parallel per scope (the only
//! step that reads the design: one read of the instance modules of each scope, a set per scope
//! merged by a union, so the result is a set and does not depend on the order). Peak memory is
//! the intent plus, per thread, the set of one scope. The result is the same at any thread
//! count.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Code, Diagnostic, Severity};
use craft_core::hier_name::HierPath;
use craft_format::ReadResult;
use rayon::prelude::*;

use crate::cmd::domain::domain_problems;
use crate::codes::{UPF0120, UPF0121, UPF0122, UPF0152};
use crate::intent::{
    AttrSource, AttrTarget, CellSupply, ConnClass, DesignAttr, HandleSets, Intent, IntentDomain,
    IntentStrategy, LoadedScope, NetCandidate, Place, Placed, PortAttr, PortSel, SetCandidate,
    StrategyCandidate,
};
use crate::model::{
    CommandKind, DesignAttrs, Domain, Element, Granularity, Model, NameFormat, PortAttrs, PortDir,
    Recorded, StrategyKind, domains, strategies,
};
use crate::view::{DesignView, Name, ScopeId};

/// The rank of an attribute of an instance and of a model for `set_design_attributes` (5.7.7).
const DESIGN_INSTANCE: u8 = 5;
const DESIGN_MODEL: u8 = 1;

/// Resolves `model` against `view`. `threads` of 0 is the global pool of `rayon`.
///
/// # Errors
/// The diagnostics, with at least one error: a model that has no unique domain (5.7.2, 5.7.9)
/// or two values at the highest precedence for a port attribute (5.7.7).
pub fn resolve(model: &Model, view: &dyn DesignView, threads: usize) -> ReadResult<Intent> {
    let run = || resolve_in(model, view);
    if threads == 0 {
        return run();
    }
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(run),
        Err(_) => run(),
    }
}

fn place(r: &Recorded) -> Place {
    Place {
        file: r.file,
        line: r.line,
    }
}

fn diag_at(model: &Model, code: Code, at: Place, message: &str) -> Diagnostic {
    let name = model
        .files
        .get(at.file as usize)
        .map_or_else(String::new, |p| p.display().to_string());
    Diagnostic::new(code, format!("line {} of {name}: {message}", at.line))
}

fn placed<T: Clone>(r: &Recorded, item: &T) -> Placed<T> {
    Placed {
        at: place(r),
        scope: r.scope.clone(),
        model: r.model.clone(),
        item: item.clone(),
    }
}

/// The modules of the instances of scope `s` and the module of the scope.
fn modules_of(view: &dyn DesignView, s: ScopeId) -> BTreeSet<Name> {
    let mut out: BTreeSet<Name> = view.instance_modules(s).iter().cloned().collect();
    out.insert(Name::from(view.module_of(s)));
    out
}

#[allow(clippy::too_many_lines)]
fn resolve_in(model: &Model, view: &dyn DesignView) -> ReadResult<Intent> {
    let mut diags: Vec<Diagnostic> = Vec::new();
    let ds = domains(model);
    for (at, code, msg) in domain_problems(&ds, view) {
        diags.push(diag_at(
            model,
            code,
            Place {
                file: at.0,
                line: at.1,
            },
            &msg,
        ));
    }
    let mut intent = Intent {
        top_module: view.top_module().to_owned(),
        files: model.files.clone(),
        versions: Vec::new(),
        loads: Vec::new(),
        domains: Vec::new(),
        supply_ports: Vec::new(),
        supply_nets: Vec::new(),
        supply_sets: Vec::new(),
        associations: Vec::new(),
        net_connections: Vec::new(),
        set_connections: Vec::new(),
        equivalences: Vec::new(),
        correlations: Vec::new(),
        variations: Vec::new(),
        supply_states: Vec::new(),
        logic_ports: Vec::new(),
        logic_nets: Vec::new(),
        logic_connections: Vec::new(),
        power_states: Vec::new(),
        transitions: Vec::new(),
        groups: Vec::new(),
        psts: Vec::new(),
        switches: Vec::new(),
        switch_maps: Vec::new(),
        strategies: Vec::new(),
        retention_lists: Vec::new(),
        partial_on: None,
        repeater_maps: Vec::new(),
        retention_maps: Vec::new(),
        interface_cells: Vec::new(),
        name_format: NameFormat::in_force(model),
        cells: Vec::new(),
        power_models: Vec::new(),
        applications: Vec::new(),
        parameters: Vec::new(),
        design_attrs: Vec::new(),
        port_attrs: Vec::new(),
        implicit_supply: Vec::new(),
    };
    // One pass over the commands: the size of the model.
    let mut design_cmds: Vec<(&Recorded, &DesignAttrs)> = Vec::new();
    let mut port_cmds: Vec<(&Recorded, &PortAttrs)> = Vec::new();
    for r in &model.commands {
        match &r.kind {
            CommandKind::UpfVersion { version } => intent.versions.push(placed(r, version)),
            CommandKind::LoadUpf { file, scopes, .. } => {
                for s in scopes {
                    let module = view
                        .scope(s)
                        .map_or_else(String::new, |id| view.module_of(id).to_owned());
                    intent.loads.push(LoadedScope {
                        file: *file,
                        instance: s.clone(),
                        module,
                    });
                }
            }
            CommandKind::CreateSupplyPort(x) => intent.supply_ports.push(placed(r, x)),
            CommandKind::CreateSupplyNet(x) => intent.supply_nets.push(placed(r, x)),
            CommandKind::CreateSupplySet(x) => intent.supply_sets.push(placed(r, x)),
            CommandKind::AssociateSupplySet(x) => intent.associations.push(placed(r, x)),
            CommandKind::ConnectSupplyNet(x) => {
                // 5.7.6: with `-ports`, each port has its own class: a part of a port (a),
                // or a whole port (b). One candidate per class, in that order, each with its
                // own ports.
                let mut push = |class: ConnClass, ports: Vec<HierPath>| {
                    let mut connection = x.clone();
                    connection.ports = ports;
                    intent
                        .net_connections
                        .push(placed(r, &NetCandidate { class, connection }));
                };
                if x.ports.is_empty() {
                    let class = if x.elements.is_some() {
                        ConnClass::Instance
                    } else if x.domain.is_some() {
                        ConnClass::Region
                    } else {
                        ConnClass::Any
                    };
                    push(class, Vec::new());
                } else {
                    let (parts, whole): (Vec<HierPath>, Vec<HierPath>) = x
                        .ports
                        .iter()
                        .cloned()
                        .partition(|p| p.split_leaf().is_some_and(|(_, l)| l.contains('[')));
                    if !parts.is_empty() {
                        push(ConnClass::Part, parts);
                    }
                    if !whole.is_empty() {
                        push(ConnClass::Port, whole);
                    }
                }
            }
            CommandKind::ConnectSupplySet(x) => {
                let class = if x.elements.is_some() {
                    ConnClass::Instance
                } else if !x.set.handle.is_empty() {
                    ConnClass::Region
                } else {
                    ConnClass::Any
                };
                intent.set_connections.push(placed(
                    r,
                    &SetCandidate {
                        class,
                        connection: x.clone(),
                    },
                ));
            }
            CommandKind::SetEquivalent(x) => intent.equivalences.push(placed(r, x)),
            CommandKind::SetCorrelated(x) => intent.correlations.push(placed(r, x)),
            CommandKind::SetVariation(x) => intent.variations.push(placed(r, x)),
            CommandKind::AddSupplyState(x) => intent.supply_states.push(placed(r, x)),
            CommandKind::CreateLogicPort(x) => intent.logic_ports.push(placed(r, x)),
            CommandKind::CreateLogicNet { name } => intent.logic_nets.push(placed(r, name)),
            CommandKind::ConnectLogicNet(x) => intent.logic_connections.push(placed(r, x)),
            CommandKind::AddPowerState(x) => intent.power_states.push(placed(r, x)),
            CommandKind::AddStateTransition(x) => intent.transitions.push(placed(r, x)),
            CommandKind::CreatePowerStateGroup(x) => intent.groups.push(placed(r, x)),
            CommandKind::LegacyPst(x) => intent.psts.push(placed(r, x)),
            CommandKind::CreatePowerSwitch(x) => intent.switches.push(placed(r, x)),
            CommandKind::MapPowerSwitch(x) => intent.switch_maps.push(placed(r, x)),
            CommandKind::SetRetentionElements(x) => intent.retention_lists.push(placed(r, x)),
            CommandKind::SetPartialOnTranslation(x) => intent.partial_on = Some(*x),
            CommandKind::MapRepeaterCell(x) => intent.repeater_maps.push(placed(r, x)),
            CommandKind::MapRetentionCell(x) => intent.retention_maps.push(placed(r, x)),
            CommandKind::UseInterfaceCell(x) => intent.interface_cells.push(placed(r, x)),
            CommandKind::DefineCell(x) => intent.cells.push(placed(r, x)),
            CommandKind::DefinePowerModel(x) => intent.power_models.push(placed(r, x)),
            CommandKind::ApplyPowerModel(x) => intent.applications.push(placed(r, x)),
            CommandKind::AddParameter(x) => intent.parameters.push(placed(r, x)),
            CommandKind::SetDesignAttributes(x) => design_cmds.push((r, x)),
            CommandKind::SetPortAttributes(x) => port_cmds.push((r, x)),
            CommandKind::SetDesignTop { .. }
            | CommandKind::SetScope { .. }
            | CommandKind::CreateDomain(_)
            | CommandKind::SetStrategy(_)
            | CommandKind::NameFormat(_) => {}
        }
    }
    // Strategies: folded, by kind, name and domain, each with its candidates.
    for s in strategies(model) {
        let mut candidates = Vec::new();
        let mut index = 0usize;
        let mut prev: Option<*const Element> = None;
        for c in s.candidates() {
            if let Some(e) = c.element {
                let p: *const Element = e;
                if prev.is_some_and(|q| q != p) {
                    index += 1;
                }
                prev = Some(p);
            }
            candidates.push(StrategyCandidate {
                class: c.class,
                element: c.element.map(|_| index),
            });
        }
        intent.strategies.push(IntentStrategy {
            strategy: s,
            candidates,
        });
    }
    // The domains, in parallel: each depends on its own roots, handles and strategies.
    let mut assoc: BTreeMap<(HierPath, String), Vec<crate::model::Ref>> = BTreeMap::new();
    for a in &intent.associations {
        if let Some(h) = &a.item.handle
            && h.handle.len() == 1
        {
            assoc
                .entry((h.path.clone(), h.handle[0].clone()))
                .or_default()
                .extend(a.item.sets.iter().cloned());
        }
    }
    let mut by_domain: BTreeMap<&HierPath, Vec<usize>> = BTreeMap::new();
    for (i, s) in intent.strategies.iter().enumerate() {
        by_domain.entry(&s.strategy.domain).or_default().push(i);
    }
    intent.domains = ds
        .par_iter()
        .map(|d| resolve_domain(d, view, &assoc, &by_domain))
        .collect();
    // The cells and models the design uses: one read of each scope.
    let n = view.scope_count();
    #[allow(
        clippy::disallowed_methods,
        reason = "a union of sets does not depend on the order"
    )]
    let used: BTreeSet<Name> = (0..n)
        .into_par_iter()
        .map(|i| modules_of(view, ScopeId(u32::try_from(i).unwrap_or(u32::MAX))))
        .reduce(BTreeSet::new, |mut a, b| {
            a.extend(b);
            a
        });
    // The size of this step is the number of distinct cells, not of instances.
    for cell in &used {
        let pins = view.supply_pins(cell);
        if !pins.is_empty() {
            let mut pins = pins.to_vec();
            pins.sort_by(|a, b| a.name.cmp(&b.name));
            intent.implicit_supply.push(CellSupply {
                cell: cell.clone(),
                pins,
            });
        }
    }
    // What the library of each used cell implies (8.3.1, Annex F); the size of this step is the
    // number of distinct cells.
    let mut lib_design: Vec<DesignAttr> = Vec::new();
    let mut lib_port: Vec<PortAttr> = Vec::new();
    for cell in &used {
        for a in view.cell_attributes(cell) {
            match &a.port {
                None => lib_design.push(DesignAttr {
                    target: AttrTarget::Model(cell.to_string()),
                    name: a.name.clone(),
                    value: a.value.clone(),
                    rank: DESIGN_MODEL,
                    source: AttrSource::Design,
                    at: None,
                }),
                Some(port) => lib_port.push(PortAttr {
                    target: AttrTarget::Model(cell.to_string()),
                    ports: PortSel::Named {
                        port: port.to_string(),
                        part: a.part.clone(),
                    },
                    dirs: None,
                    except: Vec::new(),
                    name: a.name.clone(),
                    value: a.value.clone(),
                    rank: if a.part.is_some() { 4 } else { 3 },
                    source: AttrSource::Design,
                    at: None,
                }),
            }
        }
    }
    attributes(
        model,
        view,
        &design_cmds,
        &port_cmds,
        (lib_design, lib_port),
        &mut intent,
        &mut diags,
    );
    // A model that no instance has (5.8): noted once.
    let mut unmatched: BTreeMap<String, Place> = BTreeMap::new();
    for (r, c) in &design_cmds {
        for m in c.models.iter().flatten() {
            unmatched.entry(m.clone()).or_insert_with(|| place(r));
        }
    }
    for (r, c) in &port_cmds {
        if let Some(m) = &c.model {
            unmatched.entry(m.clone()).or_insert_with(|| place(r));
        }
    }
    for (m, at) in unmatched {
        if !used.contains(m.as_str()) && m != intent.top_module {
            diags.push(diag_at(
                model,
                UPF0122,
                at,
                &format!("the model `{m}` is the module of no instance of the design"),
            ));
        }
    }
    if diags.iter().any(|d| d.severity() == Severity::Error) {
        return Err(diags);
    }
    Ok((intent, diags))
}

fn resolve_domain(
    d: &Domain,
    view: &dyn DesignView,
    assoc: &BTreeMap<(HierPath, String), Vec<crate::model::Ref>>,
    by_domain: &BTreeMap<&HierPath, Vec<usize>>,
) -> IntentDomain {
    let roots = d
        .elements
        .iter()
        .flatten()
        .map(|p| (p.clone(), view.scope(p).is_some()))
        .collect();
    let mut names: Vec<&str> = vec!["primary"];
    for s in &d.supplies {
        if !names.contains(&s.handle.as_str()) {
            names.push(&s.handle);
        }
    }
    let handles = names
        .into_iter()
        .map(|h| {
            let mut sets: Vec<crate::model::Ref> = d
                .supplies
                .iter()
                .filter(|s| s.handle == h)
                .filter_map(|s| s.set.clone())
                .collect();
            if let Some(a) = assoc.get(&(d.name.clone(), h.to_owned())) {
                for s in a {
                    if !sets.contains(s) {
                        sets.push(s.clone());
                    }
                }
            }
            HandleSets {
                handle: h.to_owned(),
                sets,
            }
        })
        .collect();
    IntentDomain {
        domain: d.clone(),
        roots,
        handles,
        strategies: by_domain.get(&d.name).cloned().unwrap_or_default(),
    }
}

// ---- attributes (5.7.7) ----------------------------------------------------------------------

#[allow(clippy::ref_option, reason = "the field is `&Option<T>` at the call")]
fn dirs_overlap(a: &Option<Vec<PortDir>>, b: &Option<Vec<PortDir>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.iter().any(|d| y.contains(d)),
        _ => true,
    }
}

/// Whether the directions of `inner` are all in `outer`.
#[allow(clippy::ref_option, reason = "the field is `&Option<T>` at the call")]
fn dirs_cover(outer: &Option<Vec<PortDir>>, inner: &Option<Vec<PortDir>>) -> bool {
    match (outer, inner) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(o), Some(i)) => i.iter().all(|d| o.contains(d)),
    }
}

fn attributes(
    model: &Model,
    view: &dyn DesignView,
    design_cmds: &[(&Recorded, &DesignAttrs)],
    port_cmds: &[(&Recorded, &PortAttrs)],
    lib: (Vec<DesignAttr>, Vec<PortAttr>),
    intent: &mut Intent,
    diags: &mut Vec<Diagnostic>,
) {
    let (lib_design, lib_port) = lib;
    // Design attributes: one entry per target, name, rank and source; a later UPF command for
    // the same triple with another value replaces the earlier one, with a note.
    let mut table: BTreeMap<(AttrTarget, String, u8, AttrSource), DesignAttr> = BTreeMap::new();
    let mut from_design: BTreeSet<HierPath> = BTreeSet::new();
    // What the library gives comes before the file (8.3.1); a later entry for the same key
    // replaces the earlier one.
    for a in lib_design {
        table.insert(
            (a.target.clone(), a.name.clone(), a.rank, AttrSource::Design),
            a,
        );
    }
    for (r, c) in design_cmds {
        let at = place(r);
        let mut targets: Vec<(AttrTarget, u8)> = Vec::new();
        for m in c.models.iter().flatten() {
            targets.push((AttrTarget::Model(m.clone()), DESIGN_MODEL));
        }
        for e in c.elements.iter().flatten() {
            if c.exclude
                .iter()
                .flatten()
                .any(|x| x.target.path == e.target.path)
            {
                continue;
            }
            targets.push((AttrTarget::Instance(e.target.path.clone()), DESIGN_INSTANCE));
            // What the design has on the instance comes first (8.3.1).
            if e.class == Granularity::Instance
                && from_design.insert(e.target.path.clone())
                && let Some((parent, leaf)) = view.split_name(&e.target.path)
                && let Some(s) = view.scope(&parent)
            {
                for (k, v) in view.attributes(s, &Name::from(leaf)) {
                    // HDL attributes count as `set_design_attributes -models` (5.6): the
                    // rank of a model, so an instance attribute of UPF is above them.
                    table.insert(
                        (
                            AttrTarget::Instance(e.target.path.clone()),
                            k.clone(),
                            DESIGN_MODEL,
                            AttrSource::Design,
                        ),
                        DesignAttr {
                            target: AttrTarget::Instance(e.target.path.clone()),
                            name: k.clone(),
                            value: v.clone(),
                            rank: DESIGN_MODEL,
                            source: AttrSource::Design,
                            at: None,
                        },
                    );
                }
            }
        }
        for (target, rank) in targets {
            for (name, value) in &c.attributes {
                let key = (target.clone(), name.clone(), rank, AttrSource::Upf);
                if let Some(old) = table.get(&key)
                    && old.value != *value
                {
                    diags.push(diag_at(
                        model,
                        UPF0121,
                        at,
                        &format!(
                            "the attribute `{name}` of {} is `{}` since line {} and is set to `{value}` here; the later value applies",
                            show(&target),
                            old.value,
                            old.at.map_or(0, |p| p.line)
                        ),
                    ));
                }
                table.insert(
                    key,
                    DesignAttr {
                        target: target.clone(),
                        name: name.clone(),
                        value: value.clone(),
                        rank,
                        source: AttrSource::Upf,
                        at: Some(at),
                    },
                );
            }
        }
    }
    // A total order: target, name, then the highest rank and source first.
    let mut list: Vec<DesignAttr> = table.into_values().collect();
    list.sort_by(|a, b| {
        (
            &a.target,
            &a.name,
            std::cmp::Reverse(a.rank),
            std::cmp::Reverse(a.source),
        )
            .cmp(&(
                &b.target,
                &b.name,
                std::cmp::Reverse(b.rank),
                std::cmp::Reverse(b.source),
            ))
    });
    intent.design_attrs = list;
    intent.port_attrs = port_attributes(model, port_cmds, lib_port, diags);
}

fn show(t: &AttrTarget) -> String {
    match t {
        AttrTarget::Instance(p) => format!("`/{}`", p.as_flat()),
        AttrTarget::Model(m) => format!("the model `{m}`"),
    }
}

/// The entries of the commands of `set_port_attributes`, with the rank of their class.
fn raw_port_entries(port_cmds: &[(&Recorded, &PortAttrs)]) -> Vec<PortAttr> {
    let mut out: Vec<PortAttr> = Vec::new();
    for (r, c) in port_cmds {
        let at = place(r);
        let excluded = |inst: Option<&HierPath>, port: &str| {
            c.exclude_ports
                .iter()
                .flatten()
                .any(|x| x.port == port && x.instance.as_ref() == inst)
        };
        let mut push = |target: AttrTarget, ports: PortSel, rank: u8, except: Vec<String>| {
            for (name, value) in &c.attributes {
                out.push(PortAttr {
                    target: target.clone(),
                    ports: ports.clone(),
                    dirs: c.applies_to.clone(),
                    except: except.clone(),
                    name: name.clone(),
                    value: value.clone(),
                    rank,
                    source: AttrSource::Upf,
                    at: Some(at),
                });
            }
        };
        let with_dirs = c.applies_to.is_some();
        if let Some(m) = &c.model {
            if let Some(list) = &c.ports {
                for p in list {
                    if excluded(None, &p.port) {
                        continue;
                    }
                    let rank = if p.part.is_some() { 4 } else { 3 };
                    push(
                        AttrTarget::Model(m.clone()),
                        PortSel::Named {
                            port: p.port.clone(),
                            part: p.part.clone(),
                        },
                        rank,
                        Vec::new(),
                    );
                }
            } else {
                let except = c
                    .exclude_ports
                    .iter()
                    .flatten()
                    .map(|x| x.port.clone())
                    .collect();
                push(
                    AttrTarget::Model(m.clone()),
                    PortSel::All,
                    if with_dirs { 2 } else { 1 },
                    except,
                );
            }
            continue;
        }
        for p in c.ports.iter().flatten() {
            let Some(inst) = &p.instance else { continue };
            if excluded(Some(inst), &p.port)
                || c.exclude_elements
                    .iter()
                    .flatten()
                    .any(|x| x.target.path == *inst)
            {
                continue;
            }
            let rank = if p.part.is_some() { 8 } else { 7 };
            push(
                AttrTarget::Instance(inst.clone()),
                PortSel::Named {
                    port: p.port.clone(),
                    part: p.part.clone(),
                },
                rank,
                Vec::new(),
            );
        }
        for e in c.elements.iter().flatten() {
            let path = &e.target.path;
            if c.exclude_elements
                .iter()
                .flatten()
                .any(|x| x.target.path == *path)
            {
                continue;
            }
            let except: Vec<String> = c
                .exclude_ports
                .iter()
                .flatten()
                .filter(|x| x.instance.as_ref() == Some(path))
                .map(|x| x.port.clone())
                .collect();
            push(
                AttrTarget::Instance(path.clone()),
                PortSel::All,
                if with_dirs { 6 } else { 5 },
                except,
            );
        }
    }
    out
}

/// The bits of a select, `[3]` or `[3:0]`, as `(low, high)`.
fn select_range(part: &str) -> Option<(u32, u32)> {
    let inner = part.strip_prefix('[')?.strip_suffix(']')?;
    let (a, b) = if let Some((a, b)) = inner.split_once(':') {
        (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?)
    } else {
        let a = inner.trim().parse::<u32>().ok()?;
        (a, a)
    };
    Some((a.min(b), a.max(b)))
}

/// 5.7.7: two entries for parts of one port at one rank, with different values and a direction
/// in common, whose selects share a bit, have no unique value: [`UPF0152`]. Per port, rank and
/// direction the entries are swept in the order of their low bit with the entry that reaches
/// furthest: when no conflict has been found yet, all entries that overlap one entry carry one
/// value, so the entry of the furthest reach stands for them. The cost is that of sorting the
/// entries of one attribute of one target.
fn overlapping_parts(
    model: &Model,
    target: &AttrTarget,
    name: &str,
    kept: &[PortAttr],
    diags: &mut Vec<Diagnostic>,
) {
    #[allow(clippy::type_complexity, reason = "one use")]
    let mut groups: BTreeMap<(&str, u8, PortDir), Vec<(u32, u32, usize)>> = BTreeMap::new();
    for (i, e) in kept.iter().enumerate() {
        let PortSel::Named {
            port,
            part: Some(part),
        } = &e.ports
        else {
            continue;
        };
        let Some((lo, hi)) = select_range(part) else {
            continue;
        };
        let dirs = [PortDir::Inputs, PortDir::Outputs, PortDir::Inouts];
        for d in dirs {
            if e.dirs.as_ref().is_none_or(|l| l.contains(&d)) {
                groups
                    .entry((port.as_str(), e.rank, d))
                    .or_default()
                    .push((lo, hi, i));
            }
        }
    }
    let mut reported: BTreeSet<(usize, usize)> = BTreeSet::new();
    for ((port, rank, _), mut list) in groups {
        list.sort_unstable();
        let mut reach: Option<(u32, usize)> = None;
        for &(lo, hi, i) in &list {
            if let Some((r_hi, r)) = reach
                && r_hi >= lo
                && kept[r].value != kept[i].value
                && reported.insert((r.min(i), r.max(i)))
            {
                let (a, b) = (&kept[r], &kept[i]);
                let show_part = |e: &PortAttr| match &e.ports {
                    PortSel::Named { part, .. } => part.clone().unwrap_or_default(),
                    PortSel::All => String::new(),
                };
                let at = a.at.max(b.at).unwrap_or(Place { file: 0, line: 0 });
                diags.push(diag_at(
                    model,
                    UPF0152,
                    at,
                    &format!(
                        "the attribute `{name}` of {} has the value `{}` for `{port}{}` and the value `{}` for `{port}{}`; the selects share a bit and both are at rank {rank} of 5.7.7",
                        show(target),
                        a.value,
                        show_part(a),
                        b.value,
                        show_part(b),
                    ),
                ));
            }
            if reach.is_none_or(|(r_hi, _)| hi > r_hi) {
                reach = Some((hi, i));
            }
        }
    }
}

/// 5.7.7 for the ports: conflicts at the highest rank, and the entries that a higher rank of
/// the same target covers.
fn port_attributes(
    model: &Model,
    port_cmds: &[(&Recorded, &PortAttrs)],
    lib_port: Vec<PortAttr>,
    diags: &mut Vec<Diagnostic>,
) -> Vec<PortAttr> {
    let mut raw = lib_port;
    // One entry per cell, pin, select and name from the library: the last one.
    {
        let mut seen: BTreeSet<(AttrTarget, PortSel, String)> = BTreeSet::new();
        let mut keep: Vec<PortAttr> = Vec::new();
        for e in raw.drain(..).rev() {
            if seen.insert((e.target.clone(), e.ports.clone(), e.name.clone())) {
                keep.push(e);
            }
        }
        keep.reverse();
        raw = keep;
    }
    raw.extend(raw_port_entries(port_cmds));
    // Group by target and attribute: the work of one group is its own entries.
    let mut groups: BTreeMap<(AttrTarget, String), Vec<PortAttr>> = BTreeMap::new();
    for e in raw {
        groups
            .entry((e.target.clone(), e.name.clone()))
            .or_default()
            .push(e);
    }
    let mut out: Vec<PortAttr> = Vec::new();
    for ((target, name), entries) in groups {
        // Entries with the same ports and rank: one value, or a conflict (5.7.7).
        let mut same: BTreeMap<(&PortSel, u8), Vec<&PortAttr>> = BTreeMap::new();
        for e in &entries {
            same.entry((&e.ports, e.rank)).or_default().push(e);
        }
        let mut kept: Vec<PortAttr> = Vec::new();
        for ((ports, rank), list) in same {
            let mut done: Vec<&PortAttr> = Vec::new();
            // What the library gives is put before the file: at one rank UPF wins (8.3.1).
            let upf = list.iter().any(|e| e.source == AttrSource::Upf);
            for e in list {
                if upf && e.source == AttrSource::Design {
                    continue;
                }
                if let Some(o) = done
                    .iter()
                    .find(|o| o.value != e.value && dirs_overlap(&o.dirs, &e.dirs))
                {
                    let what = match ports {
                        PortSel::All => "every port".to_owned(),
                        PortSel::Named { port, part } => {
                            format!("the port `{port}{}`", part.as_deref().unwrap_or(""))
                        }
                    };
                    diags.push(diag_at(
                        model,
                        UPF0120,
                        e.at.or(o.at).unwrap_or(Place { file: 0, line: 0 }),
                        &format!(
                            "the attribute `{name}` of {what} of {} has the value `{}` (line {}) and the value `{}` here, both at rank {rank} of 5.7.7",
                            show(&target),
                            o.value,
                            o.at.map_or(0, |p| p.line),
                            e.value
                        ),
                    ));
                    continue;
                }
                if !done
                    .iter()
                    .any(|o| o.value == e.value && o.dirs == e.dirs && o.except == e.except)
                {
                    done.push(e);
                    kept.push(e.clone());
                }
            }
        }
        overlapping_parts(model, &target, &name, &kept, diags);
        // A higher rank of the same port covers a lower one; a named port of a higher rank is
        // taken out of an entry for every port.
        let named: Vec<usize> = (0..kept.len())
            .filter(|&i| matches!(kept[i].ports, PortSel::Named { .. }))
            .collect();
        let mut drop: BTreeSet<usize> = BTreeSet::new();
        let mut except: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let mut by_port: BTreeMap<&PortSel, Vec<usize>> = BTreeMap::new();
        for &i in &named {
            by_port.entry(&kept[i].ports).or_default().push(i);
        }
        for list in by_port.values() {
            for &i in list {
                for &j in list {
                    if kept[j].rank > kept[i].rank && dirs_cover(&kept[j].dirs, &kept[i].dirs) {
                        drop.insert(i);
                    }
                }
            }
        }
        for (a, ea) in kept.iter().enumerate() {
            if ea.ports != PortSel::All {
                continue;
            }
            for &i in &named {
                let en = &kept[i];
                if en.rank > ea.rank && dirs_overlap(&en.dirs, &ea.dirs) {
                    // Only a whole port leaves the entry: another bit of the port still has it.
                    if let PortSel::Named { port, part: None } = &en.ports {
                        except.entry(a).or_default().push(port.clone());
                    }
                }
            }
            for (b, eb) in kept.iter().enumerate() {
                if b != a
                    && eb.ports == PortSel::All
                    && eb.rank > ea.rank
                    && dirs_cover(&eb.dirs, &ea.dirs)
                {
                    drop.insert(a);
                }
            }
        }
        for (i, mut e) in kept.into_iter().enumerate() {
            if drop.contains(&i) {
                continue;
            }
            if let Some(x) = except.remove(&i) {
                e.except.extend(x);
            }
            e.except.sort();
            e.except.dedup();
            out.push(e);
        }
    }
    out.sort_by(|a, b| {
        (
            &a.target,
            &a.name,
            &a.ports,
            std::cmp::Reverse(a.rank),
            &a.dirs,
            &a.value,
        )
            .cmp(&(
                &b.target,
                &b.name,
                &b.ports,
                std::cmp::Reverse(b.rank),
                &b.dirs,
                &b.value,
            ))
    });
    out
}

/// The strategies of one kind of the intent, for the tests.
#[must_use]
pub fn strategies_of(intent: &Intent, kind: StrategyKind) -> Vec<&IntentStrategy> {
    intent
        .strategies
        .iter()
        .filter(|s| s.strategy.kind == kind)
        .collect()
}
