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
use sc_kernel::Job;

use super::level::counting_fanout;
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
/// vertices in the order they leave the stack.
fn cyclic_components(
    n: usize,
    arcs: &ArcTable,
    out: &Csr<u32>,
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
    for root in 0..n {
        checkpoint(Some(job), "graph.scc.root")?;
        if index[root] != NONE {
            continue;
        }
        let root = id(root);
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

/// Breaks the loops of the counting arcs of `arcs` by disabling arcs, and returns one `TIM0103`
/// per broken arc. `src[v]` is the source pin of vertex `v`.
///
/// # Errors
/// `TIM0001` for a loop with no arc inside it, which cannot happen. `KRN0002` or `KRN0003`
/// from the job.
pub(super) fn break_loops(
    n: usize,
    arcs: &mut ArcTable,
    src: &[SrcPin],
    names: &dyn Names,
    job: &Job,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    checkpoint(Some(job), "graph.loops.entry")?;
    let mut notes = Vec::new();
    let mut comp_of = vec![NONE; n];
    loop {
        job.charge((n + arcs.len()) as u64)?;
        let out = counting_fanout(n, arcs, job)?;
        let comps = cyclic_components(n, arcs, &out, job)?;
        if comps.is_empty() {
            return Ok(notes);
        }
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
        for comp in &comps {
            for &v in comp {
                checkpoint(Some(job), "graph.loops.clear")?;
                comp_of[v as usize] = NONE;
            }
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
