//! The export of an open pair of a sweep dump as a standalone miter (ASCII AIGER) with a report
//! of the shape of its cones (diagnostics only: nothing here changes what a sweep does).
//!
//! The miter has one output, `x XOR y`, over the combined cone of both literals; a pair against
//! the constant (one literal on node 0) has the other literal as its output. The inputs are the
//! leaves of the cone in the order of the dump. The report counts, per side (the cone of `x`,
//! the cone of `y`), the AND nodes, the leaves and the depth, and the AND nodes and leaves both
//! sides share.
//!
//! Shapes counted per side, over the AND nodes of the cone of that side (a node of both cones
//! counts for both): an AND node `r = !p & !q` whose inputs are two complemented AND nodes `p`,
//! `q` is
//! - XOR-shaped when `p` and `q` read the same two nodes `u`, `v` and the polarities of `q` are
//!   those of `p` flipped (`p = u & !v`, `q = !u & v`, or `p = u & v`, `q = !u & !v`): an XOR or
//!   an XNOR of `u` and `v`;
//! - MUX-shaped when `p` and `q` read one node `s` with opposite polarities (`p = s & a`,
//!   `q = !s & b`, in either order) and are not XOR-shaped: `s ? a : b` with `a` and `b` other
//!   literals.
//!
//! Cost per pair: time and memory in proportion to its cone. The pairs run in parallel and the
//! results are in the order of the pairs, at any thread count.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::step::{GNode, Leaf};
use super::sweeplog::Dump;

/// The files of one exported pair.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExportedPair {
    /// The node of the region.
    pub node: u32,
    /// The node it was compared with.
    pub head: u32,
    /// The miter as ASCII AIGER.
    pub aag: String,
    /// The report, one `key: value` per line.
    pub report: String,
}

/// The cone of one literal.
#[derive(Default)]
struct Cone {
    ands: Vec<u32>,
    leaves: Vec<u32>,
}

fn cone_of(nodes: &[GNode], root: u32, mark: &mut BTreeSet<u32>) -> Cone {
    let mut c = Cone::default();
    let mut stack = vec![root >> 1];
    while let Some(n) = stack.pop() {
        if !mark.insert(n) {
            continue;
        }
        match nodes.get(n as usize) {
            Some(GNode::And(a, b)) => {
                c.ands.push(n);
                stack.push(a >> 1);
                stack.push(b >> 1);
            }
            Some(GNode::Leaf(_)) => c.leaves.push(n),
            _ => {}
        }
    }
    c.ands.sort_unstable();
    c.leaves.sort_unstable();
    c
}

/// Whether the AND node `r` is XOR-shaped (`.0`) or MUX-shaped (`.1`).
#[allow(clippy::many_single_char_names)]
fn shape(nodes: &[GNode], r: u32) -> (bool, bool) {
    let Some(GNode::And(a, b)) = nodes.get(r as usize) else {
        return (false, false);
    };
    if a & 1 == 0 || b & 1 == 0 {
        return (false, false);
    }
    let (Some(GNode::And(p0, p1)), Some(GNode::And(q0, q1))) =
        (nodes.get((a >> 1) as usize), nodes.get((b >> 1) as usize))
    else {
        return (false, false);
    };
    let mut p = [*p0, *p1];
    let mut q = [*q0, *q1];
    p.sort_unstable_by_key(|l| l >> 1);
    q.sort_unstable_by_key(|l| l >> 1);
    if p[0] >> 1 == q[0] >> 1 && p[1] >> 1 == q[1] >> 1 && p[0] >> 1 != p[1] >> 1 {
        if (p[0] ^ q[0]) & 1 == 1 && (p[1] ^ q[1]) & 1 == 1 {
            return (true, false);
        }
        return (false, false);
    }
    // A shared select node with opposite polarities.
    for x in p {
        for y in q {
            if x ^ y == 1 {
                return (false, true);
            }
        }
    }
    (false, false)
}

fn depths(nodes: &[GNode], ands: &[u32], depth: &mut BTreeMap<u32, u32>) {
    for &n in ands {
        if let Some(GNode::And(a, b)) = nodes.get(n as usize) {
            let da = depth.get(&(a >> 1)).copied().unwrap_or(0);
            let db = depth.get(&(b >> 1)).copied().unwrap_or(0);
            depth.insert(n, 1 + da.max(db));
        }
    }
}

/// The report of the pair `(x, y)` with the cones `cones` and the ANDs `ands` of both; `my` holds
/// the nodes of the second cone.
#[allow(clippy::many_single_char_names)]
fn pair_report(
    nodes: &[GNode],
    ands: &[u32],
    (cx, cy): (&Cone, &Cone),
    my: &BTreeSet<u32>,
    (x, y): (u32, u32),
) -> String {
    let mut depth = BTreeMap::new();
    depths(nodes, ands, &mut depth);
    let d = |l: u32| depth.get(&(l >> 1)).copied().unwrap_or(0);
    let shared_ands = cx.ands.iter().filter(|n| my.contains(n)).count();
    let shared_leaves = cx.leaves.iter().filter(|n| my.contains(n)).count();
    let count = |c: &Cone| {
        c.ands.iter().fold((0, 0), |(xo, mx), &n| {
            let (a, b) = shape(nodes, n);
            (xo + usize::from(a), mx + usize::from(b))
        })
    };
    let (xx, mxx) = count(cx);
    let (xy, mxy) = count(cy);
    let mut report = String::new();
    for (k, v) in [
        ("ands_x", cx.ands.len()),
        ("ands_y", cy.ands.len()),
        ("ands_shared", shared_ands),
        ("leaves_x", cx.leaves.len()),
        ("leaves_y", cy.leaves.len()),
        ("leaves_shared", shared_leaves),
        ("depth_x", d(x) as usize),
        ("depth_y", d(y) as usize),
        ("xor_x", xx),
        ("xor_y", xy),
        ("mux_x", mxx),
        ("mux_y", mxy),
    ] {
        let _ = writeln!(report, "{k}: {v}");
    }
    report
}

/// The miter and the report of the pair `x`, `y`.
#[allow(clippy::many_single_char_names)]
fn export_one(dump: &Dump, node: u32, head: u32, x: u32, y: u32) -> ExportedPair {
    let nodes = &dump.nodes;
    let mut mx = BTreeSet::new();
    let mut my = BTreeSet::new();
    let cx = cone_of(nodes, x, &mut mx);
    let cy = cone_of(nodes, y, &mut my);
    let mut ands: Vec<u32> = cx.ands.iter().chain(&cy.ands).copied().collect();
    ands.sort_unstable();
    ands.dedup();
    let mut leaves: Vec<u32> = cx.leaves.iter().chain(&cy.leaves).copied().collect();
    leaves.sort_unstable();
    leaves.dedup();
    // Local variables: the inputs from 1, then the ANDs (in node order, which is topological).
    let mut var: BTreeMap<u32, u32> = BTreeMap::new();
    for (i, &l) in leaves.iter().enumerate() {
        var.insert(l, u32::try_from(i + 1).unwrap_or(u32::MAX));
    }
    let base = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
    for (i, &n) in ands.iter().enumerate() {
        var.insert(n, base + u32::try_from(i + 1).unwrap_or(u32::MAX));
    }
    // A literal of the dump as a literal of the miter (node 0 is the constant).
    let lit = |g: u32| -> u32 { var.get(&(g >> 1)).map_or(0, |v| v << 1) | (g & 1) };
    let mut body = String::new();
    for &n in &ands {
        if let Some(GNode::And(a, b)) = nodes.get(n as usize) {
            let (a, b) = (lit(*a), lit(*b));
            let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
            let _ = writeln!(body, "{} {hi} {lo}", var[&n] << 1);
        }
    }
    let mut max = base + u32::try_from(ands.len()).unwrap_or(u32::MAX);
    let (lx, ly) = (lit(x), lit(y));
    let mut extra = 0u32;
    let out = if x >> 1 == 0 || y >> 1 == 0 {
        // A pair against a constant: the output is the other literal, flipped by the constant.
        if x >> 1 == 0 {
            ly ^ (lx & 1)
        } else {
            lx ^ (ly & 1)
        }
    } else {
        // a = x & !y, b = !x & y, c = !a & !b, output = !c.
        let (a, b, c) = ((max + 1) << 1, (max + 2) << 1, (max + 3) << 1);
        for (l, r0, r1) in [(a, lx, ly ^ 1), (b, lx ^ 1, ly), (c, a ^ 1, b ^ 1)] {
            let (hi, lo) = if r0 >= r1 { (r0, r1) } else { (r1, r0) };
            let _ = writeln!(body, "{l} {hi} {lo}");
        }
        extra = 3;
        max += 3;
        c ^ 1
    };
    let mut aag = format!(
        "aag {max} {} 0 1 {}\n",
        leaves.len(),
        ands.len() + extra as usize
    );
    for i in 1..=leaves.len() {
        let _ = writeln!(aag, "{}", i * 2);
    }
    let _ = writeln!(aag, "{out}");
    aag.push_str(&body);
    for (i, &l) in leaves.iter().enumerate() {
        let name = match nodes.get(l as usize) {
            Some(GNode::Leaf(Leaf::Latch(k))) => format!("latch{k}"),
            Some(GNode::Leaf(Leaf::In0(k))) => format!("in0_{k}"),
            Some(GNode::Leaf(Leaf::In1(k))) => format!("in1_{k}"),
            _ => String::from("unknown"),
        };
        let _ = writeln!(aag, "i{i} n{l}_{name}");
    }
    let _ = writeln!(aag, "o0 {node}_{head}");
    aag.push_str("c\nsweep pair miter\n");

    let report = pair_report(nodes, &ands, (&cx, &cy), &my, (x, y));
    ExportedPair {
        node,
        head,
        aag,
        report,
    }
}

/// Exports each pair `(node, head)` of `wanted` that `dump` holds (the first one of the dump
/// with that node and head), in the order of `wanted`; `None` for one it does not hold.
#[must_use]
pub fn export_pairs(dump: &Dump, wanted: &[(u32, u32)]) -> Vec<Option<ExportedPair>> {
    let done = sc_kernel::try_map_costed(
        wanted,
        |_| 1,
        |_, &(node, head)| {
            Ok(dump
                .pairs
                .iter()
                .find(|p| p.node == node && p.head == head)
                .map(|p| export_one(dump, node, head, p.x, p.y)))
        },
    );
    done.unwrap_or_default()
}

/// The leaves of the combined cone of one open pair.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PairLeaves {
    /// The node of the region.
    pub node: u32,
    /// The node it was compared with.
    pub head: u32,
    /// The latch indices read by the cones, ascending.
    pub latches: Vec<u32>,
    /// The leaves that are inputs (frame 0 and frame 1).
    pub inputs: usize,
}

impl PairLeaves {
    /// The TSV line: `node head leaves inputs latches`, the latches as ascending runs `a-b` or `a`,
    /// comma separated.
    #[must_use]
    pub fn tsv_line(&self) -> String {
        let mut runs = String::new();
        let mut i = 0;
        while i < self.latches.len() {
            let mut j = i;
            while j + 1 < self.latches.len() && self.latches[j + 1] == self.latches[j] + 1 {
                j += 1;
            }
            if !runs.is_empty() {
                runs.push(',');
            }
            let _ = if j > i {
                write!(runs, "{}-{}", self.latches[i], self.latches[j])
            } else {
                write!(runs, "{}", self.latches[i])
            };
            i = j + 1;
        }
        format!(
            "{}\t{}\t{}\t{}\t{}\n",
            self.node,
            self.head,
            self.latches.len() + self.inputs,
            self.inputs,
            runs
        )
    }
}

/// The header of [`PairLeaves::tsv_line`] rows.
pub const LEAVES_HEADER: &str = "node\thead\tleaves\tinputs\tlatches\n";

/// The leaves of the cones of every open pair of the dump, in the order of the pairs. Each pair
/// costs time and memory in proportion to its cone; the pairs run in parallel.
#[must_use]
pub fn pair_leaves(dump: &Dump) -> Vec<PairLeaves> {
    sc_kernel::try_map_costed(
        &dump.pairs,
        |_| 1,
        |_, p| {
            let mut m = BTreeSet::new();
            let cx = cone_of(&dump.nodes, p.x, &mut m);
            let cy = cone_of(&dump.nodes, p.y, &mut m);
            let mut latches = Vec::new();
            let mut inputs = 0;
            for &l in cx.leaves.iter().chain(&cy.leaves) {
                match dump.nodes.get(l as usize) {
                    Some(GNode::Leaf(Leaf::Latch(k))) => latches.push(*k),
                    _ => inputs += 1,
                }
            }
            latches.sort_unstable();
            latches.dedup();
            Ok(PairLeaves {
                node: p.node,
                head: p.head,
                latches,
                inputs,
            })
        },
    )
    .unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::induct::{ExhaustedPair, SweepEnd, parse_dump, write_dump};

    /// A dump of an XOR of two inputs against a mux, with a constant pair.
    fn dump() -> Dump {
        // 1, 2, 3 inputs; 4 = 1 & !2, 5 = !1 & 2, 6 = !4 & !5 (xnor... : !(a|b) = xnor).
        let nodes = vec![
            GNode::Zero,
            GNode::Leaf(Leaf::In0(0)),
            GNode::Leaf(Leaf::In0(1)),
            GNode::Leaf(Leaf::In0(2)),
            GNode::And(2, 5),
            GNode::And(3, 4),
            GNode::And(9, 11),
            GNode::And(2, 12),
        ];
        let pairs = vec![
            ExhaustedPair {
                x: 12,
                y: 14,
                e: u32::MAX,
                node: 6,
                head: 3,
                kind: 0,
                vars: 9,
                conflicts: 100,
                limit: 100,
            },
            ExhaustedPair {
                x: 14,
                y: 1,
                e: u32::MAX,
                node: 7,
                head: 0,
                kind: 0,
                vars: 9,
                conflicts: 100,
                limit: 100,
            },
        ];
        let end = SweepEnd {
            loop_no: 1,
            round: 1,
            reset: false,
            complete: true,
            limit: 100,
            item_conflicts: 1000,
            nodes: &nodes,
            pairs: &pairs,
        };
        let mut v = Vec::new();
        write_dump(&end, &mut v).unwrap();
        parse_dump(&v).unwrap()
    }

    /// Evaluates the output of an ASCII AIGER file with one output on an input assignment.
    #[allow(clippy::many_single_char_names)]
    fn eval_aag(aag: &str, bits: u32) -> bool {
        let mut lines = aag.lines();
        let h: Vec<usize> = lines
            .next()
            .unwrap()
            .split(' ')
            .skip(1)
            .map(|t| t.parse().unwrap())
            .collect();
        let (m, i, o, a) = (h[0], h[1], h[3], h[4]);
        assert_eq!(o, 1);
        let mut val = vec![false; m + 1];
        for k in 0..i {
            let l: usize = lines.next().unwrap().parse().unwrap();
            val[l / 2] = (bits >> k) & 1 == 1;
        }
        let out: usize = lines.next().unwrap().parse().unwrap();
        let get = |v: &[bool], l: usize| v[l / 2] ^ (l & 1 == 1);
        for _ in 0..a {
            let t: Vec<usize> = lines
                .next()
                .unwrap()
                .split(' ')
                .map(|t| t.parse().unwrap())
                .collect();
            assert!(t[0] > t[1] && t[1] >= t[2]);
            val[t[0] / 2] = get(&val, t[1]) && get(&val, t[2]);
        }
        get(&val, out)
    }

    /// Evaluates a literal of the dump.
    fn eval_dump(d: &Dump, g: u32, bits: u32) -> bool {
        let v = match d.nodes[(g >> 1) as usize] {
            GNode::Leaf(Leaf::In0(k)) => (bits >> k) & 1 == 1,
            GNode::Zero | GNode::Leaf(_) => false,
            GNode::And(a, b) => eval_dump(d, a, bits) && eval_dump(d, b, bits),
        };
        v ^ (g & 1 == 1)
    }

    #[test]
    fn the_output_of_the_miter_is_x_xor_y_and_the_shapes_are_counted() {
        let d = dump();
        let r = export_pairs(&d, &[(6, 3), (7, 0), (9, 9)]);
        assert!(r[2].is_none());
        let p = r[0].as_ref().unwrap();
        for bits in 0..8 {
            let want = eval_dump(&d, 12, bits) ^ eval_dump(&d, 14, bits);
            assert_eq!(eval_aag(&p.aag, bits), want, "bits {bits}");
        }
        assert!(p.aag.contains("\ni0 n1_in0_0\n"), "{}", p.aag);
        assert!(p.report.contains("xor_x: 1\n"), "{}", p.report);
        assert!(p.report.contains("depth_x: 2\n"), "{}", p.report);
        assert!(p.report.contains("ands_shared: 3\n"), "{}", p.report);
        assert!(p.report.contains("ands_y: 4\n"), "{}", p.report);
        assert!(p.report.contains("depth_y: 3\n"), "{}", p.report);
        assert!(p.report.contains("mux_x: 0\n"), "{}", p.report);
        // A pair against the constant: the output is the literal itself.
        let c = r[1].as_ref().unwrap();
        for bits in 0..8 {
            assert_eq!(eval_aag(&c.aag, bits), eval_dump(&d, 14, bits) ^ true);
        }
        // Mutation: a flipped polarity of y changes the output.
        let flipped = (0..8).any(|bits| {
            eval_aag(&p.aag, bits) != (eval_dump(&d, 12, bits) ^ eval_dump(&d, 0b1111, bits))
        });
        assert!(flipped);
    }

    #[test]
    fn the_leaves_of_each_pair_are_listed_with_runs() {
        let d = dump();
        let r = pair_leaves(&d);
        assert_eq!(r.len(), 2);
        // Inputs only, three of them.
        assert_eq!((r[0].node, r[0].head, r[0].inputs), (6, 3, 2));
        assert_eq!(r[0].tsv_line(), "6\t3\t2\t2\t\n");
        let l = PairLeaves {
            node: 1,
            head: 2,
            latches: vec![3, 4, 5, 9, 11, 12],
            inputs: 1,
        };
        assert_eq!(l.tsv_line(), "1\t2\t7\t1\t3-5,9,11-12\n");
    }
}
