//! The exact area pass in rounds: speculative parallel evaluation of a prefix of the visit
//! order against the frozen state, a check of each evaluation against the writes of the nodes
//! before it, and an in-order commit up to the first failure.
//!
//! A round takes the next nodes of the order until their summed cost reaches
//! `Config::prefix_cost`, a constant that does not depend on the thread count. Each node of
//! the window that has no evaluation is evaluated in parallel by the unchanged per-node code
//! (`NodeBody`) against an [`Overlay`] over the global state, which nothing writes meanwhile. The
//! check then asks, for each node in parallel, whether the node would have done the same at its
//! serial turn, that is with the writes of every node before it in the window applied:
//!
//! - a count read is valid when its shift `d` (the change of the entry since the evaluation
//!   started, global commits plus earlier writes of the window) is 0, or when every comparison
//!   that was made on it was false by a margin (`slack > 0`) that the shift does not use up
//!   (`slack + d > 0`);
//! - an implementation or arrival read is valid when the value at the node's turn (the last
//!   earlier write of the window, else the global value) is the value that was read.
//!
//! Counts enter an evaluation only through comparisons (the `Ledger` has no getter), so an
//! evaluation whose reads are all valid took the same decisions and prices as the serial pass
//! and made the same writes: prices depend on the `Site` only, and the float sums have the same
//! operands in the same order. The nodes before the first node that fails commit, in order. The
//! failed node is evaluated again in the next round, against the committed state, where it has
//! no earlier node in its window and so commits; the nodes after it keep their evaluations
//! and are checked again. The cover therefore equals the serial pass at any `prefix_cost` and
//! any thread count, and so do the counts of rounds and re-evaluations.
//!
//! Parallel: the evaluations of the nodes that have none, and the check of every node of the
//! window. Serial, per round: the first-failure minimum (an atomic minimum taken inside the
//! parallel check), the commit of the writes (integer adds and stores, sized by what the
//! committed nodes changed) and the bookkeeping of the window. The bookkeeping is incremental:
//! the window grows at its end by the nodes it takes in, its summed cost is kept and reduced by
//! the committed nodes, and the evaluations and the list of nodes that changed something are
//! vectors with a start offset, so a round costs time in proportion to the nodes it commits,
//! the nodes it takes in and the writes it commits, and not to the window (a rare insert into
//! the list of changed nodes, when a node evaluated again changes something it did not
//! before, moves that list). The check of the kept evaluations is the part that is proportional to the window; it
//! is parallel. The hash tables of the overlays are never iterated.
//!
//! Memory: the evaluations kept at the end of a round plus the new ones never exceed one window,
//! which holds at most `prefix_cost` nodes (every cost is at least 1; a window holds one node at
//! least). An evaluation holds 12 bytes for each count or implementation read and 8 or 12 for each
//! write, at most the walk of one node (its cone), which the serial pass makes as well; the
//! storage of a committed evaluation is freed at once. Each thread keeps three overlay tables for
//! the life of the thread: a record is at most 20 bytes and the slots 12 bytes with at least
//! two slots for each record, so about 40 to 70 bytes for each entry touched while the evaluation
//! runs; a table cut back after an evaluation to at most `2^14` slots and `2^14` records
//! (about 0.5 MiB), so at most about 1.6 MiB a thread stays allocated. The check keeps three
//! small vectors a thread (the shifts, the implementations and the arrivals of the reads of one
//! node). The
//! bound is `prefix_cost * W * 24 + threads * W * 70` bytes while a round runs, with `W` the
//! largest walk, plus those 1.6 MiB a thread.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "a module has fewer than MAX_NODES nodes, so an entry number fits u32, and a reference count is far below 2^31"
)]

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_kernel::map_range;

use super::ledger::{Global, Imp, Ledger};
use super::overlay::{Eval, Overlay};

/// The prefix cost of a round: the summed cost of its nodes (`1 +` the candidates priced for
/// each) at which a window closes. A speed setting, never a result. Three values were run on flat
/// cvfpu.full at 8 threads (1024, 4096 and 16384); their exact-pass walls overlap (medians 5.92,
/// 4.99 and 5.64 s). The middle value is kept.
pub(super) const PREFIX_COST: u64 = 4096;

/// The per-node body of a pass, run against any ledger.
pub(super) trait NodeBody: Sync {
    fn visit(&self, n: usize, l: &mut impl Ledger);
}

/// How a round path is cut.
#[derive(Clone, Copy, Debug)]
pub(super) struct Config {
    /// A round takes nodes from the head of the remaining order until their summed cost reaches
    /// this (at least one node). A fixed constant: it never depends on the thread count.
    pub(super) prefix_cost: u64,
    /// Test hook: every node after the first of a window counts as failed, so each round commits
    /// one node (the worst case of the scheme).
    #[cfg(test)]
    fail_after_first: bool,
}

impl Config {
    pub(super) fn new(prefix_cost: u64) -> Config {
        Config {
            prefix_cost,
            #[cfg(test)]
            fail_after_first: false,
        }
    }

    #[cfg(test)]
    pub(super) fn failing_after_first(mut self) -> Config {
        self.fail_after_first = true;
        self
    }
}

/// What one pass in rounds did. All counts are identical at any thread count above one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoundStats {
    /// The nodes of the pass (each is evaluated once, and once more for each re-evaluation).
    pub visits: u64,
    pub rounds: u64,
    /// The evaluations made again because the check of the node failed.
    pub reevaluations: u64,
    /// The nodes whose evaluation changed a count or an implementation.
    pub changed: u64,
    /// The entries read by all evaluations, and by the largest one.
    pub reads_total: u64,
    pub reads_max: u64,
    /// The summed cost of all visits (`1 + candidates` of each node) and the largest cost of
    /// one: what `prefix_cost` is chosen against.
    pub cost_total: u64,
    pub cost_max: u64,
}

impl RoundStats {
    /// Adds the counts of another pass (the largest read set and cost are the larger ones).
    pub fn add(&mut self, o: &RoundStats) {
        self.visits += o.visits;
        self.rounds += o.rounds;
        self.reevaluations += o.reevaluations;
        self.changed += o.changed;
        self.reads_total += o.reads_total;
        self.reads_max = self.reads_max.max(o.reads_max);
        self.cost_total += o.cost_total;
        self.cost_max = self.cost_max.max(o.cost_max);
    }

    /// Adds the counts of the passes of another cover (the first, and those after it together)
    /// to those of `total`.
    pub fn add_passes(total: &mut [RoundStats; 2], o: &[RoundStats; 2]) {
        for (a, b) in total.iter_mut().zip(o) {
            a.add(b);
        }
    }

    /// The evaluations made: one for each visit and one more for each re-evaluation.
    #[must_use]
    pub fn evaluations(&self) -> u64 {
        self.visits + self.reevaluations
    }
}

/// A list of positions or records of which the first `off` are gone, compacted when the gone
/// part is as large as the rest, so a removal at the front costs O(1) amortised.
struct Front<T> {
    v: Vec<T>,
    off: usize,
}

impl<T> Front<T> {
    fn new() -> Self {
        Front {
            v: Vec::new(),
            off: 0,
        }
    }

    fn live(&self) -> &[T] {
        &self.v[self.off..]
    }

    /// Drops the first `n` of the live part; `gone` is called on each (to free its storage).
    fn drop_front(&mut self, n: usize, mut gone: impl FnMut(&mut T)) {
        for x in &mut self.v[self.off..self.off + n] {
            gone(x);
        }
        self.off += n;
        if self.off >= 1024 && self.off * 2 >= self.v.len() {
            self.v.drain(..self.off);
            self.off = 0;
        }
    }
}

/// The windows of the pass, one after the other (see the module doc), and what they did.
pub(super) fn run<V: NodeBody>(
    led: &mut Global,
    order: &[u32],
    cost: &(impl Fn(usize) -> u64 + Sync),
    v: &V,
    cfg: Config,
) -> RoundStats {
    let mut st = RoundStats {
        visits: order.len() as u64,
        ..RoundStats::default()
    };
    // The window is `head..end` of `order`; `sum` is the summed cost of its nodes.
    let (mut head, mut end, mut sum) = (0, 0, 0_u64);
    // The evaluations of the window, in order, and the positions (in `order`) of those that
    // change something, ascending.
    let mut evals: Front<Eval> = Front::new();
    let mut changed: Front<usize> = Front::new();
    // The node at `head` failed its check in the last round: its evaluation is replaced.
    let mut redo = false;
    while head < order.len() {
        st.rounds += 1;
        while (sum < cfg.prefix_cost || end == head) && end < order.len() {
            let c = cost(order[end] as usize);
            sum += c;
            st.cost_total += c;
            st.cost_max = st.cost_max.max(c);
            end += 1;
        }
        let w = end - head;
        let have = evals.live().len();
        // Dropping the first nodes of the old window moved the end of this one later or kept it:
        // every kept evaluation lies inside the window.
        debug_assert!(have <= w);
        {
            let todo: Vec<usize> = (head + have..end).collect();
            let first_new = head + have;
            let made = map_range(todo.len() + usize::from(redo), |t| {
                let at = if redo && t == 0 {
                    head
                } else {
                    first_new + t - usize::from(redo)
                };
                let mut ov = Overlay::new(&*led);
                v.visit(order[at] as usize, &mut ov);
                ov.finish()
            });
            let mut made = made.into_iter();
            if redo && let Some(e) = made.next() {
                st.reads_total += e.reads() as u64;
                st.reads_max = st.reads_max.max(e.reads() as u64);
                let was = changed.live().first() == Some(&head);
                if was && !e.changed() {
                    changed.drop_front(1, |_| ());
                } else if !was && e.changed() {
                    let off = changed.off;
                    changed.v.insert(off, head);
                }
                let off = evals.off;
                evals.v[off] = e;
            }
            for (k, e) in made.enumerate() {
                let reads = e.reads() as u64;
                st.reads_total += reads;
                st.reads_max = st.reads_max.max(reads);
                if e.changed() {
                    changed.v.push(first_new + k);
                }
                evals.v.push(e);
            }
        }
        #[allow(unused_mut, reason = "the test hook lowers it")]
        let mut first = first_failure(led, evals.live(), changed.live(), head);
        #[cfg(test)]
        if cfg.fail_after_first {
            first = first.min(1);
        }
        for e in &evals.live()[..first] {
            led.apply(e);
            st.changed += u64::from(e.changed());
        }
        for &n in &order[head..head + first] {
            sum -= cost(n as usize);
        }
        evals.drop_front(first, |e| *e = Eval::default());
        head += first;
        let gone = changed.live().partition_point(|&p| p < head);
        changed.drop_front(gone, |_| ());
        // The node that failed is evaluated again against the committed state.
        redo = first < w;
        st.reevaluations += u64::from(redo);
    }
    st
}

/// The position of the first node of the window whose evaluation is not valid at its turn,
/// `evals.len()` when all are. Every node is checked in parallel against the writes of the nodes
/// before it (`changed`: the positions in `order` of the nodes that write, `head` the position
/// of `evals[0]`); a node behind a failure that is already known is skipped (the answer is the
/// minimum, so it does not depend on which nodes were skipped).
fn first_failure(led: &Global, evals: &[Eval], changed: &[usize], head: usize) -> usize {
    let first = AtomicUsize::new(evals.len());
    let _ = map_range(evals.len(), |i| {
        if i > first.load(Ordering::Relaxed) {
            return;
        }
        let earlier = &changed[..changed.partition_point(|&p| p < head + i)];
        if !valid(led, evals, head, earlier, i) {
            first.fetch_min(i, Ordering::Relaxed);
        }
    });
    first.load(Ordering::Relaxed)
}

thread_local! {
    /// The shifts of the count reads and the implementations at the turn of the node that a
    /// thread checks, kept between checks. Cut back when one check made them large.
    static CHECK: RefCell<(Vec<i64>, Vec<Imp>, Vec<u32>)> =
        const { RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
}

/// The capacity above which the scratch of a check is cut back.
const KEEP_CHECK: usize = 1 << 12;

/// Whether the evaluation `i` is what the serial pass does at its turn, with the writes of the
/// evaluations at the positions `earlier` (ascending, all before `head + i`) applied.
fn valid(led: &Global, evals: &[Eval], head: usize, earlier: &[usize], i: usize) -> bool {
    CHECK.with(|c| {
        let (d, cur, arr) = &mut *c.borrow_mut();
        let e = &evals[i];
        // The shift of each count read and the value of each implementation read at the turn:
        // the global state now, then the writes of the earlier nodes.
        d.clear();
        d.extend(
            e.creads
                .iter()
                .map(|r| i64::from(led.count_key(r.key)) - i64::from(r.start)),
        );
        cur.clear();
        cur.extend(e.ireads.iter().map(|&(k, _)| led.imp_key(k)));
        arr.clear();
        arr.extend(e.areads.iter().map(|&(k, _)| led.arr_key(k)));
        for &j in earlier {
            let w = &evals[j - head];
            // Probe the shorter list into the longer one; both orders find the same pairs.
            if w.cwrites.len() <= e.creads.len() {
                for &(key, delta) in &w.cwrites {
                    if let Ok(k) = e.creads.binary_search_by_key(&key, |r| r.key) {
                        d[k] += i64::from(delta);
                    }
                }
            } else {
                for (k, r) in e.creads.iter().enumerate() {
                    if let Ok(x) = w.cwrites.binary_search_by_key(&r.key, |c| c.0) {
                        d[k] += i64::from(w.cwrites[x].1);
                    }
                }
            }
            if w.iwrites.len() <= e.ireads.len() {
                for &(key, val) in &w.iwrites {
                    if let Ok(k) = e.ireads.binary_search_by_key(&key, |r| r.0) {
                        cur[k] = val;
                    }
                }
            } else {
                for (k, r) in e.ireads.iter().enumerate() {
                    if let Ok(x) = w.iwrites.binary_search_by_key(&r.0, |c| c.0) {
                        cur[k] = w.iwrites[x].1;
                    }
                }
            }
            if w.awrites.len() <= e.areads.len() {
                for &(key, val) in &w.awrites {
                    if let Ok(k) = e.areads.binary_search_by_key(&key, |r| r.0) {
                        arr[k] = val;
                    }
                }
            } else {
                for (k, r) in e.areads.iter().enumerate() {
                    if let Ok(x) = w.awrites.binary_search_by_key(&r.0, |c| c.0) {
                        arr[k] = w.awrites[x].1;
                    }
                }
            }
        }
        let ok = e
            .creads
            .iter()
            .zip(d.iter())
            .all(|(r, &d)| d == 0 || (r.slack > 0 && i64::from(r.slack) + d > 0))
            && e.ireads.iter().zip(cur.iter()).all(|(r, c)| r.1 == *c)
            && e.areads.iter().zip(arr.iter()).all(|(r, c)| r.1 == *c);
        if d.capacity() > KEEP_CHECK {
            *d = Vec::new();
        }
        if cur.capacity() > KEEP_CHECK {
            *cur = Vec::new();
        }
        if arr.capacity() > KEEP_CHECK {
            *arr = Vec::new();
        }
        ok
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny program for one node: the comparisons set a flag that `If` tests.
    #[derive(Clone, Debug)]
    enum Op {
        Inc(usize, usize),
        Dec(usize, usize),
        Le(usize, usize, u32),
        GInc(usize),
        GDec(usize),
        /// The flag is whether the implementation is this one.
        Is(usize, usize, Imp),
        Put(usize, usize, Imp),
        /// The flag is whether the arrival is this one.
        ArrIs(usize, usize, u32),
        PutArr(usize, usize, u32),
        Tie,
        If(Vec<Op>),
        IfNot(Vec<Op>),
    }
    use Op::*;

    struct Scripts(Vec<Vec<Op>>);

    fn exec(ops: &[Op], l: &mut impl Ledger, flag: &mut bool) {
        for op in ops {
            match op {
                Inc(n, p) => *flag = l.inc(*n, *p),
                Dec(n, p) => *flag = l.dec(*n, *p),
                Le(n, p, k) => *flag = l.le(*n, *p, *k),
                GInc(g) => *flag = l.group_inc(*g),
                GDec(g) => *flag = l.group_dec(*g),
                Is(n, p, v) => *flag = l.imp(*n, *p) == *v,
                Put(n, p, v) => l.put_imp(*n, *p, *v),
                ArrIs(n, p, v) => *flag = l.arr(*n, *p) == *v,
                PutArr(n, p, v) => l.put_arr(*n, *p, *v),
                Tie => l.tie(),
                If(b) => {
                    if *flag {
                        exec(b, l, flag);
                    }
                }
                IfNot(b) => {
                    if !*flag {
                        exec(b, l, flag);
                    }
                }
            }
        }
    }

    impl NodeBody for Scripts {
        fn visit(&self, n: usize, l: &mut impl Ledger) {
            exec(&self.0[n], l, &mut false);
        }
    }

    const A: Imp = Imp::Cand(1);
    const B: Imp = Imp::Cand(2);
    const C: Imp = Imp::Cand(3);

    fn state(refs: &[[u32; 2]], grefs: &[u32]) -> Global {
        Global {
            imp: vec![[Imp::None; 2]; refs.len()],
            refs: refs.to_vec(),
            grefs: grefs.to_vec(),
            arr: vec![[0; 2]; refs.len()],
            ties: 0,
        }
    }

    fn serial(start: &Global, s: &Scripts) -> Global {
        let mut g = start.clone();
        for n in 0..s.0.len() {
            s.visit(n, &mut g);
        }
        g
    }

    fn forced(start: &Global, s: &Scripts, threads: usize, prefix: u64) -> (Global, RoundStats) {
        craft_kernel::run_at(threads, || {
            let mut g = start.clone();
            let order: Vec<u32> = (0..s.0.len() as u32).collect();
            let st = run(&mut g, &order, &|_| 1, s, Config::new(prefix));
            (g, st)
        })
        .unwrap()
    }

    /// Runs the case at 1, 2 and 8 threads and with the prefix of one node, of four and of the
    /// whole order: the state equals the serial pass every time, the counts equal across thread
    /// counts, and the stats of each prefix are returned (one node, four, all).
    fn check(start: &Global, s: &Scripts) -> [RoundStats; 3] {
        let want = serial(start, s);
        let mut out = [RoundStats::default(); 3];
        for (k, prefix) in [1, 4, u64::MAX].into_iter().enumerate() {
            let (g1, st1) = forced(start, s, 1, prefix);
            assert_eq!(g1, want, "prefix {prefix} at 1 thread");
            for threads in [2, 8] {
                let (g, st) = forced(start, s, threads, prefix);
                assert_eq!(g, want, "prefix {prefix} at {threads} threads");
                assert_eq!(st, st1, "prefix {prefix}: counts at {threads} threads");
            }
            out[k] = st1;
        }
        out
    }

    #[test]
    fn a_count_that_an_earlier_node_lowers_changes_what_a_later_release_reaches() {
        // The count is 3. Node 0 takes one. Node 1 takes two, and serially reaches zero at its
        // second step; evaluated against the frozen 3 it does not.
        let s = Scripts(vec![
            vec![Dec(0, 0)],
            vec![Dec(0, 0), Dec(0, 0), If(vec![Put(1, 0, A)])],
        ]);
        let start = state(&[[3, 0], [0, 0]], &[]);
        assert_eq!(serial(&start, &s).imp[1][0], A);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
        assert_eq!(all.rounds, 2, "{all:?}");
    }

    #[test]
    fn a_count_raised_from_zero_by_an_earlier_node() {
        let s = Scripts(vec![
            vec![Inc(0, 0)],
            vec![Inc(0, 0), If(vec![Put(1, 0, B)])],
        ]);
        let start = state(&[[0, 0], [0, 0]], &[]);
        assert_eq!(serial(&start, &s).imp[1][0], Imp::None);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
    }

    #[test]
    fn two_nodes_that_each_take_one_from_three_both_commit_and_the_deltas_add() {
        let s = Scripts(vec![
            vec![Dec(0, 0), If(vec![Put(1, 0, A)])],
            vec![Dec(0, 0), If(vec![Put(1, 1, A)])],
        ]);
        let start = state(&[[3, 0], [0, 0]], &[]);
        assert_eq!(serial(&start, &s).refs[0][0], 1);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 0, "{all:?}");
        assert_eq!(all.rounds, 1, "{all:?}");
        assert_eq!(all.changed, 2, "{all:?}");
    }

    #[test]
    fn the_deltas_of_all_earlier_writers_add_up() {
        // The count is 4. Nodes 0 and 1 take one each; node 2 takes two and reaches zero only
        // when both earlier nodes have committed (4 - 2 - 2). With the delta of the last writer
        // alone (-1) node 2 would look valid.
        let s = Scripts(vec![
            vec![Dec(0, 0)],
            vec![Dec(0, 0)],
            vec![Dec(0, 0), Dec(0, 0), If(vec![Put(1, 0, C)])],
        ]);
        let start = state(&[[4, 0], [0, 0]], &[]);
        assert_eq!(serial(&start, &s).imp[1][0], C);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
    }

    #[test]
    fn a_group_that_only_its_early_root_changes_conflicts_through_the_implementation_and_the_count()
    {
        // Node 0 (the early root) takes group 0 on its phase 0. Node 1 (the late root) looks at
        // that implementation and at the group count: it decides on what node 0 did.
        let g = Imp::Group(0);
        let s = Scripts(vec![
            vec![GInc(0), Put(0, 0, g)],
            vec![
                Is(0, 0, g),
                If(vec![GDec(0), If(vec![Put(1, 0, B)]), Tie]),
                IfNot(vec![Put(1, 1, C)]),
            ],
        ]);
        let start = state(&[[0, 0], [0, 0]], &[0]);
        let want = serial(&start, &s);
        assert_eq!(want.ties, 1);
        assert_eq!(want.imp[1][0], B);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
    }

    #[test]
    fn the_ties_are_those_of_the_committed_evaluations_only() {
        // Node 1 finds a tie in the evaluation that fails (it sees the count at 1) and none in
        // the one that commits (it sees 0). The tie of a discarded evaluation is not counted.
        let s = Scripts(vec![
            vec![Dec(0, 0)],
            vec![Le(0, 0, 0), IfNot(vec![Tie])],
            vec![Tie],
        ]);
        let start = state(&[[1, 0]], &[]);
        assert_eq!(serial(&start, &s).ties, 1);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
    }

    #[test]
    fn a_kept_evaluation_that_a_later_commit_invalidates_is_evaluated_again() {
        // Node 1 fails in round one (node 0 changes the count it reads). Node 2 reads another
        // count, so it is kept. The re-evaluated node 1 then changes that count, which fails
        // the kept evaluation of node 2 in round two.
        let s = Scripts(vec![
            vec![Dec(0, 0)],
            vec![Dec(0, 0), Dec(0, 0), If(vec![Put(0, 1, A)]), Inc(1, 0)],
            vec![Dec(1, 0), If(vec![Put(2, 0, B)])],
        ]);
        let start = state(&[[3, 0], [1, 0], [0, 0]], &[]);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 2, "{all:?}");
        assert_eq!(all.rounds, 3, "{all:?}");
    }

    #[test]
    fn an_implementation_that_goes_from_a_to_b_and_back_to_a_stays_valid() {
        // Node 0 sets the entry from A to B, node 1 puts it back to A (it only does so when it
        // sees B, so it fails in round one). Node 2 read A and is kept: with node 1 in front
        // of it the value at its turn is A again.
        let s = Scripts(vec![
            vec![Put(0, 0, B)],
            vec![Is(0, 0, B), If(vec![Put(0, 0, A)])],
            vec![Is(0, 0, A), If(vec![Put(1, 0, C)])],
        ]);
        let mut start = state(&[[0, 0], [0, 0]], &[]);
        start.imp[0][0] = A;
        let want = serial(&start, &s);
        assert_eq!(want.imp[1][0], C);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
        assert_eq!(all.rounds, 2, "{all:?}");
    }

    #[test]
    fn an_arrival_read_is_invalid_after_an_earlier_node_changed_it() {
        // Node 1 reads the arrival that node 0 changes; it puts a mark on the way it saw it.
        // In one window node 1 is evaluated against the old value and must be evaluated again.
        let s = Scripts(vec![
            vec![PutArr(0, 0, 2)],
            vec![
                ArrIs(0, 0, 2),
                If(vec![Put(1, 0, A)]),
                IfNot(vec![Put(1, 0, B)]),
            ],
        ]);
        let start = state(&[[0, 0], [0, 0]], &[]);
        let want = serial(&start, &s);
        assert_eq!(want.imp[1][0], A);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reevaluations, 1, "{all:?}");
    }

    #[test]
    fn a_node_that_writes_the_arrival_it_has_changes_nothing() {
        let s = Scripts(vec![
            vec![PutArr(0, 0, 0)],
            vec![ArrIs(0, 0, 0), If(vec![Put(1, 0, A)])],
        ]);
        let start = state(&[[0, 0], [0, 0]], &[]);
        let [_, _, all] = check(&start, &s);
        assert_eq!((all.reevaluations, all.changed), (0, 1), "{all:?}");
    }

    #[test]
    fn the_prefix_of_one_node_commits_every_node_in_its_own_round() {
        let s = Scripts((0..6).map(|n| vec![Inc(n, 0)]).collect());
        let start = state(&[[0, 0]; 6], &[]);
        let [one, _, all] = check(&start, &s);
        assert_eq!(
            (one.rounds, one.reevaluations, one.evaluations()),
            (6, 0, 6)
        );
        assert_eq!(
            (all.rounds, all.reevaluations, all.evaluations()),
            (1, 0, 6)
        );
    }

    #[test]
    fn the_read_sets_are_counted() {
        let s = Scripts(vec![
            vec![Inc(0, 0), Inc(1, 0), Is(2, 0, A)],
            vec![Le(1, 1, 3)],
        ]);
        let start = state(&[[0, 0], [0, 0], [0, 0]], &[]);
        let [_, _, all] = check(&start, &s);
        assert_eq!(all.reads_max, 3, "{all:?}");
        assert_eq!(all.reads_total, 4, "{all:?}");
    }

    /// A random program per node over a few shared entries, with groups, from a fixed seed.
    fn random_scripts(seed: u64, nodes: usize, near_zero: bool) -> (Global, Scripts) {
        let mut x = seed;
        let mut rnd = move |m: usize| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((x >> 33) as usize) % m
        };
        let imps = [A, B, C, Imp::Inv];
        let entries = 6;
        let mut start = state(&vec![[3, 2]; entries], &[2, 1]);
        for n in 0..entries {
            start.imp[n][0] = imps[rnd(imps.len())];
        }
        let scripts = (0..nodes)
            .map(|_| {
                let mut ops = Vec::new();
                for _ in 0..=rnd(5) {
                    let (n, p) = (rnd(entries), rnd(2));
                    let leaf = match rnd(7) {
                        0 => Inc(n, p),
                        1 if near_zero => {
                            // A step down only after a step up on the same entry, so the count
                            // stays at or above zero, and the comparisons stay near it.
                            ops.push(Inc(n, p));
                            Dec(n, p)
                        }
                        1 => Dec(n, p),
                        2 => Le(n, p, rnd(3) as u32),
                        3 => GInc(rnd(2)),
                        4 if near_zero => {
                            let g = rnd(2);
                            ops.push(GInc(g));
                            GDec(g)
                        }
                        4 => GDec(rnd(2)),
                        6 => ArrIs(n, p, rnd(3) as u32),
                        _ => Is(n, p, imps[rnd(imps.len())]),
                    };
                    ops.push(leaf);
                    if rnd(2) == 0 {
                        let put = Put(rnd(entries), rnd(2), imps[rnd(imps.len())]);
                        let body = vec![put, PutArr(rnd(entries), rnd(2), rnd(3) as u32), Tie];
                        ops.push(if rnd(2) == 0 { If(body) } else { IfNot(body) });
                    }
                }
                ops
            })
            .collect();
        (start, Scripts(scripts))
    }

    /// A program that leaves a count below zero would panic in a debug build: the programs
    /// that start high have room, the ones that start near zero step down only after a step up.
    /// The second kind makes the slack of a count run out, which the first never does.
    #[test]
    fn random_programs_equal_the_serial_pass_at_any_prefix_and_thread_count() {
        let (mut high, mut near) = (0, 0);
        for seed in 0..40 {
            let near_zero = seed % 2 == 1;
            let (mut start, s) = random_scripts(seed, 24, near_zero);
            if near_zero {
                start.refs.iter_mut().for_each(|r| *r = [0, 1]);
                start.grefs = vec![0, 1];
            } else {
                start.refs.iter_mut().for_each(|r| *r = [30, 30]);
                start.grefs = vec![30, 30];
            }
            let [one, mid, all] = check(&start, &s);
            let n = one.reevaluations + mid.reevaluations + all.reevaluations;
            if near_zero {
                near += n;
            } else {
                high += n;
            }
        }
        assert!(
            near > 0,
            "no count conflict on programs that start near zero"
        );
        assert!(
            high + near > 0,
            "the conflict path ran on no random program"
        );
    }
}
