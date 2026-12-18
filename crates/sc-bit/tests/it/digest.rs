//! Tests of the body and content digests and of `same_body`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "test code: the fixtures name their nodes by one letter"
)]

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use sc_bit::flat::Serial;
use sc_bit::{BModuleId, BPortId, BitIr, CellKind, DffSpec, Lit, SetReset, WireMember};
use sc_core::id::{DpRegionId, LibCellId};
use sc_db::Role;
use sc_db::tables::DpRegionTable;

/// A region table with live regions 0 to 7; regions 1 and 2 have records, region 1 an addend
/// and boundary nets.
pub fn dp() -> DpRegionTable {
    dp_with(None)
}

/// Number of single-field mutations of [`dp_with`].
const DP_MUTATIONS: usize = 9;

/// [`dp`] with one field of kind `mu` changed.
pub fn dp_with(mu: Option<usize>) -> DpRegionTable {
    use sc_db::dp_region::{Addend, ArithKind, ArithRecord, Ext};
    let on = |k: usize| mu == Some(k);
    let mut t = DpRegionTable::default().extended_to(8);
    t.record.set(
        1,
        Some(ArithRecord {
            kind: if on(0) {
                ArithKind::CarryOut
            } else {
                ArithKind::Add
            },
            width: if on(1) { 9 } else { 8 },
            parent: (!on(2)).then(|| DpRegionId::new(2)),
            arch: 0,
        }),
    );
    t.record.set(
        2,
        Some(ArithRecord {
            kind: ArithKind::CarryOut,
            width: if on(7) { 5 } else { 4 },
            parent: None,
            arch: 0,
        }),
    );
    let addend = Addend {
        neg: on(3),
        product: false,
        ext: Ext::Zero,
        width_a: if on(4) { 7 } else { 6 },
        width_b: 0,
        signed_a: false,
        signed_b: false,
        shift: u32::from(on(5)),
        constant: false,
    };
    t.addends.set(1, Some(std::sync::Arc::from(vec![addend])));
    t.ports.set(
        1,
        Some(std::sync::Arc::from(vec![(Role::A(0), None, on(8))])),
    );
    if on(6) {
        t.alive.set(1, false);
    }
    t
}

fn lc(n: u32) -> LibCellId {
    LibCellId::new(n)
}

fn inv(l: Lit) -> Lit {
    Lit::new(l.node(), !l.is_compl())
}

/// The child instantiated by the module under test; its content is not in the body digest.
fn make_child(ir: &mut BitIr) -> [BModuleId; 3] {
    let child = ir.add_module("child");
    let ci = ir.add_input(child, "i", 0).unwrap();
    ir.add_output(child, "o", 0, ci).unwrap();
    // A child with two inout ports, for the wires of its instances.
    let pads = ir.add_module("pads");
    ir.add_inout(pads, "p0", 0).unwrap();
    ir.add_inout(pads, "p1", 0).unwrap();
    [child, pads, pads]
}

/// Number of single-field mutations of [`build`].
const MUTATIONS: usize = 48;

/// The two modules of a small design, built from `p`; with `mu = Some(k)` exactly one field
/// of kind `k` differs from the base. Returns the ir and the modules under test.
fn build_in(
    ir: &mut BitIr,
    kids: [BModuleId; 3],
    p: [usize; 3],
    mu: Option<usize>,
) -> [BModuleId; 2] {
    let on = |k: usize| mu == Some(k);
    let (child, pads) = (kids[0], kids[1]);

    let m = ir.add_module("m");
    let a = ir.add_input(m, if on(0) { "a_" } else { "a" }, 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    ir.add_input(m, "v", 0).unwrap();
    if on(1) {
        let v = ir.last_port().unwrap();
        ir.set_port_vector(v).unwrap();
    }
    let ins = [a, b, c];
    let i = p[0] % 3;
    let j = (i + 1 + p[1] % 2) % 3;
    let third = 3 - i - j;
    let dp = (!on(4)).then(|| DpRegionId::new(1));
    let jj = if on(2) { third } else { j };
    let g1 = if on(3) {
        ir.xor(m, ins[i], ins[jj], dp).unwrap()
    } else {
        ir.and(m, ins[i], ins[jj], dp).unwrap()
    };
    let g1 = if on(5) { inv(g1) } else { g1 };
    let g2 = ir.xor(m, g1, ins[p[2] % 3], None).unwrap();
    ir.set_module_scopes(m, 3).unwrap();
    ir.set_scope_tree(
        m,
        &[u32::MAX, 0, u32::from(on(6))],
        &["", if on(7) { "w" } else { "u" }, "v"],
    )
    .unwrap();
    if on(8) {
        ir.set_node_origin(g2.node(), 1).unwrap();
    }
    let spec = DffSpec {
        clk: a,
        d: g2,
        en: Some(if on(9) { c } else { b }),
        async_ctrl: Some((
            c,
            if on(10) {
                SetReset::Set
            } else {
                SetReset::Reset
            },
        )),
        sync_ctrl: Some((
            if on(11) { b } else { a },
            if on(43) {
                SetReset::Set
            } else {
                SetReset::Reset
            },
        )),
    };
    let (_, q) = ir
        .dff(m, spec, if on(12) { "q2" } else { "q" }, None)
        .unwrap();
    let (_, l) = ir
        .latch(m, q, if on(13) { g1 } else { g2 }, "l", None)
        .unwrap();
    let (_, cg) = ir
        .clock_gate(m, a, b, if on(14) { c } else { b }, "cg", None)
        .unwrap();
    let (_, fo) = ir
        .fixed_cell(
            m,
            lc(if on(15) { 2 } else { 1 }),
            if on(16) { "u1" } else { "u0" },
            &[
                (0, a),
                (if on(17) { 2 } else { 1 }, if on(18) { c } else { b }),
            ],
            if on(37) {
                &[3, 5]
            } else if on(19) {
                &[4]
            } else {
                &[3]
            },
            None,
        )
        .unwrap();
    let (hc, ha) = if on(36) {
        ir.cell(m, CellKind::FullAdder, lc(5), &[a, b, c], None)
    } else {
        ir.cell(
            m,
            CellKind::HalfAdder,
            lc(if on(20) { 6 } else { 5 }),
            &[a, if on(21) { c } else { b }],
            on(38).then(|| DpRegionId::new(3)),
        )
    }
    .unwrap();
    if on(39) {
        ir.set_cell_origin(hc, 1).unwrap();
    }
    let (ic, outs) = ir
        .inst(
            m,
            child,
            if on(22) { "i1" } else { "i0" },
            &[if on(23) { g1 } else { g2 }],
        )
        .unwrap();
    if on(40) {
        ir.set_inst_origin(ic, 1).unwrap();
    }
    ir.add_output(m, "y", 0, if on(24) { l } else { q })
        .unwrap();
    if on(42) {
        ir.add_input(m, "x", 0).unwrap();
    } else {
        ir.add_output(m, "x", 0, a).unwrap();
    }
    ir.add_output(
        m,
        if on(25) { "z_" } else { "z" },
        0,
        if on(26) { inv(cg) } else { cg },
    )
    .unwrap();
    ir.add_output(m, "f", u32::from(on(41)), fo[0]).unwrap();
    ir.add_output(m, "h", 0, ha[0]).unwrap();
    ir.add_output(m, "k", 0, outs[0]).unwrap();
    ir.set_arith_ports(
        m,
        DpRegionId::new(if on(27) { 2 } else { 1 }),
        vec![(
            if on(28) { Role::B(0) } else { Role::A(0) },
            if on(29) { b } else { a },
        )],
    );
    if on(47) {
        ir.set_arith_ports(m, DpRegionId::new(4), vec![(Role::Cin, c)]);
    }

    // A second module with the tri-state port, an inout and a wire.
    let m2 = ir.add_module("m2");
    let en = ir.add_input(m2, "en", 0).unwrap();
    let d = ir.add_input(m2, "d", 0).unwrap();
    ir.add_tri_output(
        m2,
        "t",
        0,
        if on(30) { d } else { en },
        if on(31) { en } else { d },
        lc(if on(32) { 8 } else { 7 }),
    )
    .unwrap();
    let pad: BPortId = ir.add_inout(m2, "p", 0).unwrap();
    let (cell, _) = ir
        .fixed_cell(m2, lc(9), "pc", &[(0, en)], &[], None)
        .unwrap();
    ir.add_wire(
        m2,
        if on(33) { "w_" } else { "w" },
        &[
            WireMember::Port(pad),
            WireMember::CellPin {
                cell,
                pin: if on(34) { 6 } else { 5 },
            },
        ],
    )
    .unwrap();
    if on(35) {
        ir.add_input(m2, "extra", 0).unwrap();
    }
    let ports = ir.inouts_of(pads);
    let (iu, _) = ir.inst(m2, pads, "iu", &[]).unwrap();
    ir.add_wire(
        m2,
        "wi",
        &[WireMember::InstPin {
            inst: iu,
            port: ports[usize::from(on(44))],
        }],
    )
    .unwrap();
    let (pe, pe_outs) = ir
        .fixed_cell(m2, lc(9), "pe", &[(0, en), (1, d)], &[2, 3], None)
        .unwrap();
    ir.add_wire(
        m2,
        "wd",
        &[WireMember::Drive(pe_outs[usize::from(on(45))].node())],
    )
    .unwrap();
    ir.add_wire(
        m2,
        "wl",
        &[WireMember::Load {
            cell: pe,
            input: u32::from(on(46)),
        }],
    )
    .unwrap();
    [m, m2]
}

/// A fresh IR with the design of `p` and `mu`.
fn build(p: [usize; 3], mu: Option<usize>) -> (BitIr, [BModuleId; 2]) {
    let mut ir = BitIr::new();
    let kids = make_child(&mut ir);
    let ms = build_in(&mut ir, kids, p, mu);
    (ir, ms)
}

fn bodies(ir: &BitIr, ms: &[BModuleId]) -> Vec<[u8; 32]> {
    let d = ir.module_digests(&Serial, &dp());
    ms.iter().map(|m| d.body[m.index()]).collect()
}

#[test]
fn any_field_changes_the_body_digest() {
    let mut runner = TestRunner::new(Config {
        cases: 24,
        rng_seed: RngSeed::Fixed(0x1532_0004),
        ..Config::default()
    });
    runner
        .run(&(0usize..6, 0usize..6, 0usize..6), |(x, y, z)| {
            let p = [x, y, z];
            // The base twice and every mutation, all in one IR.
            let mut ir = BitIr::new();
            let kids = make_child(&mut ir);
            let base = build_in(&mut ir, kids, p, None);
            let twin = build_in(&mut ir, kids, p, None);
            let muts: Vec<[BModuleId; 2]> = (0..MUTATIONS)
                .map(|k| build_in(&mut ir, kids, p, Some(k)))
                .collect();
            let d = ir.module_digests(&Serial, &dp());
            for n in 0..2 {
                prop_assert_eq!(d.body[base[n].index()], d.body[twin[n].index()]);
                prop_assert!(ir.same_body(base[n], twin[n], &dp()));
            }
            // The region rows, with the module unchanged.
            for k in 0..DP_MUTATIONS {
                let d2 = ir.module_digests(&Serial, &dp_with(Some(k)));
                prop_assert_ne!(
                    d.body[base[0].index()],
                    d2.body[base[0].index()],
                    "region mutation {} left the body digest",
                    k
                );
            }
            for (k, ms) in muts.iter().enumerate() {
                let differs = (0..2).any(|n| d.body[base[n].index()] != d.body[ms[n].index()]);
                prop_assert!(differs, "mutation {} left the body digest", k);
                let seen = (0..2).any(|n| !ir.same_body(base[n], ms[n], &dp()));
                prop_assert!(seen, "mutation {} is not seen by same_body", k);
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn id_offsets_and_dead_rows_do_not() {
    let (plain, ms) = build([0, 1, 2], None);
    let before = bodies(&plain, &ms);
    // Other modules first, so every global ID of the design moves.
    let mut shifted = BitIr::new();
    let f = shifted.add_module("filler");
    let x = shifted.add_input(f, "x", 0).unwrap();
    let y = shifted.add_input(f, "y", 0).unwrap();
    shifted.and(f, x, y, None).unwrap();
    let kids = make_child(&mut shifted);
    let ms2 = build_in(&mut shifted, kids, [0, 1, 2], None);
    // A dead gate at the end of the module under test.
    let nodes = shifted.nodes_of(ms2[0]);
    let (a, b) = (Lit::new(nodes[0], false), Lit::new(nodes[1], false));
    let dead = shifted.and(ms2[0], a, inv(b), None).unwrap();
    shifted.kill_node(dead.node()).unwrap();
    // A dead cell and a dead instance. No call kills a tri-state row, so none is tried.
    let (dc, _) = shifted
        .cell(ms2[0], CellKind::HalfAdder, lc(9), &[a, b], None)
        .unwrap();
    shifted.kill_cell(dc).unwrap();
    let (di, _) = shifted.inst(ms2[0], kids[0], "dead", &[a]).unwrap();
    shifted.kill_inst(di).unwrap();
    assert_eq!(before, bodies(&shifted, &ms2));
    assert!(shifted.same_body(ms2[0], ms2[0], &dp()));
}

/// A module with `n` chained gates over two inputs.
fn chain(ir: &mut BitIr, name: &str, n: usize) -> BModuleId {
    let m = ir.add_module(name);
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut x = ir.and(m, a, b, None).unwrap();
    for k in 0..n {
        x = ir.xor(m, x, if k % 2 == 0 { a } else { b }, None).unwrap();
    }
    ir.add_output(m, "y", 0, x).unwrap();
    m
}

#[test]
fn a_large_module_hashes_in_chunks_the_same_at_any_thread_count() {
    use sc_bit::digest::NODE_CHUNK;
    let mut ir = BitIr::new();
    let big = chain(&mut ir, "big", 2 * NODE_CHUNK + 7);
    let small = chain(&mut ir, "small", 5);
    let one = ir.module_digests(&Serial, &dp());
    let many = ir.module_digests(&Threads(8), &dp());
    assert_eq!(one, many);
    assert_ne!(one.body[big.index()], one.body[small.index()]);
}

/// A chain of `n` live gates with a dead gate after every `every` live ones (none for 0).
fn chain_with_dead(ir: &mut BitIr, name: &str, n: usize, every: usize) -> BModuleId {
    let m = ir.add_module(name);
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut dead = Vec::new();
    let mut x = ir.and(m, a, b, None).unwrap();
    for k in 0..n {
        x = ir.xor(m, x, if k % 2 == 0 { a } else { b }, None).unwrap();
        if every > 0 && k % every == 0 {
            dead.push(ir.and(m, a, inv(b), None).unwrap().node());
        }
    }
    ir.kill_nodes(&dead).unwrap();
    ir.add_output(m, "y", 0, x).unwrap();
    m
}

#[test]
fn dead_rows_do_not_decide_the_chunks() {
    use sc_bit::digest::NODE_CHUNK;
    let mut ir = BitIr::new();
    // Large by live nodes, with dead rows scattered through it.
    let plain = chain_with_dead(&mut ir, "plain", NODE_CHUNK + 10, 0);
    let scattered = chain_with_dead(&mut ir, "scattered", NODE_CHUNK + 10, 7);
    // Small by live nodes, large by rows.
    let small = chain_with_dead(&mut ir, "small", 10, 0);
    let dead_heavy = chain_with_dead(&mut ir, "dead_heavy", 10, 1);
    let heavy_rows = chain_with_dead(&mut ir, "heavy_rows", NODE_CHUNK / 2 + 20, 1);
    let d = ir.module_digests(&Serial, &dp());
    assert_eq!(d.body[plain.index()], d.body[scattered.index()]);
    assert_eq!(d.body[small.index()], d.body[dead_heavy.index()]);
    // Fewer live nodes than a chunk, more rows than a chunk: it equals the plain chain.
    let plain_heavy = chain_with_dead(&mut ir, "plain_heavy", NODE_CHUNK / 2 + 20, 0);
    let d = ir.module_digests(&Serial, &dp());
    assert_eq!(d.body[heavy_rows.index()], d.body[plain_heavy.index()]);
    assert_ne!(d.body[small.index()], d.body[heavy_rows.index()]);
    assert_eq!(ir.module_digests(&Threads(8), &dp()), d);
    assert!(ir.same_body(plain, scattered, &dp()));
}

/// A map on scoped threads, in index order.
pub struct Threads(pub usize);

impl sc_bit::flat::Par for Threads {
    #[allow(
        clippy::disallowed_methods,
        reason = "sc-bit is below the kernel; the test map takes work from a counter on purpose, so the schedule changes from run to run, and puts the results back by index"
    )]
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let out: Vec<std::sync::Mutex<Option<R>>> =
            (0..n).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..self.0 {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        *out[i].lock().unwrap() = Some(f(i));
                    }
                });
            }
        });
        out.into_iter()
            .map(|m| m.into_inner().unwrap().unwrap())
            .collect()
    }
}

/// A parent with two instances of `a` then `b`, in that order or the other.
fn parent(ir: &mut BitIr, name: &str, first: BModuleId, second: BModuleId) -> BModuleId {
    let m = ir.add_module(name);
    let x = ir.add_input(m, "x", 0).unwrap();
    let (_, o1) = ir.inst(m, first, "u0", &[x]).unwrap();
    let (_, o2) = ir.inst(m, second, "u1", &[x]).unwrap();
    ir.add_output(m, "y", 0, o1[0]).unwrap();
    ir.add_output(m, "z", 0, o2[0]).unwrap();
    m
}

#[test]
fn child_order_changes_the_content_digest() {
    let mut ir = BitIr::new();
    let one = |ir: &mut BitIr, name: &str, xor: bool| {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let g = if xor {
            ir.xor(m, a, a, None)
        } else {
            ir.and(m, a, a, None)
        }
        .unwrap();
        ir.add_output(m, "y", 0, g).unwrap();
        m
    };
    let (a, b) = (one(&mut ir, "a", false), one(&mut ir, "b", true));
    let p = parent(&mut ir, "p", a, b);
    let q = parent(&mut ir, "q", b, a);
    let d = ir.module_digests(&Serial, &dp());
    assert_eq!(
        d.body[p.index()],
        d.body[q.index()],
        "same body: same pins and names"
    );
    assert_ne!(d.content[p.index()], d.content[q.index()]);
}

#[test]
fn golden_digest_of_a_small_module() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, inv(b), None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    let d = ir.module_digests(&Serial, &dp());
    assert_eq!(
        sc_core::digest::hex(&d.body[m.index()]),
        "86d9ae715edf39067a063b1a3cdd695c338857ae78a742e86a6de25751035129"
    );
    assert_eq!(
        sc_core::digest::hex(&d.content[m.index()]),
        "2bde3a53b36b5b239751da95ba7fddd913a3b6322b695c51a70f98ebf2e82b2e"
    );
}

/// Copies of one module, named by `sc_core::copy_name`, have the digest of the module: the
/// digest reads no name, so no suffix of a name is read either. A module of another body
/// with a copy-like name differs.
#[test]
fn copies_digest_as_the_module_does_and_the_name_is_not_read() {
    let mut ir = BitIr::new();
    let and_module = |ir: &mut BitIr, name: &str, xor: bool| {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = if xor {
            ir.xor(m, a, b, None)
        } else {
            ir.and(m, a, b, None)
        }
        .unwrap();
        ir.add_output(m, "y", 0, g).unwrap();
        m
    };
    let def = and_module(&mut ir, "leaf", false);
    let c1 = and_module(&mut ir, &sc_core::copy_name::copy_name("leaf", 1), false);
    let c2 = and_module(&mut ir, &sc_core::copy_name::copy_name("leaf", 2), false);
    let other = and_module(&mut ir, &sc_core::copy_name::copy_name("leaf", 3), true);
    let d = ir.module_digests(&Serial, &dp());
    let body = |m: BModuleId| d.body[m.index()];
    assert_eq!(body(def), body(c1));
    assert_eq!(body(def), body(c2));
    assert_ne!(body(def), body(other));
    assert!(ir.same_body(def, c2, &dp()));
    assert!(!ir.same_body(def, other, &dp()));
}
