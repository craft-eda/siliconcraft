//! Combinational loops by strongly connected components (R. Tarjan, "Depth-First Search and
//! Linear Graph Algorithms", SIAM J. Comput. 1(2):146-160, 1972, doi 10.1137/0201010).
//!
//! The components are found on the arcs that count for levels (see `level`). A component with
//! more than one vertex, or with an arc from a vertex to itself, is a loop. It is broken at its
//! arc with the lowest `(source ID of the start pin, arc ID)`: that arc is disabled and
//! `TIM0103` names the pins of the loop in order. Breaking one arc can leave a smaller loop in
//! the same component, so the search runs again on what is left until no loop remains.
//!
//! The search is iterative with an explicit stack, so a deep loop cannot overflow the call stack.

use sc_api::diag::Diagnostic;
use sc_db::Csr;
use sc_kernel::{Job, Levels};

use super::level::{counting_fanout, level_waves, reaches_cycle};
use super::{ArcTable, NONE};
use crate::build::checkpoint;
use crate::codes::{INVARIANT, LOOP_BROKEN};
use crate::source::{Names, SrcPin};

/// The most pins a message lists.
const LISTED: usize = 12;

/// A vertex or component number. A graph has fewer than `u32::MAX` vertices (the builder checks).
fn id(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(NONE)
}

/// The strongly connected components of the counting arcs that hold a loop, each as its
/// vertices in the order they leave the stack. The search runs only over the vertices that can
/// reach a cycle (`in_b`). A search of the whole graph gives the same components in the same
/// order: from a vertex outside `in_b` no cycle and no vertex of `in_b` is reachable, so such a
/// vertex is left at once as a component of its own and changes no low-link of a vertex of
/// `in_b`. The search is ordered and serial; its work is the fan-in cone of the loops.
fn cyclic_components(
    n: usize,
    arcs: &ArcTable,
    out: &Csr<u32>,
    in_b: &[bool],
    job: &Job,
) -> Result<Vec<Vec<u32>>, Diagnostic> {
    checkpoint(Some(job), "graph.scc.entry")?;
    let mut index = vec![NONE; n];
    let mut low = vec![0_u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    // (vertex, position in its out row)
    let mut call: Vec<(u32, u32)> = Vec::new();
    let mut next_index = 0_u32;
    let mut found = Vec::new();
    for root in sc_kernel::compact(n, |v| in_b[v]) {
        checkpoint(Some(job), "graph.scc.root")?;
        if index[root as usize] != NONE {
            continue;
        }
        index[root as usize] = next_index;
        low[root as usize] = next_index;
        next_index += 1;
        stack.push(root);
        on_stack[root as usize] = true;
        call.push((root, 0));
        while let Some(top) = call.last_mut() {
            checkpoint(Some(job), "graph.scc.step")?;
            let v = top.0;
            let row = out.row(v as usize);
            if let Some(&a) = row.get(top.1 as usize) {
                top.1 += 1;
                let w = arcs.to[a as usize];
                if !in_b[w as usize] {
                    continue;
                }
                if index[w as usize] == NONE {
                    index[w as usize] = next_index;
                    low[w as usize] = next_index;
                    next_index += 1;
                    stack.push(w);
                    on_stack[w as usize] = true;
                    call.push((w, 0));
                } else if on_stack[w as usize] {
                    low[v as usize] = low[v as usize].min(index[w as usize]);
                }
                continue;
            }
            call.pop();
            if low[v as usize] == index[v as usize] {
                let mut comp = Vec::new();
                while let Some(w) = stack.pop() {
                    checkpoint(Some(job), "graph.scc.pop")?;
                    on_stack[w as usize] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                let mut cyclic = comp.len() > 1;
                if !cyclic {
                    for &a in out.row(v as usize) {
                        checkpoint(Some(job), "graph.scc.self")?;
                        if arcs.to[a as usize] == v {
                            cyclic = true;
                            break;
                        }
                    }
                }
                if cyclic {
                    found.push(comp);
                }
            }
            if let Some(&(p, _)) = call.last() {
                low[p as usize] = low[p as usize].min(low[v as usize]);
            }
        }
    }
    Ok(found)
}

/// Levels the `n` vertices over the counting arcs, and breaks the loops those arcs have by
/// disabling arcs, a round at a time, until none is left. Returns the levels and one `TIM0103`
/// per broken arc. `src[v]` is the source pin of vertex `v`. A design without a loop costs one
/// count of the levels and no search. One charge of `n` plus the arcs per round, then the size
/// of each wave of the levels.
///
/// # Errors
/// `TIM0001` for a loop with no arc inside it, which cannot happen. `KRN0002` or `KRN0003`
/// from the job.
pub(super) fn levels_and_loops(
    n: usize,
    arcs: &mut ArcTable,
    src: &[SrcPin],
    names: &dyn Names,
    job: &Job,
) -> Result<(Levels, Vec<Diagnostic>), Diagnostic> {
    checkpoint(Some(job), "graph.loops.entry")?;
    let mut notes = Vec::new();
    loop {
        job.charge((n + arcs.len()) as u64)?;
        let out = counting_fanout(n, arcs, job)?;
        let levels = level_waves(n, arcs, &out, job)?;
        if levels.done() == n as u64 {
            for &w in &levels.waves {
                job.charge(u64::from(w))?;
            }
            return Ok((levels, notes));
        }
        let in_b = reaches_cycle(n, arcs, &out, job)?;
        let comps = cyclic_components(n, arcs, &out, &in_b, job)?;
        let mut comp_of = vec![NONE; n];
        for (c, comp) in comps.iter().enumerate() {
            checkpoint(Some(job), "graph.loops.component")?;
            for &v in comp {
                checkpoint(Some(job), "graph.loops.member")?;
                comp_of[v as usize] = id(c);
            }
        }
        // The arc to break in each component: the lowest `(source of start, arc)`.
        for (c, comp) in comps.iter().enumerate() {
            checkpoint(Some(job), "graph.loops.select")?;
            let mut best: Option<(SrcPin, u32)> = None;
            for &v in comp {
                checkpoint(Some(job), "graph.loops.vertex")?;
                for &a in out.row(v as usize) {
                    checkpoint(Some(job), "graph.loops.arc")?;
                    if comp_of[arcs.to[a as usize] as usize] == id(c) {
                        let key = (src[v as usize], a);
                        if best.is_none_or(|b| key < b) {
                            best = Some(key);
                        }
                    }
                }
            }
            let Some((_, a)) = best else {
                return Err(Diagnostic::new(
                    INVARIANT,
                    format!("a loop of {} pins has no arc inside it", comp.len()),
                ));
            };
            let (from, to) = (arcs.from[a as usize], arcs.to[a as usize]);
            let path = loop_path(id(c), from, to, a, arcs, &out, &comp_of, job)?;
            arcs.disabled[a as usize] = true;
            notes.push(message(&path, from, to, src, names));
        }
    }
}

/// The vertices of a loop through arc `broken` (`from -> to`) in order, starting at `from`:
/// the shortest way back from `to` to `from` inside the component, found breadth first with
/// the arcs of a vertex in arc order.
#[allow(
    clippy::too_many_arguments,
    reason = "the selected loop arc, component tables and caller job"
)]
fn loop_path(
    comp: u32,
    from: u32,
    to: u32,
    broken: u32,
    arcs: &ArcTable,
    out: &Csr<u32>,
    comp_of: &[u32],
    job: &Job,
) -> Result<Vec<u32>, Diagnostic> {
    checkpoint(Some(job), "graph.bfs.entry")?;
    let mut path = vec![from];
    if to == from {
        return Ok(path);
    }
    let mut parent: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    parent.insert(to, NONE);
    let mut queue = std::collections::VecDeque::from([to]);
    'search: while let Some(v) = queue.pop_front() {
        checkpoint(Some(job), "graph.bfs.vertex")?;
        for &a in out.row(v as usize) {
            checkpoint(Some(job), "graph.bfs.arc")?;
            if a == broken {
                continue;
            }
            let w = arcs.to[a as usize];
            if comp_of[w as usize] != comp || parent.contains_key(&w) {
                continue;
            }
            parent.insert(w, v);
            if w == from {
                break 'search;
            }
            queue.push_back(w);
        }
    }
    let mut back = Vec::new();
    let mut at = from;
    while at != to {
        checkpoint(Some(job), "graph.bfs.back")?;
        let Some(&p) = parent.get(&at) else { break };
        at = p;
        back.push(at);
    }
    // `back` runs from the predecessor of `from` down to `to`; the loop reads from `to` on.
    for v in back.into_iter().rev() {
        checkpoint(Some(job), "graph.bfs.path")?;
        path.push(v);
    }
    Ok(path)
}

fn message(path: &[u32], from: u32, to: u32, src: &[SrcPin], names: &dyn Names) -> Diagnostic {
    let size = path.len();
    let name = |v: u32| names.pin(src[v as usize]);
    let mut listed: Vec<String> = path.iter().take(LISTED).map(|&v| name(v)).collect();
    if path.len() > LISTED {
        listed.push("...".to_owned());
    }
    listed.push(name(from));
    Diagnostic::new(
        LOOP_BROKEN,
        format!(
            "combinational loop through {size} {}: {}; broken at the arc from `{}` to `{}`",
            if size == 1 { "pin" } else { "pins" },
            listed.join(" -> "),
            name(from),
            name(to)
        ),
    )
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, reason = "test graphs stay small")]
mod tests {
    use super::*;
    use crate::graph::ArcKind;
    use crate::types::NetIdx;

    fn table(pairs: &[(u32, u32)]) -> ArcTable {
        ArcTable {
            from: pairs.iter().map(|p| p.0).collect(),
            to: pairs.iter().map(|p| p.1).collect(),
            kind: vec![ArcKind::Net(NetIdx(0)); pairs.len()],
            disabled: vec![false; pairs.len()],
            cut: vec![false; pairs.len()],
        }
    }

    /// The search over the vertices that reach a cycle against the search of the whole graph.
    fn same_components(n: usize, pairs: &[(u32, u32)]) -> usize {
        let job = Job::default();
        let arcs = table(pairs);
        let out = counting_fanout(n, &arcs, &job).unwrap();
        let whole = cyclic_components(n, &arcs, &out, &vec![true; n], &job).unwrap();
        let in_b = reaches_cycle(n, &arcs, &out, &job).unwrap();
        let cut = cyclic_components(n, &arcs, &out, &in_b, &job).unwrap();
        assert_eq!(cut, whole);
        whole.len()
    }

    #[test]
    fn a_root_with_arcs_out_of_the_set_first_and_two_cycles_in_a_row_keep_the_order() {
        // Root 0 goes first to 1, which reaches no cycle, then to the cycle of 6 and 7, and
        // 2 enters the cycle of 3 and 4 at 4, which feeds the cycle of 6 and 7.
        let pairs = [
            (0, 1),
            (0, 6),
            (6, 7),
            (7, 6),
            (2, 4),
            (4, 3),
            (3, 4),
            (3, 6),
            (1, 5),
        ];
        assert_eq!(same_components(8, &pairs), 2);
    }

    #[test]
    fn random_graphs_give_the_components_of_the_whole_search() {
        let mut s = 0x1074_u64;
        let mut next = move |m: u64| {
            s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) % m
        };
        let mut with_loops = 0;
        for round in 0..200 {
            let n = 2 + next(300) as usize;
            let arcs = 1 + next(1 + n as u64 * (1 + round % 2));
            let pairs: Vec<(u32, u32)> = (0..arcs)
                .map(|_| {
                    let a = next(n as u64) as u32;
                    // Mostly forward, so a loop is rare and the cone in front of it large.
                    let b = next(n as u64) as u32;
                    if next(20) == 0 {
                        (a, b)
                    } else {
                        (a.min(b), a.max(b))
                    }
                })
                .collect();
            with_loops += usize::from(same_components(n, &pairs) > 0);
        }
        assert!(with_loops > 50, "{with_loops} graphs with a loop");
    }
}
