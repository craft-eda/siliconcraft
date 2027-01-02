//! `remove`: the shapes of strategies, found by their record in the `pdn` extension.
//!
//! A recorded segment matches a live special segment of the same net, layer, ends and width;
//! a recorded via a live special via of the same net, origin and definition name. Vias of other
//! strategies that land on a removed strategy's shapes go too. A via that several strategies
//! record (a stack that shares a via with another) stays while a kept strategy records it and
//! does not land on a removed shape. Via definitions that no via uses afterwards are deleted
//! when a removed via used them.

use std::collections::{BTreeSet, HashMap, VecDeque};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{NetId, SegId, ViaDefId, ViaId};
use craft_core::names::NameLookup;
use craft_db::{RouteKind, Snapshot, ViaRef};

use super::data::{PatternKind, PdnData, ViaRec};
use super::supply::top_net;
use crate::codes;

/// The use of the shapes of a strategy, for removal by use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeUse {
    /// Rails.
    FollowPin,
    /// Straps.
    Stripe,
    /// The sides of the core ring.
    Ring,
    /// The straps from the ring to the core supply pads.
    IoWire,
}

/// What [`remove`] removes.
#[derive(Debug)]
pub struct RemovePlan {
    /// Segments to delete.
    pub segs: Vec<SegId>,
    /// Vias to delete.
    pub vias: Vec<ViaId>,
    /// Via definitions to delete after the vias.
    pub defs: Vec<ViaDefId>,
    /// The new value of the `pdn` extension.
    pub data: PdnData,
    /// The strategies removed, in plan order.
    pub removed: Vec<String>,
    /// The note `FLP0031` when some recorded shapes were not in the design.
    pub note: Option<Diagnostic>,
}

/// A via by net, origin and definition name.
type ViaKey = (u32, Point, String);

fn err(msg: String) -> Diagnostic {
    Diagnostic::new(codes::STRATEGY, msg)
}

/// Plans the removal of the strategies `names`, or of the built strategies of use `by_use`, or
/// of every built strategy when both are empty. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010`, `FLP0023` without a plan, `FLP0025` for a strategy that is unknown
/// or not built, or when nothing is built.
#[allow(clippy::too_many_lines, reason = "segments, vias and definitions")]
pub fn remove(
    snap: &Snapshot,
    names: &[String],
    by_use: Option<ShapeUse>,
) -> Result<RemovePlan, Diagnostic> {
    let (d, _, top) = super::context(snap)?;
    let mut data = super::data_of(d)
        .filter(|x| !x.strategies.is_empty())
        .cloned()
        .ok_or_else(|| Diagnostic::new(codes::NO_PLAN, "the design has no power grid plan"))?;
    let mut sel: BTreeSet<usize> = BTreeSet::new();
    for n in names {
        let i = data
            .strategy(n)
            .ok_or_else(|| err(format!("the plan has no strategy `{n}`")))?;
        if data.built[i].is_none() {
            return Err(err(format!("strategy `{n}` is not built")));
        }
        sel.insert(i);
    }
    if names.is_empty() {
        for (i, s) in data.strategies.iter().enumerate() {
            if data.built[i].is_none() {
                continue;
            }
            let use_ = match data.pattern_of(s).map(|p| &p.kind) {
                Some(PatternKind::Rails { .. }) => ShapeUse::FollowPin,
                Some(PatternKind::Ring { .. }) => ShapeUse::Ring,
                Some(PatternKind::PadStraps { .. }) => ShapeUse::IoWire,
                _ => ShapeUse::Stripe,
            };
            if by_use.is_none_or(|u| u == use_) {
                sel.insert(i);
            }
        }
    }
    if sel.is_empty() {
        return Err(err("no built strategy matches; nothing to remove".into()));
    }

    // Live special rows by key.
    let mut segs: HashMap<(u32, u32, Point, Point, i32), VecDeque<SegId>> = HashMap::new();
    for i in 0..d.segs.len() {
        if *d.segs.alive.get(i) && *d.segs.kind.get(i) == RouteKind::Special {
            let s = d.segs.row(SegId::new(i));
            segs.entry((s.net.raw(), s.layer.raw(), s.a, s.b, s.width))
                .or_default()
                .push_back(SegId::new(i));
        }
    }
    let mut vias: HashMap<(u32, Point, String), VecDeque<ViaId>> = HashMap::new();
    let mut live_uses: HashMap<ViaDefId, u64> = HashMap::new();
    for i in 0..d.vias.len() {
        if !*d.vias.alive.get(i) {
            continue;
        }
        let v = d.vias.row(ViaId::new(i));
        let ViaRef::Design(def) = v.via else { continue };
        *live_uses.entry(def).or_default() += 1;
        if v.kind != RouteKind::Special {
            continue;
        }
        let name = d.name(*d.via_defs.name.get(def.raw())).to_owned();
        vias.entry((v.net.raw(), v.at, name))
            .or_default()
            .push_back(ViaId::new(i));
    }
    let net_ids: Vec<Vec<Option<NetId>>> = data
        .strategies
        .iter()
        .map(|s| s.nets.iter().map(|n| top_net(d, top, n)).collect())
        .collect();
    let net_of =
        |si: usize, k: u32| -> Option<NetId> { net_ids[si].get(k as usize).copied().flatten() };

    // A via record names a via by net, origin and definition name. Several strategies record
    // the same via when their stacks share it, so a via goes only when no kept record needs
    // it: a record of a removed strategy, or one that lands on a removed strategy's shape, asks
    // for its removal; any other record keeps it.
    let key = |si: usize, rec: &ViaRec, defs: &[String]| -> Option<ViaKey> {
        let n = net_of(si, rec.net)?;
        Some((n.raw(), rec.at, defs.get(rec.def as usize)?.clone()))
    };
    let mut plan_segs = Vec::new();
    let mut plan_vias = Vec::new();
    let mut stale = 0u64;
    let mut gone: BTreeSet<ViaKey> = BTreeSet::new();
    let mut keep: BTreeSet<ViaKey> = BTreeSet::new();
    for (si, b) in data.built.iter().enumerate() {
        let Some(b) = b else { continue };
        let removed = sel.contains(&si);
        for r in &b.vias {
            let lands = r.other.is_some_and(|o| sel.contains(&(o as usize)));
            match key(si, r, &b.via_defs) {
                Some(k) if removed || lands => {
                    gone.insert(k);
                }
                Some(k) => {
                    keep.insert(k);
                }
                None if removed || lands => stale += 1,
                None => {}
            }
        }
        if !removed {
            continue;
        }
        for r in &b.segs {
            let found = net_of(si, r.net).and_then(|n| {
                segs.get_mut(&(n.raw(), r.layer, r.a, r.b, r.width))
                    .and_then(VecDeque::pop_front)
            });
            match found {
                Some(s) => plan_segs.push(s),
                None => stale += 1,
            }
        }
    }
    let delete: BTreeSet<ViaKey> = gone.difference(&keep).cloned().collect();
    for k in &delete {
        match vias.get_mut(k).and_then(VecDeque::pop_front) {
            Some(v) => plan_vias.push(v),
            None => stale += 1,
        }
    }
    // The kept strategies forget the vias that go, and clear `other` links to removed
    // strategies on kept via records that another kept strategy still keeps alive.
    for (oi, b) in data.built.iter_mut().enumerate() {
        if sel.contains(&oi) {
            continue;
        }
        let Some(b) = b.as_mut() else { continue };
        let defs = b.via_defs.clone();
        b.vias.retain_mut(|r| {
            if key(oi, r, &defs).is_some_and(|k| delete.contains(&k)) {
                return false;
            }
            if r.other.is_some_and(|o| sel.contains(&(o as usize))) {
                r.other = None;
            }
            true
        });
    }
    plan_segs.sort_unstable();
    plan_vias.sort_unstable();
    let mut freed: BTreeSet<ViaDefId> = BTreeSet::new();
    for &v in &plan_vias {
        if let ViaRef::Design(def) = *d.vias.via.get(v.raw()) {
            if let Some(n) = live_uses.get_mut(&def) {
                *n -= 1;
            }
            freed.insert(def);
        }
    }
    let defs: Vec<ViaDefId> = freed
        .into_iter()
        .filter(|def| live_uses.get(def).copied().unwrap_or(0) == 0)
        .collect();
    let removed = sel
        .iter()
        .map(|&i| data.strategies[i].name.clone())
        .collect();
    for &i in &sel {
        data.built[i] = None;
    }
    let note = (stale > 0).then(|| {
        Diagnostic::new(
            codes::STALE,
            format!("{stale} recorded shapes of the removed strategies were not in the design"),
        )
    });
    Ok(RemovePlan {
        segs: plan_segs,
        vias: plan_vias,
        defs,
        data,
        removed,
        note,
    })
}
