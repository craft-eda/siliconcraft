//! The flat nets a topology edit splits and joins: the pins of module instances that join the
//! nets on the two sides of a module boundary, and the classes of joined nets found again for
//! the nets an edit touches, as `sc_db::hier::join_nets` finds them for the whole design.
//!
//! [`Boundary`] holds the joins. A pin of a module instance joins the net it is on (outer) with
//! the net of the port of the module with its name and bit (inner); the first live port of a
//! module with a given name and bit, on a net, stands for that name and bit, as in `join_nets`.
//! Ports and the pins of module instances do not change in a kept sync (a change of either
//! builds again, `incr::dirty::classify`), so only the outer nets move: [`Boundary::moved`].
//!
//! Memory: per pin of a module instance that has a port, an entry of a sorted set (outer net
//! and pin, eight bytes and the overhead of the tree) and two sorted pairs (the pin and its
//! port, the port and its pin, eight bytes each), so about 30 bytes; eight bytes per such port
//! on a net (its net and the port). Time to make: one pass over the ports and one over the
//! pins, once per source, on the first edit that touches the flat nets (charged to the job of
//! that sync).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sc_core::id::{NetId, PinId, PortId};
use sc_db::{Design, MasterRef};

const NONE: u32 = u32::MAX;

/// The joins across the module boundaries of a design. See the module comment.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Boundary {
    /// `(outer net, pin)` of every joining pin on a net, ascending.
    outer: BTreeSet<(u32, u32)>,
    /// `(pin, port)` of every joining pin, ascending by pin.
    pin_port: Vec<(u32, u32)>,
    /// `(port, pin)` of every joining pin, ascending by port.
    port_pins: Vec<(u32, u32)>,
    /// `(inner net, port)` of every port that stands for a name and bit, ascending.
    inner: Vec<(u32, u32)>,
}

impl Boundary {
    /// The joins of `d`, whose modules the source reaches where `prefix` has a path.
    pub(crate) fn new(d: &Design, prefix: &[Option<String>]) -> Self {
        let mut ports: HashMap<(sc_core::id::ModuleId, u32, i32), u32> = HashMap::new();
        for p in 0..d.ports.len() {
            let id = PortId::new(p);
            let module = *d.ports.module.get(p);
            if d.ports.is_alive(id)
                && prefix.get(module.index()).is_some_and(Option::is_some)
                && d.ports.net_of(id).is_some()
            {
                let bit = d.ports.bit_of(id).unwrap_or(i32::MIN);
                ports
                    .entry((module, d.ports.name.get(p).raw(), bit))
                    .or_insert(p);
            }
        }
        let mut b = Boundary::default();
        if ports.is_empty() {
            return b;
        }
        let mut rep: BTreeSet<u32> = BTreeSet::new();
        for p in 0..d.pins.len() {
            let inst = *d.pins.inst.get(p);
            let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
                continue;
            };
            if !*d.pins.alive.get(p)
                || !d.insts.is_alive(inst)
                || prefix.get(sub.index()).is_none_or(Option::is_none)
            {
                continue;
            }
            let bit = d.pins.bit_of(PinId::new(p)).unwrap_or(i32::MIN);
            if let Some(&port) = ports.get(&(sub, d.pins.port.get(p).raw(), bit)) {
                b.pin_port.push((p, port));
                b.port_pins.push((port, p));
                rep.insert(port);
                if let Some(n) = *d.pins.net.get(p) {
                    b.outer.insert((n.raw(), p));
                }
            }
        }
        b.port_pins.sort_unstable();
        for port in rep {
            if let Some(n) = d.ports.net_of(PortId::new(port)) {
                b.inner.push((n.raw(), port));
            }
        }
        b.inner.sort_unstable();
        b
    }

    /// The port that pin `p` joins, if it is a joining pin.
    fn port_of(&self, p: u32) -> Option<u32> {
        self.pin_port
            .binary_search_by_key(&p, |x| x.0)
            .ok()
            .map(|i| self.pin_port[i].1)
    }

    /// The inner net that pin `p` joins in `d`: the net of its port, if it is a joining pin.
    pub(crate) fn inner_of(&self, d: &Design, p: u32) -> Option<u32> {
        let port = self.port_of(p)?;
        d.ports.net_of(PortId::new(port)).map(NetId::raw)
    }

    /// Pin `p` moved from net `from` to net `to` (either may be none).
    pub(crate) fn moved(&mut self, p: u32, from: Option<NetId>, to: Option<NetId>) {
        if self.port_of(p).is_none() {
            return;
        }
        if let Some(n) = from {
            self.outer.remove(&(n.raw(), p));
        }
        if let Some(n) = to {
            self.outer.insert((n.raw(), p));
        }
    }

    /// The nets joined with net `n` in `d` across one boundary, pushed to `out`.
    fn neighbours(&self, d: &Design, n: u32, out: &mut Vec<u32>) {
        for &(_, p) in self.outer.range((n, 0)..=(n, NONE)) {
            if let Some(port) = self.port_of(p)
                && let Some(m) = d.ports.net_of(PortId::new(port))
            {
                out.push(m.raw());
            }
        }
        let lo = self.inner.partition_point(|x| x.0 < n);
        for &(_, port) in self.inner[lo..].iter().take_while(|x| x.0 == n) {
            let lo = self.port_pins.partition_point(|x| x.0 < port);
            for &(_, p) in self.port_pins[lo..].iter().take_while(|x| x.0 == port) {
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
    /// The new flat nets of the classes found again, ascending, with their root net.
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
