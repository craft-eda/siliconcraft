//! The scans of the logic hosts that run in parallel: the unread-gate scan of `cleanup`, the scan,
//! numbering and gather of `commit_rebuild` and `Aux::permute`, and the levels and reverse levels
//! by level. Each is compared with its serial form (written here, from the code they replaced) on
//! wide modules with XOR rows, region tags, roles and frozen gates, at 1, 8 and 16 threads, and
//! each has a fault of the tests that the comparison sees.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::run_at;
use craft_logic::frozen::{ACTIVE_EDIT, EDIT};
use craft_logic::inc::IncAig;
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, Kind, LocalLit, Prov, Reader, Storage};

use super::apply::Rng;

/// What `wide` builds besides the layers.
#[derive(Clone, Copy, Default)]
struct Shape {
    /// The last gate of each of the first blocks of the regions holds a role, and is read by an
    /// output.
    roles: bool,
    /// The rows are made last layer first and then given their operands, so the ids are not
    /// topological.
    shuffled: bool,
    /// One more gate over the last layer holds a role and nothing reads it.
    role_only: bool,
}

/// Gives the rows made with placeholders their operands: two of the layer before, or of the
/// inputs for the first layer.
fn wire(ir: &mut BitIr, rng: &mut Rng, inputs: &[Lit], rows: &[Vec<Lit>]) {
    for (layer, row) in rows.iter().enumerate() {
        let prev = if layer == 0 { inputs } else { &rows[layer - 1] };
        for g in row {
            let ops: Vec<Lit> = (0..2)
                .map(|_| {
                    let l = prev[rng.below(prev.len())];
                    Lit::from_raw(l.raw() ^ rng.below(2) as u32)
                })
                .collect();
            // a write sorts the pair, and the placeholder is the smallest literal: operand 1 first
            for i in [1, 0] {
                ir.set_fanin(g.node(), i, ops[i]).unwrap();
            }
        }
    }
}

/// A layered module: `layers` layers of `width` gates, each gate over two signals of the layer
/// before (a fifth XOR rows), in blocks of 40 gates of no region or of one of two regions. The
/// last layer and a tenth of the others are outputs; the rest stays unread where nothing reads it.
/// A gate of a layer reads only the layer before, so a layer is a wave of the levels.
fn wide(seed: u64, width: usize, layers: usize, shape: Shape) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut rng = Rng(seed | 1);
    let inputs: Vec<Lit> = (0..64).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut held: [Vec<(Role, Lit)>; 2] = [Vec::new(), Vec::new()];
    // the plan: kind and region of each gate, and the operands as indices into the layer before
    let region_of = |k: usize| match (k / 40) % 3 {
        0 => None,
        r => Some(DpRegionId::new(r as u32 - 1)),
    };
    let mut rows: Vec<Vec<Lit>> = vec![Vec::new(); layers];
    let order: Vec<usize> = if shape.shuffled {
        (0..layers).rev().collect()
    } else {
        (0..layers).collect()
    };
    let mut xors: Vec<Vec<bool>> = vec![Vec::new(); layers];
    for &layer in &order {
        for k in 0..width {
            let is_xor = rng.below(5) == 0;
            xors[layer].push(is_xor);
            let region = region_of(k);
            let (a, b) = if shape.shuffled {
                (inputs[0], inputs[1])
            } else {
                let prev = if layer == 0 {
                    &inputs
                } else {
                    &rows[layer - 1]
                };
                let pick = |rng: &mut Rng| {
                    let l = prev[rng.below(prev.len())];
                    Lit::from_raw(l.raw() ^ rng.below(2) as u32)
                };
                (pick(&mut rng), pick(&mut rng))
            };
            let g = if is_xor {
                ir.xor(m, a, b, region).unwrap()
            } else {
                ir.and(m, a, b, region).unwrap()
            };
            rows[layer].push(g);
        }
    }
    if shape.shuffled {
        wire(&mut ir, &mut rng, &inputs, &rows);
    }
    let mut outs = 0;
    for (layer, row) in rows.iter().enumerate() {
        for (k, &g) in row.iter().enumerate() {
            if shape.roles
                && layer == 0
                && let Some(r) = region_of(k)
                && k % 40 == 39
                && held[r.raw() as usize].len() < 3
            {
                let n = held[r.raw() as usize].len() as u32;
                held[r.raw() as usize].push((Role::Sum(n), g));
            }
            if layer + 1 == layers || rng.below(10) == 0 {
                ir.add_output(m, "o", outs, g).unwrap();
                outs += 1;
            }
        }
    }
    let mut ro = None;
    if shape.role_only {
        let last = &rows[layers - 1];
        let g = ir.and(m, last[0], last[1].not(), None).unwrap();
        ro = Some(g);
    }
    for (r, ports) in held.iter().enumerate() {
        // a role gate is read by an output, so the cone of the outputs holds it
        for (_, l) in ports {
            ir.add_output(m, "r", outs, *l).unwrap();
            outs += 1;
        }
        let mut ports = ports.clone();
        if r == 0
            && let Some(g) = ro
        {
            ports.push((Role::Sum(9), g));
        }
        ir.set_arith_ports(m, DpRegionId::new(r as u32), ports);
    }
    (ir, m)
}

/// Everything a test compares of a session: the rows, the reader lists, the levels, the outputs
/// and the numbering of ABC's objects.
fn snapshot<S: Storage>(s: &S, ghosts: &[u32]) -> Vec<String> {
    let mut v = vec![format!(
        "ids={} outs={:?}",
        s.num_ids(),
        (0..s.num_outputs())
            .map(|k| s.output(k))
            .collect::<Vec<_>>()
    )];
    for id in 0..s.num_ids() {
        v.push(format!(
            "{id}: {:?} {:?} lv={} abc={} ph={}",
            s.obj(id),
            s.fanouts(id).iter().collect::<Vec<Reader>>(),
            s.level(id),
            s.abc_id(id) - ghosts.iter().filter(|&&p| p <= id).count() as u32,
            s.phase_real(LocalLit::new(id, false)),
        ));
    }
    v
}

/// Fails with the first line where the two differ, not with the two sessions.
fn same<T: PartialEq + std::fmt::Debug>(want: &[T], got: &[T], what: &str) {
    assert_eq!(want.len(), got.len(), "{what}: the length");
    if let Some(i) = (0..want.len()).find(|&i| want[i] != got[i]) {
        panic!("{what}: entry {i}: want {:?}, got {:?}", want[i], got[i]);
    }
}

fn open(ir: &mut BitIr, m: BModuleId, f: Faults, frozen: bool) -> BitNet<&mut BitIr> {
    let (mut net, _) = BitNet::open_with(ir, m, &Serial, f).unwrap();
    if frozen {
        net.set_frozen_active(ACTIVE_EDIT);
        let ids: Vec<u32> = (0..net.num_ids())
            .filter(|&i| i % 53 == 7 && net.gate_of(i).is_some())
            .collect();
        for id in ids {
            net.freeze(id, EDIT);
        }
    }
    net
}

// ---- cleanup ----

/// The scan and deletions of `Edit::cleanup` before the scan ran in parallel.
fn cleanup_serial<S: Storage>(s: &mut S) {
    let dangling: Vec<u32> = (0..s.num_ids())
        .filter(|&id| s.num_fanouts(id) == 0 && s.gate_of(id).is_some())
        .collect();
    for id in dangling {
        if s.num_fanouts(id) == 0 && s.gate_of(id).is_some() {
            s.delete_node(id);
        }
    }
}

fn cleanup_case(seed: u64, f: Faults) -> (Vec<String>, Vec<String>) {
    let (ir, m) = wide(
        seed,
        6000,
        4,
        Shape {
            roles: seed.is_multiple_of(2),
            ..Shape::default()
        },
    );
    let (mut a, mut b) = (ir.clone(), ir);
    let mut sa = open(&mut a, m, Faults::default(), seed.is_multiple_of(3));
    let mut sb = open(&mut b, m, f, seed.is_multiple_of(3));
    cleanup_serial(&mut sa);
    sb.cleanup();
    (snapshot(&sa, &[]), snapshot(&sb, &[]))
}

#[test]
fn cleanup_gives_the_serial_session_at_any_thread_count() {
    for seed in 1..=4 {
        for threads in [1, 8, 16] {
            let (want, got) = run_at(threads, || cleanup_case(seed, Faults::default())).unwrap();
            assert!(want.len() > 20_000, "seed {seed}: a large session");
            same(&want, &got, &format!("seed {seed} at {threads} threads"));
        }
    }
}

#[test]
fn the_fault_that_drops_the_end_of_a_block_leaves_an_unread_gate() {
    let f = Faults {
        cleanup_scan_drops_block_end: true,
        ..Faults::default()
    };
    let (want, got) = cleanup_case(1, f);
    assert!(want != got, "the fault is not seen");
}

// ---- commit_rebuild ----

/// What `Edit::commit_rebuild` did before its scans ran in parallel (the `ghosts` are checked
/// through `abc_id` by the caller).
fn commit_serial<S: Storage>(s: &mut S, first: u32, marks: &[u32]) -> Vec<u32> {
    let made: Vec<u32> = (first..s.num_ids())
        .filter(|&id| s.num_fanouts(id) == 0 && s.gate_of(id).is_some())
        .collect();
    for id in made {
        if s.num_fanouts(id) == 0 && s.gate_of(id).is_some() {
            s.delete_node(id);
        }
    }
    let mut new_of = vec![u32::MAX; s.num_ids() as usize];
    new_of[0] = 0;
    for i in 0..s.num_inputs() {
        new_of[s.input_node(i) as usize] = 1 + i;
    }
    let mut next = 1 + s.num_inputs();
    for id in first..s.num_ids() {
        if s.gate_of(id).is_some() {
            new_of[id as usize] = next;
            next += 1;
        }
    }
    let mut kept_before = vec![0u32];
    let mut count = 0u32;
    for &n in &new_of[first as usize..] {
        count += u32::from(n != u32::MAX);
        kept_before.push(count);
    }
    let slot_at: Vec<u32> = marks
        .iter()
        .map(|&m| {
            let end = (m.max(first) - first) as usize;
            1 + s.num_inputs() + kept_before[end.min(kept_before.len() - 1)]
        })
        .collect();
    let ghosts: Vec<u32> = (first..s.num_ids())
        .filter(|&id| new_of[id as usize] == u32::MAX)
        .map(|id| 1 + s.num_inputs() + kept_before[(id - first) as usize])
        .collect();
    s.permute(&new_of, next);
    for (k, at) in slot_at.into_iter().enumerate() {
        s.set_slot_at(craft_logic::OutSlot(k as u32), at);
    }
    ghosts
}

/// A rebuild of the whole module in place: every gate row again in the order of its id, a few
/// gates that nothing reads, the outputs on the images. Returns the first id and the images.
fn rebuild<S: Storage>(s: &mut S) -> (u32, Vec<Option<LocalLit>>) {
    s.start_reverse_levels();
    let first = s.begin_rebuild();
    let mut image: Vec<Option<LocalLit>> = vec![None; first as usize];
    image[0] = Some(LocalLit::FALSE);
    for i in 0..s.num_inputs() {
        let n = s.input_node(i);
        image[n as usize] = Some(LocalLit::new(n, false));
    }
    let mut order = Vec::new();
    s.dfs_each(|id, _| order.push(id));
    for id in order {
        let Some(g) = s.gate_of(id) else { continue };
        let [a, b] = g
            .fanins
            .map(|l| image[l.node() as usize].unwrap().not_if(l.is_compl()));
        let prov = s.prov(id);
        image[id as usize] = Some(if g.kind == Kind::Xor {
            s.xor_prov(a, b, prov)
        } else {
            s.and_prov(a, b, prov)
        });
        if id % 11 == 0 {
            // a gate nobody reads: the scan deletes it
            let c = image[(id / 2).max(1) as usize].unwrap_or(LocalLit::TRUE);
            let _ = s.and_prov(image[id as usize].unwrap(), c.not(), Prov::default());
        }
    }
    (first, image)
}

/// The output marks of a rebuild that made ids `first..ids`: one for each output, ascending, from
/// below `first` to above the last id, so the clamps of both ends are met.
fn marks_for(first: u32, ids: u32, outs: u32) -> Vec<u32> {
    (0..outs)
        .map(|k| {
            u32::try_from(u64::from(k) * u64::from(ids + 10) / u64::from(outs.max(1))).unwrap()
        })
        .map(|m| {
            if m < 5 {
                m
            } else {
                m.max(first.saturating_sub(3))
            }
        })
        .collect()
}

/// The rebuild of the whole session `sa` ended by hand and committed by the serial code, and the
/// same rebuild of `sb` ended by `finish_rebuild_marked`: the two sessions side by side. With
/// `marks`, the outputs are put between the nodes.
fn commit_pair<S: Storage>(sa: &mut S, sb: &mut S, marks: bool) -> (Vec<String>, Vec<String>) {
    let (first, image) = rebuild(sa);
    let pins = sa.pinned_nodes();
    let marks_a = if marks {
        marks_for(first, sa.num_ids(), sa.num_outputs())
    } else {
        Vec::new()
    };
    // the reference ends the rebuild by hand: outputs on the images, roles moved, then the
    // serial commit
    for k in 0..sa.num_outputs() {
        let d = sa.output(k);
        let img = image[d.node() as usize].unwrap();
        sa.set_output(craft_logic::OutSlot(k), img.not_if(d.is_compl()));
    }
    for &p in &pins {
        if let Some(img) = image[p as usize]
            && img != LocalLit::new(p, false)
        {
            sa.note_replace(p, img);
        }
    }
    let ghosts = commit_serial(sa, first, &marks_a);
    let (first, image) = rebuild(sb);
    let marks_b = if marks {
        marks_for(first, sb.num_ids(), sb.num_outputs())
    } else {
        Vec::new()
    };
    assert_eq!(marks_a, marks_b);
    sb.finish_rebuild_marked(first, &image, &sb.pinned_nodes(), &marks_b);
    (snapshot(sa, &[]), snapshot(sb, &ghosts))
}

fn commit_case(seed: u64, f: Faults, marks: bool) -> (Vec<String>, Vec<String>) {
    let (ir, m) = wide(
        seed,
        3000,
        5,
        Shape {
            roles: true,
            ..Shape::default()
        },
    );
    let (mut a, mut b) = (ir.clone(), ir);
    let mut sa = open(&mut a, m, Faults::default(), seed.is_multiple_of(2));
    let mut sb = open(&mut b, m, f, seed.is_multiple_of(2));
    commit_pair(&mut sa, &mut sb, marks)
}

/// A random network of AND gates with outputs read between them, on the `IncAig`, which keeps the
/// positions of the outputs.
fn random_inc(seed: u64) -> IncAig {
    let mut a = IncAig::new(64);
    let mut rng = Rng(seed | 1);
    let mut sig: Vec<LocalLit> = (0..64).map(|i| a.input(i)).collect();
    for k in 0..30_000 {
        let w = sig.len().min(300);
        let pick = |rng: &mut Rng, sig: &[LocalLit]| {
            sig[sig.len() - w + rng.below(w)].not_if(rng.below(2) == 1)
        };
        let (x, y) = (pick(&mut rng, &sig), pick(&mut rng, &sig));
        let g = a.and(x, y);
        sig.push(g);
        if k % 5 == 0 {
            a.push_output(g);
        }
    }
    a
}

#[test]
fn commit_rebuild_gives_the_serial_session_at_any_thread_count() {
    for seed in 1..=4 {
        for threads in [1, 8, 16] {
            let (want, got) =
                run_at(threads, || commit_case(seed, Faults::default(), seed > 2)).unwrap();
            assert!(want.len() > 10_000, "seed {seed}");
            same(&want, &got, &format!("seed {seed} at {threads} threads"));
        }
    }
}

/// The same on the `IncAig`, which keeps the positions of the outputs: the marks of the rebuild
/// are below the first made id, between the nodes and past the last id.
#[test]
fn commit_rebuild_puts_the_outputs_between_the_nodes_like_the_serial_code() {
    for seed in 1..=2 {
        for threads in [1, 8, 16] {
            let (want, got) = run_at(threads, || {
                let (mut a, mut b) = (random_inc(seed), random_inc(seed));
                commit_pair(&mut a, &mut b, true)
            })
            .unwrap();
            assert!(want.len() > 10_000, "{} lines", want.len());
            same(&want, &got, &format!("seed {seed} at {threads} threads"));
        }
    }
}

#[test]
fn the_fault_that_drops_the_end_of_a_block_leaves_a_made_gate_nobody_reads() {
    let f = Faults {
        commit_scan_drops_block_end: true,
        ..Faults::default()
    };
    let (want, got) = commit_case(1, f, true);
    assert!(want != got, "the fault is not seen");
}

// ---- Aux::permute ----

fn permute_case(seed: u64, f: Faults) -> (Vec<String>, Vec<String>) {
    let (ir, m) = wide(
        seed,
        3000,
        4,
        Shape {
            shuffled: seed == 2,
            ..Shape::default()
        },
    );
    let mut ir_a = ir.clone();
    let mut a = open(&mut ir_a, m, Faults::default(), true);
    let mut ir_b = ir;
    let mut b = open(&mut ir_b, m, f, true);
    let n = a.num_ids();
    // a shuffle of the gates; the constant and the inputs stay
    let first = 1 + a.num_inputs();
    let mut order: Vec<u32> = (first..n).collect();
    let mut rng = Rng(seed | 1);
    for i in (1..order.len()).rev() {
        order.swap(i, rng.below(i + 1));
    }
    let mut new_of: Vec<u32> = (0..n).collect();
    for (k, &o) in order.iter().enumerate() {
        new_of[(first as usize) + k] = o;
    }
    a.start_reverse_levels();
    b.start_reverse_levels();
    // what the arrays must hold after: each value at its new id (serial, from the old arrays)
    let mut want = vec![String::new(); n as usize];
    for old in 0..n {
        want[new_of[old as usize] as usize] = format!(
            "lv={} req={} ph={} fz={}",
            a.level(old),
            a.required_level(old),
            a.phase_real(LocalLit::new(old, false)),
            a.frozen(old)
        );
    }
    b.permute(&new_of, n);
    let got = (0..n)
        .map(|id| {
            format!(
                "lv={} req={} ph={} fz={}",
                b.level(id),
                b.required_level(id),
                b.phase_real(LocalLit::new(id, false)),
                b.frozen(id)
            )
        })
        .collect();
    (want, got)
}

#[test]
fn permute_moves_the_arrays_like_the_serial_scatter_at_any_thread_count() {
    for seed in 1..=3 {
        for threads in [1, 8, 16] {
            let (want, got) = run_at(threads, || permute_case(seed, Faults::default())).unwrap();
            assert!(want.len() > 10_000);
            same(&want, &got, &format!("seed {seed} at {threads} threads"));
        }
    }
}

#[test]
fn the_fault_that_skips_the_end_of_a_block_leaves_a_zero_level() {
    let f = Faults {
        permute_gather_skips_block_end: true,
        ..Faults::default()
    };
    let (want, got) = permute_case(1, f);
    assert!(want != got, "the fault is not seen");
}

// ---- levels and reverse levels ----

/// The level and the reverse level of a gate row, `None` for a node that is no gate row.
type Levels2 = Option<(u32, u32)>;

/// `1 + max` of `value` over `deps(v)` for every gate row `v`, 0 for a node that is none: a serial
/// memo by an explicit stack, whatever the order of the ids.
fn longest<S: Storage>(s: &S, deps: &dyn Fn(u32) -> Vec<u32>) -> Vec<u32> {
    let n = s.num_ids() as usize;
    let mut value = vec![u32::MAX; n];
    for root in 0..n as u32 {
        if s.gate_of(root).is_none() {
            value[root as usize] = 0;
            continue;
        }
        let mut stack = vec![root];
        while let Some(&v) = stack.last() {
            if value[v as usize] != u32::MAX {
                stack.pop();
                continue;
            }
            let todo: Vec<u32> = deps(v)
                .into_iter()
                .filter(|&d| s.gate_of(d).is_some() && value[d as usize] == u32::MAX)
                .collect();
            if todo.is_empty() {
                let up = deps(v)
                    .into_iter()
                    .map(|d| {
                        if s.gate_of(d).is_some() {
                            value[d as usize]
                        } else {
                            0
                        }
                    })
                    .max()
                    .unwrap_or(0);
                value[v as usize] = 1 + up;
                stack.pop();
            } else {
                stack.extend(todo);
            }
        }
    }
    value
}

/// The level and the reverse level of every gate row, and the largest level at an output: the
/// serial form of `start_reverse_levels`, from the operands and from the readers, for every gate
/// row (also one that no output reads).
fn levels_serial<S: Storage>(s: &S) -> (Vec<Levels2>, u32) {
    let level = longest(s, &|v| {
        s.gate_of(v)
            .unwrap()
            .fanins
            .iter()
            .map(|l| l.node())
            .collect()
    });
    let rev = longest(s, &|v| {
        s.fanouts(v)
            .iter()
            .filter_map(|x| match x {
                Reader::Gate(g) => Some(g),
                Reader::Out(_) => None,
            })
            .collect()
    });
    let max = (0..s.num_outputs())
        .map(|k| level[s.output(k).node() as usize])
        .max()
        .unwrap_or(0);
    let out = (0..s.num_ids())
        .map(|i| {
            s.gate_of(i)
                .is_some()
                .then(|| (level[i as usize], rev[i as usize]))
        })
        .collect();
    (out, max)
}

/// Four shapes by seed: plain, roles and ids not topological, a node that only a role holds and
/// frozen gates, all of them. The layers are 10,000 gates wide, so a wave is cut into two chunks.
fn levels_shape(seed: u64) -> (Shape, bool) {
    let shape = Shape {
        roles: seed % 4 == 2 || seed.is_multiple_of(4),
        shuffled: seed % 4 == 2 || seed.is_multiple_of(4),
        role_only: seed % 4 == 3 || seed.is_multiple_of(4),
    };
    (shape, seed % 4 >= 3 || seed.is_multiple_of(4))
}

fn levels_case(seed: u64, f: Faults) -> (Vec<Levels2>, Vec<Levels2>) {
    let (shape, frozen) = levels_shape(seed);
    let (mut ir, m) = wide(seed, 10_000, 4, shape);
    let mut net = open(&mut ir, m, f, frozen);
    net.cleanup();
    let (want, max) = levels_serial(&net);
    net.start_reverse_levels();
    let lm = (0..net.num_outputs())
        .map(|k| net.level(net.output(k).node()))
        .max()
        .unwrap_or(0);
    assert_eq!(lm, max, "the largest level at an output");
    let rev = |net: &BitNet<&mut BitIr>, i: u32| {
        u32::try_from(i64::from(lm) + 1 - net.required_level(i)).unwrap()
    };
    let got = (0..net.num_ids())
        .map(|i| {
            net.gate_of(i)
                .is_some()
                .then(|| (net.level(i), rev(&net, i)))
        })
        .collect();
    (want, got)
}

#[test]
fn the_reverse_levels_by_level_are_the_serial_levels_at_any_thread_count() {
    for seed in 1..=4 {
        for threads in [1, 8, 16] {
            let (want, got) = run_at(threads, || levels_case(seed, Faults::default())).unwrap();
            assert!(want.iter().flatten().count() > 20_000);
            same(&want, &got, &format!("seed {seed} at {threads} threads"));
        }
    }
}

#[test]
fn the_fault_that_skips_the_end_of_a_chunk_leaves_a_zero_reverse_level() {
    let f = Faults {
        reverse_levels_skip_chunk_end: true,
        ..Faults::default()
    };
    let (want, got) = levels_case(1, f);
    // a layer is a wave: one entry a wave is the end of a wave, more is the end of a chunk inside
    // it (the layers that others read are cut in two, the last layer is one chunk)
    let differ = want.iter().zip(&got).filter(|(a, b)| a != b).count();
    assert!(
        differ > 4,
        "{differ} entries differ: only the ends of waves"
    );
}

/// A node that a role holds and nothing reads, made stale by an edit under it without the update
/// of the levels, has the level of a fresh computation after `start_reverse_levels`: the walk of
/// ABC from the outputs never reaches it and left the stale level.
#[test]
fn a_node_that_only_a_role_holds_gets_a_level() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    let k = ir.and(m, a, c, None).unwrap();
    ir.add_output(m, "o", 0, k).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), h)]);
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    net.cleanup();
    let hi = h.node().raw();
    // edits under `h` that nothing followed left its level wrong: stale, as after a replacement
    // without the update of the levels
    net.set_level(hi, 7);
    assert_eq!(net.level(hi), 7, "the level is stale");
    net.start_reverse_levels();
    assert_eq!(net.level(hi), 2, "the level of the role-only node is fresh");
    // the largest level is that of `h`'s siblings; nothing reads `h`: reverse level 1
    assert_eq!(net.required_level(hi), 1);
    assert!(net.is_live(hi));
}
