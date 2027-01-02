//! The flat nets a topology edit splits and joins: the pins of module instances that join the
//! nets on the two sides of a module boundary, and the classes of joined nets found again for
//! the nets an edit touches, as `craft_db::hier::join_nets` finds them for the whole design.
//!
//! [`Boundary`] holds the joins. A pin of a module instance joins the net it is on (outer) with
//! the net of the port of the module with its name and bit (inner); the first live port of a
//! module with a given name and bit, on a net, stands for that name and bit, as in `join_nets`.
//! A topology edit moves pins onto other nets and adds, takes away and connects ports and pins
//! of module instances (a punch): [`Boundary::apply`] follows the rows the edit names.
//!
//! Memory: a sorted-set entry (about 30 bytes) per live port on a net of a module the source
//! reaches and per live pin of an instance of such a module, and one per joining pin and per
//! standing port. Time to make: one pass over the ports and one over the pins, once per
//! source, on the first edit that touches the flat nets (charged to the job of that sync).
//! Time per edit: the rows it names and the pins of the names and bits its ports touch.

use std::collections::{BTreeMap, BTreeSet};

use craft_core::id::{NetId, PinId, PortId};
use craft_db::{Design, MasterRef};

const NONE: u32 = u32::MAX;

/// The module, the name and the bit that a pin of an instance of the module and a port of it
/// share.
type Key = (u32, u32, i32);

/// The key of port `p` of `d`, when the port is alive, on a net and of a module the source
/// reaches.
fn port_state(d: &Design, prefix: &[Option<String>], p: u32) -> Option<Key> {
    let id = PortId::new(p);
    if p >= d.ports.len() || !d.ports.is_alive(id) || d.ports.net_of(id).is_none() {
        return None;
    }
    let module = *d.ports.module.get(p);
    prefix.get(module.index())?.as_ref()?;
    Some(port_key(d, p))
}

/// The key of pin `p` of `d` and its net, when the pin and its instance are alive and the
/// instance is one of a module the source reaches.
fn pin_state(d: &Design, prefix: &[Option<String>], p: u32) -> Option<(Key, Option<u32>)> {
    if p >= d.pins.len() || !*d.pins.alive.get(p) {
        return None;
    }
    let inst = *d.pins.inst.get(p);
    let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
        return None;
    };
    if !d.insts.is_alive(inst) || prefix.get(sub.index())?.is_none() {
        return None;
    }
    Some((pin_key(d, p)?, d.pins.net.get(p).map(NetId::raw)))
}

/// The key of pin `p` of `d`, which is a pin of a module instance.
fn pin_key(d: &Design, p: u32) -> Option<Key> {
    let MasterRef::Module(sub) = *d.insts.master.get(d.pins.inst.get(p).raw()) else {
        return None;
    };
    let bit = d.pins.bit_of(PinId::new(p)).unwrap_or(i32::MIN);
    Some((sub.raw(), d.pins.port.get(p).raw(), bit))
}

/// The key of port `p` of `d`.
fn port_key(d: &Design, p: u32) -> Key {
    let bit = d.ports.bit_of(PortId::new(p)).unwrap_or(i32::MIN);
    (d.ports.module.get(p).raw(), d.ports.name.get(p).raw(), bit)
}

/// The joins across the module boundaries of a design. See the module comment.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Boundary {
    /// `(key, port)` of every live port on a net, ascending; the first of a key stands for it.
    ports: BTreeSet<(Key, u32)>,
    /// `(key, pin)` of every live pin of an instance of a module.
    pins: BTreeSet<(Key, u32)>,
    /// `(outer net, pin)` of every joining pin (one whose key has a port) on a net.
    outer: BTreeSet<(u32, u32)>,
    /// `(inner net, port)` of every port that stands for its key.
    inner: BTreeSet<(u32, u32)>,
}

impl Boundary {
    /// The joins of `d`, whose modules the source reaches where `prefix` has a path.
    pub(crate) fn new(d: &Design, prefix: &[Option<String>]) -> Self {
        let mut b = Boundary::default();
        for p in 0..d.ports.len() {
            if let Some(k) = port_state(d, prefix, p) {
                b.ports.insert((k, p));
            }
        }
        let mut last: Option<Key> = None;
        for &(k, p) in &b.ports {
            if last != Some(k) {
                last = Some(k);
                if let Some(n) = d.ports.net_of(PortId::new(p)) {
                    b.inner.insert((n.raw(), p));
                }
            }
        }
        for p in 0..d.pins.len() {
            if let Some((k, net)) = pin_state(d, prefix, p) {
                b.pins.insert((k, p));
                if let Some(n) = net
                    && b.rep(k).is_some()
                {
                    b.outer.insert((n, p));
                }
            }
        }
        b
    }

    /// The port that stands for `k`.
    fn rep(&self, k: Key) -> Option<u32> {
        self.ports.range((k, 0)..=(k, NONE)).next().map(|&(_, p)| p)
    }

    /// The inner net that pin `p` joins in `d`: the net of its port, if it is a joining pin.
    pub(crate) fn inner_of(&self, d: &Design, p: u32) -> Option<u32> {
        if p >= d.pins.len() {
            return None;
        }
        let port = self.rep(pin_key(d, p)?)?;
        d.ports.net_of(PortId::new(port)).map(NetId::raw)
    }

    /// The nets of the pins that the ports `ports` join, in `old` and in `new`, and the nets of
    /// the other ports of their names and bits: a port that appears, goes or changes its net
    /// joins or leaves them with its own net, and another port of its key may stand for the
    /// key afterwards.
    pub(crate) fn joined_by(
        &self,
        old: &Design,
        new: &Design,
        prefix: &[Option<String>],
        ports: &[u32],
    ) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for &p in ports {
            for k in [port_state(old, prefix, p), port_state(new, prefix, p)]
                .into_iter()
                .flatten()
            {
                for &(_, q) in self.ports.range((k, 0)..=(k, NONE)) {
                    for d in [old, new] {
                        if q < d.ports.len() {
                            out.extend(d.ports.net_of(PortId::new(q)).map(NetId::raw));
                        }
                    }
                }
                for &(_, q) in self.pins.range((k, 0)..=(k, NONE)) {
                    for d in [old, new] {
                        if q < d.pins.len() {
                            out.extend(d.pins.net.get(q).map(NetId::raw));
                        }
                    }
                }
            }
        }
        out
    }

    /// Follows the rows an edit changed, from design `old` to design `new`: the ports `ports`
    /// and the pins `pins` (rows of either design, in any order). The ports and the pins of
    /// the names and bits the ports touch are taken out as `old` has them and put in as `new`
    /// has them.
    pub(crate) fn apply(
        &mut self,
        old: &Design,
        new: &Design,
        prefix: &[Option<String>],
        ports: &[u32],
        pins: &[u32],
    ) {
        let mut keys: BTreeSet<Key> = BTreeSet::new();
        for &p in ports {
            keys.extend(port_state(old, prefix, p));
            keys.extend(port_state(new, prefix, p));
        }
        let standing = |b: &Boundary, d: &Design, k: Key| {
            b.rep(k)
                .and_then(|p| d.ports.net_of(PortId::new(p)).map(|n| (n.raw(), p)))
        };
        let before: Vec<Option<(u32, u32)>> =
            keys.iter().map(|&k| standing(self, old, k)).collect();
        let mut affected: BTreeSet<u32> = pins.iter().copied().collect();
        for &k in &keys {
            affected.extend(self.pins.range((k, 0)..=(k, NONE)).map(|x| x.1));
        }
        for &p in &affected {
            if let Some((k, net)) = pin_state(old, prefix, p) {
                self.pins.remove(&(k, p));
                if let Some(n) = net {
                    self.outer.remove(&(n, p));
                }
            }
        }
        for &p in ports {
            if let Some(k) = port_state(old, prefix, p) {
                self.ports.remove(&(k, p));
            }
        }
        for &p in ports {
            if let Some(k) = port_state(new, prefix, p) {
                self.ports.insert((k, p));
            }
        }
        for (&k, was) in keys.iter().zip(before) {
            let now = standing(self, new, k);
            if was != now {
                if let Some(w) = was {
                    self.inner.remove(&w);
                }
                self.inner.extend(now);
            }
        }
        for &p in &affected {
            if let Some((k, net)) = pin_state(new, prefix, p) {
                self.pins.insert((k, p));
                if let Some(n) = net
                    && self.rep(k).is_some()
                {
                    self.outer.insert((n, p));
                }
            }
        }
    }

    /// The nets joined with net `n` in `d` across one boundary, pushed to `out`.
    fn neighbours(&self, d: &Design, n: u32, out: &mut Vec<u32>) {
        for &(_, p) in self.outer.range((n, 0)..=(n, NONE)) {
            if let Some(m) = self.inner_of(d, p) {
                out.push(m);
            }
        }
        for &(_, port) in self.inner.range((n, 0)..=(n, NONE)) {
            let k = port_key(d, port);
            for &(_, p) in self.pins.range((k, 0)..=(k, NONE)) {
                if let Some(m) = *d.pins.net.get(p) {
                    out.push(m.raw());
                }
            }
        }
    }

    /// The classes of joined nets of `d` that hold the nets `seeds`, each ascending, in the
    /// order of their lowest net. Seeds past the nets of `d` and dead nets are left out. The
    /// work is the members of the classes and their joining pins.
    pub(crate) fn classes(&self, d: &Design, seeds: &BTreeSet<u32>) -> Vec<Vec<u32>> {
        // A deleted net has no pin and no port, so it joins nothing and has no flat net.
        let live = |n: u32| n < d.nets.len() && d.nets.is_alive(NetId::new(n));
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut out: Vec<Vec<u32>> = Vec::new();
        let mut next = Vec::new();
        for &s in seeds {
            if !live(s) || seen.contains(&s) {
                continue;
            }
            seen.insert(s);
            let mut class = vec![s];
            let mut i = 0;
            while i < class.len() {
                next.clear();
                self.neighbours(d, class[i], &mut next);
                for &m in &next {
                    if live(m) && seen.insert(m) {
                        class.push(m);
                    }
                }
                i += 1;
            }
            class.sort_unstable();
            out.push(class);
        }
        out.sort_unstable_by_key(|c| c[0]);
        out
    }
}

/// How the flat nets changed in a topology edit: see `NetlistSource::patch`.
#[derive(Debug, Default)]
pub(crate) struct NetEdit {
    /// For each old flat net its new index, or `NONE` for a dissolved one; `None` when every
    /// flat net that stays keeps its index.
    pub(crate) map: Option<Vec<u32>>,
    /// The old flat nets whose class changed or went, ascending.
    pub(crate) dissolved: Vec<u32>,
    /// The new flat nets of the classes found again, ascending, with the net that names each.
    pub(crate) created: Vec<(u32, u32)>,
    /// The names of the design nets of the dissolved and the created flat nets, by which a
    /// lookup of nets finds them.
    pub(crate) names: Vec<String>,
    /// The rows the patch read to make the joins (ports and pins), 0 when it had them.
    pub(crate) built: u64,
}

impl NetEdit {
    /// The new index of old flat net `f`, `None` when it was dissolved.
    pub(crate) fn kept(&self, f: u32) -> Option<u32> {
        match &self.map {
            Some(m) => m.get(f as usize).copied().filter(|&x| x != NONE),
            None => self.dissolved.binary_search(&f).is_err().then_some(f),
        }
    }
}

/// Puts the roots `roots` (ascending) in place of the roots of `dissolved` (ascending old
/// indices) in `net_root`, the root of each flat net in order. Returns the map of the old flat
/// nets (`None` when every flat net that stays keeps its index) and the new index of each of
/// `roots`. When the roots are those of the dissolved nets, or the change is at the end of the
/// order, the work is the edit's; otherwise it is one pass over the flat nets.
pub(crate) fn reorder(
    net_root: &mut Vec<u32>,
    dissolved: &[u32],
    roots: &[u32],
) -> (Option<Vec<u32>>, Vec<u32>) {
    let mut gone: Vec<u32> = dissolved.iter().map(|&i| net_root[i as usize]).collect();
    gone.sort_unstable();
    if gone == roots {
        // The same roots: each class takes the index of the class it replaces.
        let at: BTreeMap<u32, u32> = dissolved
            .iter()
            .map(|&i| (net_root[i as usize], i))
            .collect();
        return (None, roots.iter().map(|r| at[r]).collect());
    }
    let k = dissolved.first().map_or(net_root.len(), |&i| i as usize);
    let tail = dissolved
        .iter()
        .enumerate()
        .all(|(j, &i)| i as usize == k + j)
        && k + dissolved.len() == net_root.len();
    if tail && roots.first().is_none_or(|&r| k == 0 || r > net_root[k - 1]) {
        net_root.truncate(k);
        net_root.extend_from_slice(roots);
        let idx = (0..roots.len())
            .map(|j| u32::try_from(k + j).unwrap_or(NONE))
            .collect();
        return (None, idx);
    }
    // A merge of the roots that stay with the new ones.
    let mut map = vec![NONE; net_root.len()];
    let mut out = Vec::with_capacity(net_root.len() - dissolved.len() + roots.len());
    let mut idx = Vec::with_capacity(roots.len());
    let mut d = dissolved.iter().peekable();
    let mut r = roots.iter().peekable();
    for (i, &root) in net_root.iter().enumerate() {
        if d.peek().is_some_and(|&&x| x as usize == i) {
            d.next();
            continue;
        }
        while let Some(&&x) = r.peek()
            && x < root
        {
            idx.push(u32::try_from(out.len()).unwrap_or(NONE));
            out.push(x);
            r.next();
        }
        map[i] = u32::try_from(out.len()).unwrap_or(NONE);
        out.push(root);
    }
    for &x in r {
        idx.push(u32::try_from(out.len()).unwrap_or(NONE));
        out.push(x);
    }
    *net_root = out;
    (Some(map), idx)
}

#[cfg(test)]
mod tests {
    use super::{NONE, reorder};

    fn run(
        roots: &[u32],
        dissolved: &[u32],
        new: &[u32],
    ) -> (Vec<u32>, Option<Vec<u32>>, Vec<u32>) {
        let mut out = roots.to_vec();
        let (map, idx) = reorder(&mut out, dissolved, new);
        (out, map, idx)
    }

    #[test]
    fn the_same_roots_keep_their_indices() {
        assert_eq!(run(&[1, 4, 7], &[1], &[4]), (vec![1, 4, 7], None, vec![1]));
    }

    #[test]
    fn roots_at_the_end_keep_the_other_indices() {
        assert_eq!(
            run(&[1, 4, 7], &[], &[9]),
            (vec![1, 4, 7, 9], None, vec![3])
        );
        assert_eq!(run(&[1, 4, 7, 9], &[3], &[]), (vec![1, 4, 7], None, vec![]));
    }

    #[test]
    fn a_split_in_the_middle_moves_the_later_indices() {
        // Net 4 splits into 4 and 5; net 2 joins into 1.
        let (out, map, idx) = run(&[1, 2, 4, 7], &[0, 1, 2], &[1, 4, 5]);
        assert_eq!(out, vec![1, 4, 5, 7]);
        assert_eq!(map, Some(vec![NONE, NONE, NONE, 3]));
        assert_eq!(idx, vec![0, 1, 2]);
    }
}
