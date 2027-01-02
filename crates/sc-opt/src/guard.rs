//! `set_dont_touch`: the one check of the edit API.
//!
//! The constraints mark instances and nets ([`DontTouch`], from `Timer::dont_touch`). An edit
//! never changes a marked object:
//!
//! - a resize changes the cell of its instance;
//! - a buffer plan changes the nets it names and the nets its pin moves leave (a pin of a
//!   marked instance may move: the instance stays as it is);
//! - a removal takes buffers and the nets they drive away.
//!
//! [`apply`](crate::apply) and the removal planner ask this module and refuse a marked object
//! (`OPT0091` from `apply` is a bug of the caller). A caller that wants to go on filters its
//! plans first ([`Guard`]): a plan that touches a marked object is left out as a whole, and
//! the fix it would have made is recorded in [`Blocked`], one entry per object whatever the
//! number of fixes, in object order (instances, then nets, each in ID order, which is the order
//! of the input). [`Blocked::diagnostics`] makes the notes of a step, `OPT0090`.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId};
use craft_core::names::NameLookup;
use craft_db::Design;
use craft_db::dont_touch::DontTouch;
use sc_synth::rewrite::EngineState;

use crate::codes::{DONT_TOUCH_BLOCKED, DONT_TOUCH_REBUILD};
use crate::plan::{BufferPlan, ResizePlan};

/// The invariant of the top repair with blocks: an instance of a block (its master is a module
/// that `design.block` marks) is never resized or cloned. Pins of it may move and buffers may
/// drive and load it; the instance itself is the one result of the repair of its block. An
/// instance of any other module is no cell either, and the generic check of the plan refuses it
/// (`OPT0025`).
///
/// # Errors
/// `OPT0238` for an instance of a block, `what` being the edit.
pub fn refuse_block_instance(d: &Design, inst: InstId, what: &str) -> Result<(), Diagnostic> {
    if is_block_instance(d, inst) && !crate::hooks::block_resize_allowed() {
        return Err(Diagnostic::new(
            crate::codes::BLOCK_INSTANCE_EDIT,
            format!(
                "the edit plan {what} the block instance `{}`; a block is repaired on its own",
                d.inst_name(inst)
            ),
        ));
    }
    Ok(())
}

/// Whether the master of `inst` is a module that the design marks as a block.
fn is_block_instance(d: &Design, inst: InstId) -> bool {
    let craft_db::MasterRef::Module(m) = *d.insts.master.get(inst.raw()) else {
        return false;
    };
    d.ext::<craft_db::HierRecord>(&craft_db::HIER)
        .is_some_and(|rec| rec.is_block(d.names.get(d.modules.name.get(m.raw()).raw())))
}

/// A marked object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Object {
    /// An instance.
    Inst(InstId),
    /// A net.
    Net(NetId),
}

/// A fix that a marked object blocked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fix {
    /// Another cell of the same function.
    Resize,
    /// A buffer or a buffer tree on a net.
    Buffer,
    /// A buffer for hold.
    HoldBuffer,
    /// The removal of inserted buffers.
    Remove,
    /// The cover of a region of gates by other gates.
    Remap,
    /// Another place for the cell.
    Move,
    /// The exchange of the nets of two input pins of an instance.
    Swap,
    /// The split of a shared tie cell into one cell for each load.
    Split,
}

impl Fix {
    fn text(self) -> &'static str {
        match self {
            Fix::Resize => "resize",
            Fix::Buffer => "buffer",
            Fix::HoldBuffer => "hold buffer",
            Fix::Remove => "buffer removal",
            Fix::Remap => "remap",
            Fix::Move => "move",
            Fix::Swap => "pin swap",
            Fix::Split => "tie split",
        }
    }
}

/// The objects that blocked fixes in one step, with the fixes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Blocked(BTreeMap<Object, BTreeSet<Fix>>);

impl Blocked {
    /// Records that `object` blocked `fix`.
    pub fn add(&mut self, object: Object, fix: Fix) {
        self.0.entry(object).or_default().insert(fix);
    }

    /// Adds what `other` has.
    pub fn merge(&mut self, other: Blocked) {
        for (o, fixes) in other.0 {
            self.0.entry(o).or_default().extend(fixes);
        }
    }

    /// Whether nothing was blocked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The number of objects.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The blocked objects with their fixes, in object order.
    pub fn iter(&self) -> impl Iterator<Item = (Object, &BTreeSet<Fix>)> {
        self.0.iter().map(|(o, f)| (*o, f))
    }

    /// The error (`OPT0092`) of a step that rebuilds a whole structure and cannot leave a marked
    /// object out of it: it names the first object, the count and the fixes. `None` when
    /// nothing is blocked.
    #[must_use]
    pub fn refusal(&self, step: &str, d: &Design, names: &dyn NameLookup) -> Option<Diagnostic> {
        let first = self.diagnostics(step, d, names).into_iter().next()?;
        Some(Diagnostic::new(
            DONT_TOUCH_REBUILD,
            format!(
                "`{step}` cannot go on: it has to change {} dont_touch objects; first: {}",
                self.len(),
                first.message
            ),
        ))
    }

    /// One note (`OPT0090`) per object, in object order, for the step `step`. It names the
    /// object by its name and its module and says which fixes it blocked.
    #[must_use]
    pub fn diagnostics(&self, step: &str, d: &Design, names: &dyn NameLookup) -> Vec<Diagnostic> {
        self.0
            .iter()
            .map(|(o, fixes)| {
                let fixes: Vec<&str> = fixes.iter().map(|f| f.text()).collect();
                let (kind, module, name) = match *o {
                    Object::Inst(i) => (
                        "instance",
                        names.name(*d.modules.name.get(d.insts.parent.get(i.raw()).raw())),
                        d.inst_name(i),
                    ),
                    Object::Net(n) => (
                        "net",
                        names.name(*d.modules.name.get(d.nets.parent.get(n.raw()).raw())),
                        d.net_name(n),
                    ),
                };
                Diagnostic::new(
                    DONT_TOUCH_BLOCKED,
                    format!(
                        "`{step}` left {kind} `{name}` of module `{module}` as it is: it is \
                         marked don't-touch (keep or set_dont_touch), so no {} was made",
                        fixes.join(" and no ")
                    ),
                )
            })
            .collect()
    }
}

/// The first marked object a resize changes: its instance.
#[must_use]
pub fn resize_hit(dt: &DontTouch, r: &ResizePlan) -> Option<Object> {
    dt.inst(r.inst).then_some(Object::Inst(r.inst))
}

/// The marked nets a buffer plan changes: the net it was made for and the nets the pins that
/// move leave, in object order. The nets and instances the
/// plan makes are new and never marked.
#[must_use]
pub fn plan_hits(d: &Design, dt: &DontTouch, plan: &BufferPlan) -> Vec<Object> {
    let mut hits: BTreeSet<Object> = BTreeSet::new();
    if let Some(n) = plan.net
        && dt.net(n)
    {
        hits.insert(Object::Net(n));
    }
    for m in &plan.moves {
        if let Some(n) = *d.pins.net.get(m.pin.raw())
            && dt.net(n)
        {
            hits.insert(Object::Net(n));
        }
    }
    for m in &plan.port_moves {
        if let Some(n) = d.ports.net_of(m.port)
            && dt.net(n)
        {
            hits.insert(Object::Net(n));
        }
    }
    hits.into_iter().collect()
}

/// Filters plans before an edit: what touches a marked object is left out and recorded.
pub struct Guard<'a> {
    design: &'a Design,
    dont_touch: &'a DontTouch,
    blocked: Blocked,
}

impl<'a> Guard<'a> {
    /// A guard for edits of `design`.
    #[must_use]
    pub fn new(design: &'a Design, dont_touch: &'a DontTouch) -> Guard<'a> {
        Guard {
            design,
            dont_touch,
            blocked: Blocked::default(),
        }
    }

    /// The buffer plans that touch no marked object, in the order given; the others are
    /// recorded as blocked `fix`.
    pub fn plans(&mut self, plans: &[BufferPlan], fix: Fix) -> Vec<BufferPlan> {
        if self.dont_touch.is_empty() {
            return plans.to_vec();
        }
        let mut out = Vec::with_capacity(plans.len());
        for p in plans {
            let hits = plan_hits(self.design, self.dont_touch, p);
            if hits.is_empty() {
                out.push(p.clone());
            }
            for h in hits {
                self.blocked.add(h, fix);
            }
        }
        out
    }

    /// The resizes of unmarked instances, in the order given; the others are recorded as
    /// blocked.
    pub fn resizes(&mut self, resizes: &[ResizePlan]) -> Vec<ResizePlan> {
        let mut out = Vec::with_capacity(resizes.len());
        for r in resizes {
            match resize_hit(self.dont_touch, r) {
                None => out.push(*r),
                Some(h) => self.blocked.add(h, Fix::Resize),
            }
        }
        out
    }

    /// Whether `inst` may change; a marked one is recorded as blocking `fix`.
    pub fn inst_free(&mut self, inst: InstId, fix: Fix) -> bool {
        let hit = self.dont_touch.inst(inst);
        if hit {
            self.blocked.add(Object::Inst(inst), fix);
        }
        !hit
    }

    /// Whether `net` may change; a marked one is recorded as blocking `fix`.
    pub fn net_free(&mut self, net: NetId, fix: Fix) -> bool {
        let hit = self.dont_touch.net(net);
        if hit {
            self.blocked.add(Object::Net(net), fix);
        }
        !hit
    }

    /// What the guard has blocked so far.
    #[must_use]
    pub fn blocked(&self) -> &Blocked {
        &self.blocked
    }

    /// Takes what the guard has blocked.
    #[must_use]
    pub fn finish(self) -> Blocked {
        self.blocked
    }
}

/// Takes the gates out of `st` that `dont_touch` marks, or that have a pin on a marked net: a
/// region never holds them, so a marked net stays a leaf net and nothing replaces a marked
/// instance. Returns the objects that stopped the remap. One pass over the pins of the
/// design, once per command, and only when a net is marked.
pub fn exclude_marked(st: &mut EngineState, d: &Design, dt: &DontTouch) -> Blocked {
    let mut blocked = Blocked::default();
    if dt.is_empty() {
        return blocked;
    }
    let mut hit: BTreeSet<InstId> = BTreeSet::new();
    if dt.nets().next().is_some() {
        for p in 0..d.pins.len() {
            if let Some(n) = *d.pins.net.get(p)
                && dt.net(n)
            {
                let inst = *d.pins.inst.get(p);
                if st.is_gate(inst) {
                    hit.insert(inst);
                    blocked.add(Object::Net(n), Fix::Remap);
                }
            }
        }
    }
    for i in dt.insts() {
        if st.is_gate(i) {
            hit.insert(i);
            blocked.add(Object::Inst(i), Fix::Remap);
        }
    }
    let hit: Vec<InstId> = hit.into_iter().collect();
    st.exclude(d, &hit);
    blocked
}
