//! The guard: a command that adds, moves or removes cells or nets refuses when it cannot keep
//! the power intent record valid.
//!
//! Until a step is domain-aware, a new cell lands in a domain by the prefix of its name only,
//! so the record could name the wrong thing. The guard passes when the design has no record, or
//! when the record has one power domain and names nothing below the top-level ports.

use craft_api::diag::Diagnostic;
use craft_core::hier_name::HierPath;
use sc_upf::Intent;
use sc_upf::intent::AttrTarget;
use sc_upf::model::ElementList;

use crate::paths::collect;

use crate::codes::REFUSED;
use crate::record::PowerIntent;

/// Checks that `command`, which changes cells or nets, may run on `design`.
///
/// Reads the record only, never the design, so the cost does not depend on the design size.
///
/// # Errors
/// `PWI0014` naming the command and the power domains of the record; for a record with one
/// domain, also the first name below the top-level ports.
pub fn guard(design: &craft_db::Design, command: &str) -> Result<(), Diagnostic> {
    let Some(rec) = PowerIntent::of(design) else {
        return Ok(());
    };
    let i = &rec.intent;
    let domains: Vec<&str> = i.domains.iter().map(|d| d.domain.name.as_flat()).collect();
    if domains.len() > 1 {
        return Err(refuse(command, &domains, None));
    }
    match first_name_below_top(i) {
        None => Ok(()),
        Some(name) => Err(refuse(command, &domains, Some(&name))),
    }
}

fn refuse(command: &str, domains: &[&str], name: Option<&str>) -> Diagnostic {
    let list = if domains.is_empty() {
        "none".to_owned()
    } else {
        domains.join(", ")
    };
    let why = match name {
        None => format!("the design has {} power domains", domains.len()),
        Some(n) => format!("the power intent names {n}, which is not a top-level port"),
    };
    Diagnostic::new(
        REFUSED,
        format!(
            "`{command}` adds, moves or removes cells or nets and cannot yet keep the power \
             intent valid: {why} (domains: {list}); the command was not run and the design is \
             unchanged"
        ),
    )
}

/// The first thing a single-domain record names that is not a top-level port, as text.
///
/// Every path of the record with two parts or more is below the top. A name of one part is a
/// UPF object (a domain, a supply, a strategy) or a top-level port, except where the record
/// holds instances in a field of its own, which are checked one by one.
fn first_name_below_top(i: &Intent) -> Option<String> {
    for d in &i.domains {
        if let Some((p, _)) = d.roots.iter().find(|(p, _)| !p.is_root()) {
            return Some(format!("the domain element `{}`", p.display()));
        }
    }
    let listed = |l: &ElementList| l.iter().flatten().next().map(|e| e.target.path.display());
    let paths = |l: &Option<Vec<HierPath>>| l.iter().flatten().next().map(HierPath::display);
    for s in &i.strategies {
        let s = &s.strategy;
        if let Some(p) = listed(&s.elements).or_else(|| listed(&s.exclude)) {
            return Some(format!("the element `{p}` of a strategy"));
        }
        if let Some(inst) = s.instances.first() {
            return Some(match &inst.instance {
                Some(p) => format!("the instance `{}` of a strategy", p.display()),
                None => "an instance of a strategy".to_owned(),
            });
        }
    }
    for m in &i.retention_maps {
        if let Some(p) = listed(&m.item.elements).or_else(|| listed(&m.item.exclude)) {
            return Some(format!("the element `{p}` of a retention cell mapping"));
        }
    }
    for m in &i.repeater_maps {
        if let Some(p) = listed(&m.item.elements).or_else(|| listed(&m.item.exclude)) {
            return Some(format!("the element `{p}` of a repeater cell mapping"));
        }
    }
    if let Some(l) = i.retention_lists.first() {
        return Some(format!(
            "the retention elements `{}`",
            l.item.name.display()
        ));
    }
    for c in &i.net_connections {
        if let Some(p) = paths(&c.item.connection.elements) {
            return Some(format!("the element `{p}` of a supply net connection"));
        }
    }
    for c in &i.set_connections {
        let c = &c.item.connection;
        if let Some(p) = paths(&c.elements).or_else(|| paths(&c.exclude_elements)) {
            return Some(format!("the element `{p}` of a supply set connection"));
        }
    }
    for a in &i.applications {
        if let Some(p) = a.item.instances.first() {
            return Some(format!("the power model instance `{}`", p.display()));
        }
    }
    if let Some(l) = i.loads.first() {
        return Some(format!(
            "the scope `{}` of a loaded file",
            l.instance.display()
        ));
    }
    for p in &i.power_states {
        if p.item.states.iter().any(|s| s.logic.is_some()) {
            return Some(format!(
                "a logic expression of the power states of `{}`",
                p.item.object.path.display()
            ));
        }
    }
    for s in &i.switches {
        if let Some(p) = s.item.instances.first() {
            return Some(format!("the switch instance `{}`", p.display()));
        }
        if s.item.removed_instances > 0 {
            return Some(format!(
                "an instance of the switch `{}`",
                s.item.name.display()
            ));
        }
    }
    if let Some(c) = i.logic_connections.first() {
        return Some(format!("the logic net `{}`", c.item.net.display()));
    }
    for a in &i.design_attrs {
        if let AttrTarget::Instance(p) = &a.target
            && !p.is_root()
        {
            return Some(format!("the attribute of the instance `{}`", p.display()));
        }
    }
    for a in &i.port_attrs {
        if let AttrTarget::Instance(p) = &a.target
            && !p.is_root()
        {
            return Some(format!(
                "the port attribute of the instance `{}`",
                p.display()
            ));
        }
    }
    // Every other path of the record (signals, switch controls, supply references, sources and
    // sinks): two parts or more is below the top.
    collect(i)
        .into_iter()
        .find(|p| p.segments().nth(1).is_some())
        .map(|p| format!("the name `{}`", p.display()))
}
