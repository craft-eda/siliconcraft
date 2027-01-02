//! The reads of the instance, net, pin and port tables that the plan needs: the next free names
//! of the modules, the names of the top module that clash with a port, the top ports, and the
//! input ports that nothing reads.
//!
//! The tables are flat (no index by module), so each read goes over a table once. It runs in
//! parallel over row chunks of [`CHUNK`] rows (equal cost, so equal chunks balance): each chunk
//! builds a small result (a maximum per touched module, a set of names, a set of nets of the
//! top ports) and the chunks join in row order, so the result is the same at any thread count.
//! Memory: threads times one chunk result, plus the joined result. No serial part grows with the
//! design; what is left serial is the join of the chunk results, which is as small as the
//! touched modules or the top-module names.

use std::collections::HashSet;
use std::ops::Range;

use craft_api::diag::Diagnostic;
use craft_core::id::{ModuleId, NetId, PortId};
use craft_core::names::NameLookup;
use craft_db::{Design, PortDir};

use crate::codes::INTERNAL;

/// Rows of a table that one task reads.
pub(super) const CHUNK: u32 = 1 << 15;

/// The row ranges of a table of `len` rows, `size` rows each.
fn chunks(len: u32, size: u32) -> Vec<Range<u32>> {
    let size = size.max(1);
    (0..len.div_ceil(size))
        .map(|c| c * size..(c * size).saturating_add(size).min(len))
        .collect()
}

/// `f` on every chunk of a table of `len` rows, in parallel, in row order.
fn par<R: Send>(len: u32, size: u32, f: impl Fn(Range<u32>) -> R + Sync) -> Vec<R> {
    let cs = chunks(len, size);
    craft_kernel::map_range(cs.len(), |i| f(cs[i].clone()))
}

/// The next free names of the touched modules.
#[derive(Clone, Debug)]
pub(super) struct Namer(craft_db::Names);

impl Default for Namer {
    fn default() -> Namer {
        Namer(craft_db::Names::none())
    }
}

impl Namer {
    /// Scans `d` for the names of the modules in `touched`.
    pub(super) fn scan(d: &Design, touched: &[ModuleId], size: u32) -> Namer {
        let mut all = craft_db::Names::new(touched);
        let parts = par(
            d.insts.len().max(d.nets.len()).max(d.ports.len()),
            size,
            |r| {
                let mut n = craft_db::Names::new(touched);
                n.scan_insts(d, r.clone());
                n.scan_nets(d, r.clone());
                n.scan_ports(d, r);
                n
            },
        );
        for p in &parts {
            all.merge(p);
        }
        Namer(all)
    }

    fn err(e: craft_db::NotScanned) -> Diagnostic {
        Diagnostic::new(INTERNAL, e.to_string())
    }

    /// The next cell name `g<k>` of module `m`.
    pub(super) fn inst(&mut self, m: ModuleId) -> Result<String, Diagnostic> {
        self.0.inst(m).map_err(Self::err)
    }

    /// The next net (and port) name `sc_hfn<k>` of module `m`.
    pub(super) fn net(&mut self, m: ModuleId) -> Result<String, Diagnostic> {
        self.0.net(m).map_err(Self::err)
    }
}

/// The ports of the top module, one per bit: the name (`name` for a scalar port, `name[bit]` for
/// a bit of a vector port), the port and its direction, in row order.
pub(super) fn top_ports(d: &Design, top: ModuleId, size: u32) -> Vec<(String, PortId, PortDir)> {
    par(d.ports.len(), size, |r| {
        r.filter(|&p| *d.ports.module.get(p) == top && d.ports.is_alive(PortId::new(p)))
            .map(|p| {
                let (n, _) = d.port_names(p);
                (n, PortId::new(p), *d.ports.dir.get(p))
            })
            .collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect()
}

/// The names of the top module (cells, nets, ports) that start with one of `prefixes`.
pub(super) fn names_with(
    d: &Design,
    top: ModuleId,
    prefixes: &[String],
    size: u32,
) -> HashSet<String> {
    let want = |name: &str| prefixes.iter().any(|p| name.starts_with(p.as_str()));
    let sets = par(
        d.insts.len().max(d.nets.len()).max(d.ports.len()),
        size,
        |r| {
            let mut out = HashSet::new();
            let mut see = |name: &str| {
                if want(name) {
                    out.insert(name.to_owned());
                }
            };
            for i in r.start..r.end.min(d.insts.len()) {
                if *d.insts.alive.get(i) && *d.insts.parent.get(i) == top {
                    see(&d.inst_name(i));
                }
            }
            for n in r.start..r.end.min(d.nets.len()) {
                if d.nets.is_alive(NetId::new(n)) && *d.nets.parent.get(n) == top {
                    see(&d.net_name(n));
                }
            }
            for p in r.start..r.end.min(d.ports.len()) {
                if *d.ports.alive.get(p) && *d.ports.module.get(p) == top {
                    see(d.name(*d.ports.name.get(p)));
                }
            }
            out
        },
    );
    sets.into_iter().flatten().collect()
}

/// Whether each port in `ports` is an input that nothing reads: its net has no pin and no other
/// port on it.
pub(super) fn unread(d: &Design, ports: &[PortId], size: u32) -> Vec<bool> {
    let nets: Vec<Option<NetId>> = ports.iter().map(|&p| d.ports.net_of(p)).collect();
    let set: HashSet<NetId> = nets.iter().flatten().copied().collect();
    let mut read: HashSet<NetId> = HashSet::new();
    if !set.is_empty() {
        let sets = par(d.pins.len().max(d.ports.len()), size, |r| {
            let mut out = HashSet::new();
            for i in r.start..r.end.min(d.pins.len()) {
                if *d.pins.alive.get(i)
                    && let Some(n) = *d.pins.net.get(i)
                    && set.contains(&n)
                    && d.insts.is_alive(*d.pins.inst.get(i))
                {
                    out.insert(n);
                }
            }
            for i in r.start..r.end.min(d.ports.len()) {
                if *d.ports.alive.get(i)
                    && let Some(n) = d.ports.net_of(PortId::new(i))
                    && set.contains(&n)
                    && !ports.contains(&PortId::new(i))
                {
                    out.insert(n);
                }
            }
            out
        });
        read.extend(sets.into_iter().flatten());
    }
    nets.iter()
        .map(|n| n.is_none_or(|n| !read.contains(&n)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_db::Db;

    #[test]
    fn chunks_cover_the_table_once() {
        assert_eq!(chunks(0, 4), Vec::<Range<u32>>::new());
        assert_eq!(chunks(10, 4), vec![0..4, 4..8, 8..10]);
        assert_eq!(chunks(8, 4), vec![0..4, 4..8]);
        assert_eq!(chunks(3, 0), vec![0..1, 1..2, 2..3]);
    }

    /// A top and a sub module, nets `sc_hfn<k>` and ports spread over many rows.
    #[allow(clippy::many_single_char_names, reason = "a small fixture")]
    fn design() -> (Db, ModuleId, ModuleId) {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        t.set_top(Some(top)).unwrap();
        let mut first = None;
        for (m, base) in [(top, 0), (sub, 100)] {
            for k in 0..9 {
                let n = t
                    .add_net(craft_db::ROOT_SCOPE, &format!("sc_hfn{}", base + k), m)
                    .unwrap();
                let p = t
                    .add_port(m, &format!("p{k}"), None, PortDir::Input)
                    .unwrap();
                if base == 0 && k == 0 {
                    first = Some(n);
                }
                if k != 4 {
                    t.connect_port(p, Some(n)).unwrap();
                }
            }
        }
        let (a, b) = (
            t.add_net(craft_db::ROOT_SCOPE, "g40", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "x", top).unwrap(),
        );
        let q = t.add_port(top, "q", None, PortDir::Output).unwrap();
        t.connect_port(q, Some(a)).unwrap();
        let _ = b;
        // A second port on the net of `p0`: `p0` is read.
        let r = t.add_port(top, "r", None, PortDir::Output).unwrap();
        t.connect_port(r, first).unwrap();
        let _ = t.commit("d");
        (db, top, sub)
    }

    #[test]
    fn chunked_reads_equal_one_chunk() {
        let (db, top, sub) = design();
        let d = db.snapshot().design;
        let mut whole = Namer::scan(&d, &[top, sub], 1 << 20);
        let mut small = Namer::scan(&d, &[sub, top], 2);
        assert_eq!(whole.net(top).unwrap(), "sc_hfn9");
        assert_eq!(small.net(top).unwrap(), "sc_hfn9");
        assert_eq!(whole.net(sub).unwrap(), "sc_hfn109");
        assert_eq!(small.net(sub).unwrap(), "sc_hfn109");
        assert_eq!(small.inst(top).unwrap(), "g41");
        let p = |s| top_ports(&d, top, s);
        assert_eq!(p(1), p(1 << 20));
        assert_eq!(p(1).len(), 11);
        let pre = ["sc_hfn1".to_owned(), "q".to_owned()];
        let w = names_with(&d, top, &pre, 1 << 20);
        assert_eq!(names_with(&d, top, &pre, 3), w);
        assert!(w.contains("sc_hfn1") && w.contains("q") && !w.contains("sc_hfn101"));
        let ports: Vec<PortId> = p(1)
            .iter()
            .filter(|x| x.2 == PortDir::Input)
            .map(|x| x.1)
            .collect();
        let u = unread(&d, &ports, 1 << 20);
        assert_eq!(unread(&d, &ports, 2), u);
        // `p0` shares its net with `r`; `p4` has no net; the others are alone on theirs.
        assert_eq!(u.len(), 9);
        assert_eq!(u.iter().filter(|&&x| !x).count(), 1);
        assert!(!u[0]);
    }
}
