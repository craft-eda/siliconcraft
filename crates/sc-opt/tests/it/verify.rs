//! Mutations of a good edit: each is `OPT0004` with the check and the reason.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::similar_names,
    reason = "test code"
)]

use craft_api::diag::{Diagnostic, Severity};
use craft_core::id::{InstId, NetId};
use craft_db::{Design, LibSet, MasterRef, Txn};
use sc_opt::{
    Applied, BufferPlan, Hier, Names, NetRef, NewBuffer, PinMove, Verified, apply, verify,
};

use crate::common::{Flat, Up, cell, flat, inst, origin, pin_of, up};

/// What a mutation can use.
struct Ctx {
    libs: LibSet,
    before: Design,
    done: Applied,
    foreign: NetId,
    bus: (NetId, InstId, InstId),
    flat: Option<(
        craft_core::id::ModuleId,
        NetId,
        [InstId; 3],
        NetId,
        InstId,
        InstId,
    )>,
}

/// Applies the good edit of the flat design (a buffer takes sinks 0 and 1), lets `mutate` add to
/// it, and verifies.
fn run_flat(f: &mut Flat, mutate: impl FnOnce(&mut Txn<'_>, &Ctx)) -> Result<Verified, Diagnostic> {
    let libs = f.w.libs.clone();
    let before = f.w.db.snapshot().design;
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        port_moves: Vec::new(),
        nets: vec![f.top],
        buffers: vec![NewBuffer {
            module: f.top,
            cell: cell(&libs, "BUF1"),
            at: origin(),
            input: NetRef::Existing(f.a),
            output: NetRef::New(0),
        }],
        moves: [0, 1]
            .iter()
            .map(|&i| PinMove {
                pin: pin_of(&before, f.sinks[i], "A"),
                to: NetRef::New(0),
            })
            .collect(),
    };
    let hier = Hier::new(&before, &libs).unwrap();
    let mut names = Names::scan(&before, &[f.top]);
    let mut t = f.w.db.begin();
    let done = apply(
        &mut t,
        &libs,
        &mut names,
        &[plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let ctx = Ctx {
        libs: libs.clone(),
        before: before.clone(),
        done,
        foreign: f.foreign,
        bus: (f.bus, f.e1, f.sb),
        flat: Some((f.top, f.a, f.sinks, f.other, f.d2, f.bx)),
    };
    mutate(&mut t, &ctx);
    verify(&hier, &t)
}

fn expect(e: &Diagnostic, check: &str, parts: &[&str]) {
    assert_eq!(e.code().as_str(), "OPT0004", "{}", e.message);
    assert_eq!(e.severity(), Severity::Error);
    assert_eq!(e.payload["check"], check, "{}", e.message);
    for p in parts {
        assert!(e.message.contains(p), "`{p}` not in: {}", e.message);
    }
}

#[test]
fn the_unmutated_edit_passes() {
    let mut f = flat();
    let v = run_flat(&mut f, |_, _| {}).unwrap();
    assert_eq!((v.buffers, v.moved, v.resized), (1, 2, 0));
}

/// A sink moved to an unrelated net with another driver.
#[test]
fn a_sink_on_an_unrelated_net() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, _, sinks, other, _, _) = c.flat.unwrap();
        let pin = pin_of(&c.before, sinks[2], "A");
        t.connect(pin, Some(other)).unwrap();
    })
    .unwrap_err();
    expect(&e, "c", &["pin s2/A moved", "d2/Y", "top/a"]);
}

/// An inverter where a buffer must be.
#[test]
fn an_inverter_as_the_buffer() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (buf, _) = c.done.buffers[0];
        t.set_master(buf, MasterRef::LibCell(cell(&c.libs, "INV1")))
            .unwrap();
    })
    .unwrap_err();
    expect(
        &e,
        "b",
        &["new instance `g8`", "INV1", "not a plain buffer"],
    );
}

/// A second buffer drives the same new net.
#[test]
fn two_drivers_on_a_new_net() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (top, a, ..) = c.flat.unwrap();
        let b2 = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "g99",
                top,
                MasterRef::LibCell(cell(&c.libs, "BUF1")),
            )
            .unwrap();
        let (pi, po) = (t.add_pin(b2, "A").unwrap(), t.add_pin(b2, "X").unwrap());
        t.connect(pi, Some(a)).unwrap();
        t.connect(po, Some(c.done.nets[0])).unwrap();
    })
    .unwrap_err();
    expect(&e, "c", &["sc_hfn0", "2 drivers"]);
}

/// Two buffers that feed each other, with a sink moved onto the loop. The walk is bounded: the
/// test has a time limit and must not hang.
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "a test with a time limit: the thread is the thing that may hang"
)]
fn a_buffer_loop_is_bounded() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut f = flat();
        let r = run_flat(&mut f, |t, c| {
            let (top, _, sinks, ..) = c.flat.unwrap();
            let nx = t.add_net(craft_db::ROOT_SCOPE, "lx", top).unwrap();
            let ny = t.add_net(craft_db::ROOT_SCOPE, "ly", top).unwrap();
            for (name, i, o) in [("g98", nx, ny), ("g99", ny, nx)] {
                let b = t
                    .add_inst(
                        craft_db::ROOT_SCOPE,
                        name,
                        top,
                        MasterRef::LibCell(cell(&c.libs, "BUF1")),
                    )
                    .unwrap();
                let (pi, po) = (t.add_pin(b, "A").unwrap(), t.add_pin(b, "X").unwrap());
                t.connect(pi, Some(i)).unwrap();
                t.connect(po, Some(o)).unwrap();
            }
            t.connect(pin_of(&c.before, sinks[2], "A"), Some(nx))
                .unwrap();
        });
        let _ = tx.send(r.map_err(|e| (e.message.clone(), e.payload.clone())));
    });
    let (message, payload) = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("verify did not return")
        .unwrap_err();
    assert_eq!(payload["check"], "c");
    assert!(message.contains("loop of buffers"), "{message}");
}

/// A net of another module on a pin of this one.
#[test]
fn a_net_of_another_module() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, _, sinks, ..) = c.flat.unwrap();
        t.connect(pin_of(&c.before, sinks[2], "A"), Some(c.foreign))
            .unwrap();
    })
    .unwrap_err();
    expect(
        &e,
        "b",
        &[
            "pin s2/A",
            "module `top`",
            "elsewhere/foreign",
            "module `elsewhere`",
        ],
    );
}

/// Operations that a buffer edit never uses.
#[test]
fn operations_outside_the_list() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, _, sinks, ..) = c.flat.unwrap();
        let inst = sinks[2];
        t.delete_inst(inst).unwrap();
    })
    .unwrap_err();
    expect(&e, "a", &["DeleteInst", "not allowed"]);
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, a, ..) = c.flat.unwrap();
        t.set_net_constant(a, Some(true)).unwrap();
    })
    .unwrap_err();
    expect(&e, "a", &["SetNetConstant"]);
    let mut f = flat();
    let e = run_flat(&mut f, |t, _| t.bulk()).unwrap_err();
    expect(&e, "a", &["bulk transaction"]);
}

/// A port rebound by `connect_port`.
#[test]
fn a_connect_port_op() {
    let mut u = up();
    let libs = u.w.libs.clone();
    let before = u.w.db.snapshot().design;
    let hier = Hier::new(&before, &libs).unwrap();
    let mut names = Names::scan(&before, &[u.m1]);
    let mut t = u.w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        &[],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let nn = t.add_net(craft_db::ROOT_SCOPE, "elsewhere", u.m1).unwrap();
    t.connect_port(u.q, Some(nn)).unwrap();
    let e = verify(&hier, &t).unwrap_err();
    expect(&e, "h", &["no output port of the top module"]);
}

/// A good upward edit for the mutations below: `Y` and the local sink move to a new net that
/// feeds `B`, and `B` drives `n1`. `b_input` picks the net `B` reads; `None` is the new net.
fn run_up(
    u: &mut Up,
    b_input: impl FnOnce(&Up) -> Option<NetId>,
    mutate: impl FnOnce(&mut Txn<'_>, &Applied),
) -> Result<Verified, Diagnostic> {
    let libs = u.w.libs.clone();
    let before = u.w.db.snapshot().design;
    let input = b_input(u).map_or(NetRef::New(0), NetRef::Existing);
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        port_moves: Vec::new(),
        nets: vec![u.m1],
        buffers: vec![NewBuffer {
            module: u.m1,
            cell: cell(&libs, "BUF1"),
            at: origin(),
            input,
            output: NetRef::Existing(u.n1),
        }],
        moves: vec![
            PinMove {
                pin: pin_of(&before, u.y, "Y"),
                to: NetRef::New(0),
            },
            PinMove {
                pin: pin_of(&before, u.local, "A"),
                to: NetRef::New(0),
            },
        ],
    };
    let hier = Hier::new(&before, &libs).unwrap();
    let mut names = Names::scan(&before, &[u.m1]);
    let mut t = u.w.db.begin();
    let done = apply(
        &mut t,
        &libs,
        &mut names,
        &[plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    mutate(&mut t, &done);
    verify(&hier, &t)
}

#[test]
fn the_unmutated_upward_edit_passes() {
    let mut u = up();
    let v = run_up(&mut u, |_| None, |_, _| {}).unwrap();
    assert_eq!((v.buffers, v.moved), (1, 2));
}

/// `B` reads an unrelated net `x`: the port net is then driven by a buffer of `x`.
#[test]
fn the_upward_buffer_on_an_unrelated_net() {
    let mut u = up();
    let x = u.x;
    let e = run_up(&mut u, |_| Some(x), |_, _| {}).unwrap_err();
    expect(&e, "c", &["a driver was replaced", "m1/n1", "dx/Y"]);
}

/// A buffer that nothing reads.
#[test]
fn a_dangling_buffer() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (top, a, ..) = c.flat.unwrap();
        let n = t.add_net(craft_db::ROOT_SCOPE, "dead", top).unwrap();
        let b = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "g99",
                top,
                MasterRef::LibCell(cell(&c.libs, "BUF1")),
            )
            .unwrap();
        let (pi, po) = (t.add_pin(b, "A").unwrap(), t.add_pin(b, "X").unwrap());
        t.connect(pi, Some(a)).unwrap();
        t.connect(po, Some(n)).unwrap();
    })
    .unwrap_err();
    expect(&e, "d", &["`g99`", "drives no terminal"]);
}

/// The driver pin moved to a net that exists already.
#[test]
fn a_driver_moved_to_an_existing_net() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, _, _, other, ..) = c.flat.unwrap();
        let d = c.flat.unwrap();
        let _ = d;
        let drv = pin_of(&c.before, f_drv(&c.before), "Y");
        t.connect(drv, Some(other)).unwrap();
    })
    .unwrap_err();
    expect(&e, "c", &["driver pin g7/Y", "existing net", "top/other"]);
}

/// The instance `g7` of the flat fixture.
fn f_drv(d: &Design) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.inst_name(i) == "g7")
        .unwrap()
}

/// A pin left without a net.
#[test]
fn a_disconnected_pin() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, _, sinks, ..) = c.flat.unwrap();
        t.connect(pin_of(&c.before, sinks[2], "A"), None).unwrap();
    })
    .unwrap_err();
    expect(&e, "b", &["pin s2/A", "without a net"]);
}

/// Resizes: only a cell with the same pins, functions and sequential behaviour is allowed.
#[test]
fn resizes() {
    for (to, parts) in [
        (
            "BUFXOR",
            &["`bx`", "`BUF1`", "`BUFXOR`", "function of pin `X`"][..],
        ),
        ("INV1", &["`bx`", "`INV1`", "pin maps differ"][..]),
        ("AND2", &["pin counts differ"][..]),
        ("BUF1SEQ", &["sequential behaviour"][..]),
    ] {
        let mut f = flat();
        let e = run_flat(&mut f, |t, c| {
            let (.., bx) = c.flat.unwrap();
            t.set_master(bx, MasterRef::LibCell(cell(&c.libs, to)))
                .unwrap();
        })
        .unwrap_err();
        expect(&e, "e", parts);
    }
    // Another size of the same buffer passes.
    let mut f = flat();
    let v = run_flat(&mut f, |t, c| {
        let (.., bx) = c.flat.unwrap();
        t.set_master(bx, MasterRef::LibCell(cell(&c.libs, "BUF2")))
            .unwrap();
    })
    .unwrap();
    assert_eq!(v.resized, 1);
}

/// A pin added to a cell that was in the design before.
#[test]
fn a_pin_added_to_an_existing_instance() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (_, _, _, _, _, bx) = c.flat.unwrap();
        t.add_pin(bx, "X").unwrap();
    })
    .unwrap_err();
    expect(&e, "a", &["pin was added to the existing instance"]);
}

/// The old net had two drivers; splitting them between two walks must not pass.
#[test]
fn an_old_net_with_two_drivers() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (bus, e1, sb) = c.bus;
        let (top, ..) = c.flat.unwrap();
        let n0 = t.add_net(craft_db::ROOT_SCOPE, "w0", top).unwrap();
        let n1 = t.add_net(craft_db::ROOT_SCOPE, "w1", top).unwrap();
        let b = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "g99",
                top,
                MasterRef::LibCell(cell(&c.libs, "BUF1")),
            )
            .unwrap();
        let (pi, po) = (t.add_pin(b, "A").unwrap(), t.add_pin(b, "X").unwrap());
        t.connect(pi, Some(n0)).unwrap();
        t.connect(po, Some(n1)).unwrap();
        t.connect(pin_of(&c.before, e1, "Y"), Some(n0)).unwrap();
        t.connect(pin_of(&c.before, sb, "A"), Some(n1)).unwrap();
        let _ = bus;
    })
    .unwrap_err();
    expect(&e, "c", &["had 2 drivers", "top/bus"]);
}

/// A three-state buffer is no buffer: it has a pin that the edit would leave open.
#[test]
fn a_three_state_cell_is_no_buffer() {
    let mut f = flat();
    let e = run_flat(&mut f, |t, c| {
        let (buf, _) = c.done.buffers[0];
        t.set_master(buf, MasterRef::LibCell(cell(&c.libs, "BUFTRI")))
            .unwrap();
    })
    .unwrap_err();
    expect(&e, "b", &["BUFTRI", "not a plain buffer"]);
}

/// `Txn::connect` logs a `Connect` even when the net does not change; the check accepts the pin
/// (its old net is its new net), so the build of `rebuffer` may log one without a failure.
#[test]
fn a_no_op_connect_is_accepted_by_verify() {
    let mut f = flat();
    let v = run_flat(&mut f, |t, c| {
        let (_, a, sinks, ..) = c.flat.unwrap();
        // Sink 2 is on `a` already.
        let pin = pin_of(&c.before, sinks[2], "A");
        t.connect(pin, Some(a)).unwrap();
    })
    .unwrap();
    assert_eq!((v.buffers, v.resized), (1, 0));
}

/// A two-input cell `g_two` of the kind `cell_name` on the nets `a` and `other` of the flat
/// design, in the design before the edit.
fn with_two_input_cell(f: &mut Flat, cell_name: &str) -> InstId {
    let libs = f.w.libs.clone();
    let mut t = f.w.db.begin();
    let out = t.add_net(craft_db::ROOT_SCOPE, "two_out", f.top).unwrap();
    let i = inst(
        &libs,
        &mut t,
        f.top,
        "g_two",
        cell_name,
        &[("A", f.a), ("B", f.other), ("X", out)],
    );
    let _ = t.commit("two-input cell");
    i
}

/// Swaps pins `A` and `B` of `i` in the transaction.
fn swap_pins(t: &mut Txn<'_>, before: &Design, i: InstId, a: NetId, b: NetId) {
    t.connect(pin_of(before, i, "A"), Some(b)).unwrap();
    t.connect(pin_of(before, i, "B"), Some(a)).unwrap();
}

/// Two pins of an `AND2` trade their nets: the check reads it from the log as one swap, whose
/// pins its other checks leave out, next to the edit of the buffer.
#[test]
fn a_swap_of_two_symmetric_pins_passes() {
    let mut f = flat();
    let g = with_two_input_cell(&mut f, "AND2");
    let (a, other) = (f.a, f.other);
    let v = run_flat(&mut f, |t, c| swap_pins(t, &c.before, g, a, other)).unwrap();
    assert_eq!((v.buffers, v.moved, v.resized, v.swapped), (1, 2, 0, 1));
}

/// The same trade on a cell whose function is not symmetric in the two pins is `OPT0004`
/// (check g); the mutation that drops the function test of `take_swaps` lets it pass.
#[test]
fn a_swap_of_pins_that_are_not_interchangeable_is_refused() {
    let mut f = flat();
    let g = with_two_input_cell(&mut f, "ANDN2");
    let (a, other) = (f.a, f.other);
    let e = run_flat(&mut f, |t, c| swap_pins(t, &c.before, g, a, other)).unwrap_err();
    expect(&e, "g", &["g_two", "ANDN2", "not symmetric"]);
}

/// The two output pins of a half adder trade their nets: they are no input pins, so the check
/// refuses it (`OPT0004`, check g) whatever their functions; the mutation that drops the
/// direction test of `commutative` lets it pass.
#[test]
fn a_swap_of_two_output_pins_is_refused() {
    let mut f = flat();
    let libs = f.w.libs.clone();
    let (s_net, c_net, g) = {
        let mut t = f.w.db.begin();
        let s_net = t.add_net(craft_db::ROOT_SCOPE, "sum_net", f.top).unwrap();
        let c_net = t.add_net(craft_db::ROOT_SCOPE, "cout_net", f.top).unwrap();
        let g = inst(
            &libs,
            &mut t,
            f.top,
            "g_ha",
            "HA2",
            &[("A", f.a), ("B", f.other), ("SUM", s_net), ("COUT", c_net)],
        );
        let _ = t.commit("half adder");
        (s_net, c_net, g)
    };
    let e = run_flat(&mut f, |t, c| {
        t.connect(pin_of(&c.before, g, "SUM"), Some(c_net)).unwrap();
        t.connect(pin_of(&c.before, g, "COUT"), Some(s_net))
            .unwrap();
    })
    .unwrap_err();
    expect(&e, "g", &["g_ha", "HA2", "not symmetric"]);
}

/// A pin that moves to another net with a different driver and has no partner is no swap: the
/// walk of check (c) still refuses it, next to a good swap.
#[test]
fn a_pin_beside_a_swap_is_still_checked() {
    let mut f = flat();
    let g = with_two_input_cell(&mut f, "AND2");
    let (a, other) = (f.a, f.other);
    let e = run_flat(&mut f, |t, c| {
        swap_pins(t, &c.before, g, a, other);
        let (_, _, sinks, ..) = c.flat.unwrap();
        t.connect(pin_of(&c.before, sinks[2], "A"), Some(other))
            .unwrap();
    })
    .unwrap_err();
    expect(&e, "c", &["pin s2/A moved"]);
}

/// Only one of the two pins moves: it is a move, not a swap.
#[test]
fn one_pin_of_a_cell_moved_to_the_net_of_the_other_is_no_swap() {
    let mut f = flat();
    let g = with_two_input_cell(&mut f, "AND2");
    let other = f.other;
    let e = run_flat(&mut f, |t, c| {
        t.connect(pin_of(&c.before, g, "A"), Some(other)).unwrap();
    })
    .unwrap_err();
    expect(&e, "c", &["g_two/A moved"]);
}
