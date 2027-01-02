//! Check (h) of `verify`: an output port of the top bound to another net. Each mutation of the
//! good edit breaks one condition and is `OPT0004` with the check and the reason.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::id::{NetId, PortId};
use craft_db::{PortDir, Txn};
use sc_opt::{Hier, Verified, verify};

use crate::common::{World, inst};

/// The top `i -> d -> n -> o` and a second driver `e` on `m`.
struct Ports {
    w: World,
    n: NetId,
    m: NetId,
    o: PortId,
    i: PortId,
}

fn ports() -> Ports {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net_in = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    let m = t.add_net(craft_db::ROOT_SCOPE, "m", top).unwrap();
    let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
    t.connect_port(i, Some(net_in)).unwrap();
    let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
    t.connect_port(o, Some(n)).unwrap();
    inst(
        &w.libs,
        &mut t,
        top,
        "d",
        "INV1",
        &[("A", net_in), ("Y", n)],
    );
    inst(
        &w.libs,
        &mut t,
        top,
        "e",
        "INV1",
        &[("A", net_in), ("Y", m)],
    );
    let _ = t.commit("ports");
    Ports { w, n, m, o, i }
}

/// Puts a buffer that reads `from` and drives a new net, lets `mutate` act on the new net and
/// the transaction, and verifies.
fn run(
    p: &mut Ports,
    from: NetId,
    mutate: impl FnOnce(&mut Txn<'_>, NetId),
) -> Result<Verified, Diagnostic> {
    let libs = p.w.libs.clone();
    let before = p.w.db.snapshot().design;
    let hier = Hier::new(&before, &libs).unwrap();
    let top = before.top.unwrap();
    let mut t = p.w.db.begin();
    let nn = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    inst(&libs, &mut t, top, "g0", "BUF1", &[("A", from), ("X", nn)]);
    mutate(&mut t, nn);
    verify(&hier, &t)
}

fn expect(e: &Diagnostic, check: &str, part: &str) {
    assert_eq!(e.code().as_str(), "OPT0004", "{}", e.message);
    assert_eq!(e.payload["check"], check, "{}", e.message);
    assert!(e.message.contains(part), "`{part}` not in: {}", e.message);
}

#[test]
fn a_port_behind_a_new_buffer_of_its_driver_passes() {
    let mut p = ports();
    let (n, o) = (p.n, p.o);
    let v = run(&mut p, n, |t, nn| t.connect_port(o, Some(nn)).unwrap()).unwrap();
    assert_eq!((v.buffers, v.moved), (1, 1));
}

#[test]
fn an_input_port_that_moves_is_refused() {
    let mut p = ports();
    let (n, i) = (p.n, p.i);
    let e = run(&mut p, n, |t, nn| t.connect_port(i, Some(nn)).unwrap()).unwrap_err();
    expect(&e, "h", "no output port of the top module");
}

#[test]
fn a_port_that_is_unbound_is_refused() {
    let mut p = ports();
    let (n, o) = (p.n, p.o);
    let e = run(&mut p, n, |t, _| t.connect_port(o, None).unwrap()).unwrap_err();
    expect(&e, "h", "bound or unbound, not moved");
}

#[test]
fn a_port_that_moves_to_an_existing_net_is_refused() {
    let mut p = ports();
    let (n, o, m) = (p.n, p.o, p.m);
    let e = run(&mut p, n, |t, _| t.connect_port(o, Some(m)).unwrap()).unwrap_err();
    expect(&e, "h", "not to a new net");
}

#[test]
fn a_port_behind_a_buffer_of_another_driver_is_refused() {
    // The buffer reads `m`, driven by `e`; the port was on `n`, driven by `d`.
    let mut p = ports();
    let (m, o) = (p.m, p.o);
    let e = run(&mut p, m, |t, nn| t.connect_port(o, Some(nn)).unwrap()).unwrap_err();
    expect(&e, "c", "which was not on its old net");
}

#[test]
fn a_buffer_that_drives_no_terminal_is_refused() {
    let mut p = ports();
    let n = p.n;
    let e = run(&mut p, n, |_, _| {}).unwrap_err();
    expect(&e, "d", "drives no terminal");
}
