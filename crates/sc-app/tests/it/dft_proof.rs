//! `synth.check` and `dft.check` with a scan record: the functional-mode check of the stitched
//! netlist and the shift proof of every link (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValue;
use sc_core::id::InstId;
use sc_core::names::NameLookup;
use sc_dft::ScanRecord;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::synth_check::{call, flow_with, proved, registry, rig, stage};

const TOP: &str = "ff_sync_reset";

fn flow(scan: bool) -> (Arc<sc_app::Registry>, Ctx, crate::synth_check::Rig) {
    flow_dont_use(scan, &[])
}

fn flow_dont_use(
    scan: bool,
    dont_use: &[&str],
) -> (Arc<sc_app::Registry>, Ctx, crate::synth_check::Rig) {
    let reg = registry();
    let r = rig();
    let mut c = flow_with(
        &reg,
        &r,
        TOP,
        &[],
        &[
            ("hier.mode", KnobValue::Str("shared".into())),
            (
                "synth.dont_use",
                KnobValue::List(dont_use.iter().map(|s| (*s).to_owned()).collect()),
            ),
        ],
        None,
    );
    for name in ["lower", "dce", "logic_opt"] {
        stage(&reg, &mut c, name, json!({})).unwrap();
    }
    stage(&reg, &mut c, "map", json!({ "scan": scan })).unwrap();
    (reg, c, r)
}

fn go(reg: &sc_app::Registry, c: &mut Ctx, cmd: &str) -> Result<Value, Diagnostic> {
    call(reg, c, cmd, json!({}))
}

fn notes(c: &mut Ctx) -> Vec<(String, String)> {
    c.env
        .events
        .take_sorted()
        .0
        .iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

/// The stage `scan` of `synthesize` with the test port names `ports`.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the params of a test call are a `json!` literal at every call site"
)]
fn insert(reg: &sc_app::Registry, c: &mut Ctx, ports: Value) -> Result<Value, Diagnostic> {
    stage(reg, c, "scan", json!({ "scan": true, "scan_ports": ports }))
}

#[test]
fn synth_check_proves_a_stitched_netlist() {
    let (reg, mut plain, _r) = flow(false);
    let base = proved(go(&reg, &mut plain, "synth.check").unwrap());
    let (reg, mut c, _r2) = flow(true);
    let out = insert(&reg, &mut c, json!({})).unwrap();
    assert!(out["scanned"].as_u64().unwrap() > 0, "{out}");
    let got = proved(go(&reg, &mut c, "synth.check").unwrap());
    // The registers are those of the flow without scan.
    assert_eq!(got["registers"], base["registers"], "{got} {base}");
    assert_eq!(got["outputs_different"], 0);
}

#[test]
fn without_a_record_synth_check_is_as_before() {
    let (reg, mut plain, _r) = flow(false);
    let base = proved(go(&reg, &mut plain, "synth.check").unwrap());
    // Scan cells mapped, no insertion: no record, so the import has no constants and the scan
    // enable pins are tied as the `map` stage leaves them.
    let (reg, mut c, _r2) = flow(true);
    assert!(ScanRecord::of(&c.db.snapshot().design).is_none());
    let _ = notes(&mut c);
    let got = proved(go(&reg, &mut c, "synth.check").unwrap());
    assert_eq!(got["registers"], base["registers"]);
    let n = notes(&mut c);
    assert!(
        n.iter().all(|x| x.0 != "SYN1307" && x.0 != "SYN1308"),
        "{n:?}"
    );
}

#[test]
fn an_inserted_cell_on_a_functional_cone_is_an_error() {
    let (reg, mut c, _r) = flow(true);
    insert(&reg, &mut c, json!({})).unwrap();
    // A cell of the functional logic claimed as added by the insertion.
    let (inst, name) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let libs = d.libs.as_deref().unwrap();
        let i = (0..d.insts.len())
            .map(InstId::new)
            .find(|&i| {
                d.insts.is_alive(i)
                    && matches!(*d.insts.master.get(i.raw()), sc_db::MasterRef::LibCell(m)
                        if libs.master(m).seq.is_none()
                            && libs.master(m).class == sc_db::library::MasterClass::Core
                            && !libs.master(m).name.contains("conb"))
            })
            .unwrap();
        (i, c.db.name(*d.insts.name.get(i.raw())).to_owned())
    };
    let mut rec = ScanRecord::of(&c.db.snapshot().design).unwrap().clone();
    rec.inserted.push(inst);
    rec.inserted.sort_unstable();
    let mut t = c.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("mutate");
    let e = go(&reg, &mut c, "synth.check").unwrap_err();
    let all: Vec<(String, String)> = notes(&mut c);
    let hit = all
        .iter()
        .find(|n| n.0 == "SYN1307")
        .map(|n| n.1.clone())
        .or_else(|| (e.code().as_str() == "SYN1307").then(|| e.message.clone()))
        .unwrap_or_else(|| panic!("{} {} {all:?}", e.code().as_str(), e.message));
    assert!(
        hit.starts_with(&format!(
            "inserted scan cell `{name}` does not resolve in functional mode: an output is not a constant or a wire under the functional constants and is read by "
        )),
        "{hit}"
    );
}

fn dft_check(reg: &sc_app::Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    go(reg, c, "dft.check")
}

#[test]
fn dft_check_proves_every_link_of_a_stitched_chain() {
    let (reg, mut c, _r) = flow(true);
    let ins = insert(&reg, &mut c, json!({})).unwrap();
    let cells = ins["scanned"].as_u64().unwrap();
    let _ = notes(&mut c);
    let out = dft_check(&reg, &mut c).unwrap();
    // One more link than cells in each chain.
    let chains = ins["chains"].as_array().unwrap().len() as u64;
    assert_eq!(out["links"].as_u64().unwrap(), cells + chains, "{out}");
    assert_eq!(out["links_proved"], out["links"], "{out}");
    assert_eq!(out["links_undecided"], 0);
}

#[test]
fn dft_check_fails_a_cut_link_and_names_chain_and_position() {
    let (reg, mut c, _r) = flow(true);
    insert(&reg, &mut c, json!({})).unwrap();
    // The scan in pin of the second cell of the first chain moves onto a functional net.
    let (pin, net) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let rec = ScanRecord::of(d).unwrap();
        let pin = rec.chains[0].cells[1].si;
        let net = (0..d.nets.len())
            .map(sc_core::id::NetId::new)
            .find(|&n| {
                d.nets.is_alive(n)
                    && d.name(*d.nets.name.get(n.raw())) == "d"
                    && d.nets.bit_of(n) == Some(0)
            })
            .unwrap();
        (pin, net)
    };
    let mut t = c.db.begin();
    t.connect(pin, Some(net)).unwrap();
    let _ = t.commit("cut");
    let _ = notes(&mut c);
    let e = dft_check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "DFT0046");
    assert!(
        e.message.starts_with("chain `chain0`: the scan data does not pass the link as recorded at 1 position (counted from 0): 1 ("),
        "{}",
        e.message
    );
}

/// Puts the cells of `chain` (`(cell, output pin)`, input pin `A`) in series on the net that the
/// pin `pin` reads: the pin then reads the output of the last cell.
fn buffer_pin(c: &mut Ctx, pin: sc_core::id::PinId, chain: &[(&str, &str)]) {
    let (inst, old, name) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let inst = *d.pins.inst.get(pin.raw());
        let name = format!(
            "lk{}_{}",
            pin.raw(),
            c.db.name(*d.insts.name.get(inst.raw()))
        );
        (inst, d.pins.net.get(pin.raw()).unwrap(), name)
    };
    let mut t = c.db.begin();
    let parent = *t.design().insts.parent.get(inst.raw());
    let mut net = old;
    for (k, (cell, out)) in chain.iter().enumerate() {
        let onet = t.add_net(&format!("{name}_{k}_o"), parent).unwrap();
        let lc = t.design().libs.as_deref().unwrap().cell(cell).unwrap();
        let i = t
            .add_inst(
                &format!("{name}_{k}"),
                parent,
                sc_db::MasterRef::LibCell(lc),
            )
            .unwrap();
        let a = t.add_pin(i, "A").unwrap();
        t.connect(a, Some(net)).unwrap();
        let x = t.add_pin(i, out).unwrap();
        t.connect(x, Some(onet)).unwrap();
        t.place(
            i,
            sc_core::geom::Point { x: 0, y: 0 },
            sc_core::geom::Orient::N,
            sc_db::PlaceStatus::Unplaced,
        )
        .unwrap();
        net = onet;
    }
    t.connect(pin, Some(net)).unwrap();
    let _ = t.commit("buffer");
}

const BUF: (&str, &str) = ("sky130_fd_sc_hd__buf_1", "X");
const INV: (&str, &str) = ("sky130_fd_sc_hd__inv_1", "Y");

/// Both checks of a stitched design after `edit`: `synth.check` and the shift proof prove.
fn proves_after(edit: impl FnOnce(&mut Ctx)) {
    let (reg, mut c, _r) = flow(true);
    insert(&reg, &mut c, json!({})).unwrap();
    edit(&mut c);
    let _ = notes(&mut c);
    let got = proved(go(&reg, &mut c, "synth.check").unwrap());
    assert_eq!(got["outputs_different"], 0, "{got}");
    let out = dft_check(&reg, &mut c).unwrap();
    assert_eq!(out["links_proved"], out["links"], "{out}");
    assert_eq!(out["links_undecided"], 0, "{out}");
}

fn si_pins(c: &Ctx) -> Vec<sc_core::id::PinId> {
    let snap = c.db.snapshot();
    let rec = ScanRecord::of(&snap.design).unwrap();
    rec.chains
        .iter()
        .flat_map(|ch| ch.cells.iter().map(|x| x.si))
        .collect()
}

#[test]
fn synth_check_proves_a_stitched_netlist_with_a_buffered_scan_link() {
    proves_after(|c| {
        for p in si_pins(c) {
            buffer_pin(c, p, &[BUF]);
        }
    });
}

#[test]
fn synth_check_proves_a_stitched_netlist_with_an_inverter_pair_on_a_link() {
    proves_after(|c| {
        for p in si_pins(c) {
            buffer_pin(c, p, &[INV, INV]);
        }
    });
}

#[test]
fn synth_check_proves_with_a_buffered_scan_enable() {
    proves_after(|c| {
        // Every reader of the scan enable port reads it through a buffer.
        let pins: Vec<sc_core::id::PinId> = {
            let snap = c.db.snapshot();
            let d = &snap.design;
            let rec = ScanRecord::of(d).unwrap();
            let se = d.ports.net_of(rec.ports.scan_enable).unwrap();
            (0..d.pins.len())
                .map(sc_core::id::PinId::new)
                .filter(|&p| {
                    *d.pins.alive.get(p.raw())
                        && d.insts.is_alive(*d.pins.inst.get(p.raw()))
                        && *d.pins.net.get(p.raw()) == Some(se)
                })
                .collect()
        };
        assert!(!pins.is_empty());
        for p in pins {
            buffer_pin(c, p, &[BUF]);
        }
    });
}

/// The parameters that share the scan enable (`rst`), a scan in (`d[0]`) and a scan out (`q[0]`)
/// of the one chain with functional ports, under the created test mode port `tm`.
fn shared_params() -> Value {
    json!({
        "test_mode": "tm",
        "shared_scan_enable": "rst",
        "shared_scan_in": ["d[0]"],
        "shared_scan_out": ["q[0]"],
    })
}

#[test]
fn a_shared_scan_enable_is_proved_by_synth_check_and_dft_check() {
    let (reg, mut c, _r) = flow(true);
    let before = c.db.snapshot().design.ports.len();
    let out = insert(&reg, &mut c, shared_params()).unwrap();
    assert_eq!(out["scan_enable"], "rst", "{out}");
    assert_eq!(out["scan_enable_shared"], true, "{out}");
    assert_eq!(out["test_mode"], "tm", "{out}");
    // The test mode is the only port added.
    assert_eq!(out["ports_created"], json!(["tm"]), "{out}");
    assert_eq!(c.db.snapshot().design.ports.len(), before + 1);
    let chk = go(&reg, &mut c, "dft.check").unwrap();
    assert_eq!(chk["links_proved"], chk["links"], "{chk}");
    let got = proved(go(&reg, &mut c, "synth.check").unwrap());
    assert_eq!(got["outputs_different"], 0, "{got}");
    // The test mode is held at 0 on the netlist side only: the golden side has no such port.
    assert_eq!(got["held_test_ports"], json!([]), "{got}");
}

#[test]
fn a_shared_scan_enable_without_test_mode_is_dft0060() {
    let (reg, mut c, _r) = flow(true);
    let e = insert(&reg, &mut c, json!({ "shared_scan_enable": "rst" })).unwrap_err();
    assert_eq!(e.code().as_str(), "DFT0060", "{}", e.message);
}
