//! The STIL test protocol of a scan record: the mapping to the `sc-stil` model.
//!
//! The protocol is the hand-off to a tool that makes test patterns. It holds
//!
//! - the signals: every port bit of the top module, with its direction;
//! - the scan structures: per chain its length, scan in, scan out, scan enable, clock and cells in
//!   order and the inversion on the chain (IEEE 1450-1999 `ScanStructures`: `!` is inverted
//!   data between the cell before and the cell): a cell whose scan out is the complement of its
//!   state puts a `!` on the cell after it, a cell whose state is the complement of its scan in
//!   (`next_state : "!D"`) puts one on itself, two on one cell cancel, and `ScanInversion` is the
//!   parity of all inversions. The scan out function of the library cell says which part of the
//!   recorded inversion of a cell is behind its state; a scan out pin whose function is not the
//!   state or its complement is an error;
//! - the timing: one waveform table of the period of [`StilOpts`]; a vector applies the inputs at
//!   time 0, compares the outputs at a quarter of the period, and a clock pulses from half to
//!   three quarters of the period (integer picoseconds, rounded down);
//! - the macro `test_setup`: every scan clock 0, the scan enable 0, the test mode and every held
//!   port at its shift value (an asynchronous reset at its inactive level);
//! - the procedure `load_unload`: the scan enable 1, the held ports that differ in capture back
//!   at their shift value, then a `Shift` vector in which all scan in and scan out groups take
//!   the scan data and every scan clock of the record pulses;
//! - the signal groups `_pi` (all inputs), `_po` (all outputs), `_si` and `_so`; the names `_pi`
//!   and `_po` are a convention of the written subset, not keywords of the standard;
//! - one procedure `capture_<clock>` per clock: force `_pi`, compare `_po`, then the scan enable
//!   0, every held port at its capture value and one pulse of that clock; and `capture` as well
//!   when the record has one clock.
//!
//! No pattern is written. Held ports that are not in the record (a port the design never reads)
//! are not in the protocol; a test mode port is held at 1 in `test_setup` and left alone after.
//!
//! The map is linear in the size of the record plus the design's module index (`Model`, built in
//! parallel); it is serial and edit-sized apart from that.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::id::PortId;
use sc_core::names::NameLookup;
use sc_db::{Design, PortDir};
use sc_stil::{Assign, Block, Dir, Protocol, ScanCell, ScanChain, Signal, Timing, Value, Vector};

use crate::codes::{
    CHAIN_CELL_GONE, CHAIN_PIN_GONE, NO_LIBRARY, NO_TOP, PORT_GONE, SCAN_OUT_NOT_STATE,
};
use crate::record::{ChainCell, GONE, ScanEnd, ScanRecord};
use crate::rules::model::Model;

/// The name of the macro that puts the design in test mode.
pub const TEST_SETUP: &str = "test_setup";
/// The name of the procedure that shifts the chains.
pub const LOAD_UNLOAD: &str = "load_unload";
/// The name of the one waveform table.
pub const TABLE: &str = "_default_WFT_";

/// What the protocol is told besides the design and the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StilOpts {
    /// The period of a vector in picoseconds, at least 4.
    pub period_ps: u64,
}

/// Whether the scan out pin of the cell `x` at position `pos` of the chain `chain` shows the
/// complement of the state (`QN = IQN` of a cell whose state is `IQN` shows the state), from the
/// function of the pin in the library.
///
/// # Errors
/// `DFT0002` for a scan out pin that is gone, and `DFT0062` for a cell that is no library cell,
/// a pin its library cell does not have, or a pin whose function is not the state or its
/// complement.
fn behind_state(
    design: &Design,
    model: &Model<'_>,
    chain: &str,
    pos: usize,
    x: &ChainCell,
) -> Result<bool, Diagnostic> {
    let so = x.so.raw();
    let cell = || {
        let row = model.row_of(*design.insts.parent.get(x.inst.raw()));
        row.map_or_else(
            || design.name(*design.insts.name.get(x.inst.raw())).to_owned(),
            |r| model.full_name(r, x.inst),
        )
    };
    if so == GONE
        || so >= design.pins.len()
        || !*design.pins.alive.get(so)
        || *design.pins.inst.get(so) != x.inst
    {
        return Err(Diagnostic::new(
            CHAIN_PIN_GONE,
            format!(
                "chain `{chain}`, position {pos}: the scan out pin of `{}` is gone",
                cell()
            ),
        ));
    }
    let name = design.name(*design.pins.port.get(so));
    let not_state = |why: &str| {
        Diagnostic::new(
            SCAN_OUT_NOT_STATE,
            format!(
                "chain `{chain}`, position {pos}: the scan out pin `{name}` of `{}` {why}, so the protocol cannot say whether the cell inverts in front of its state or behind it",
                cell()
            ),
        )
    };
    let Some(master) = model.master(x.inst) else {
        return Err(not_state("is on no library cell"));
    };
    let Some(pin) = master.pins.iter().find(|p| p.name == name) else {
        return Err(not_state("is not a pin of its library cell"));
    };
    let Some(f) = &pin.function else {
        return Err(not_state("has no function"));
    };
    f.state_inversion()
        .ok_or_else(|| not_state("shows neither the state nor its complement"))
}

fn set(target: &str, value: Value) -> Assign {
    Assign {
        target: target.to_owned(),
        value,
    }
}

fn bit(b: bool) -> Value {
    if b { Value::One } else { Value::Zero }
}

/// The STIL protocol of `rec`.
///
/// # Errors
/// `DFT0017` and `DFT0018` for a design with no top module or no library set, `DFT0001` for a
/// chain cell that is gone, `DFT0002` for a scan out pin that is gone, `DFT0003` for a port of
/// the record that is gone and `DFT0062` for a scan out pin that does not show the state of its
/// library cell or its complement.
#[allow(
    clippy::too_many_lines,
    reason = "the blocks of the protocol in the order they are written"
)]
pub fn protocol(
    design: &Design,
    rec: &ScanRecord,
    opts: &StilOpts,
) -> Result<Protocol, Diagnostic> {
    let top = design
        .top
        .ok_or_else(|| Diagnostic::new(NO_TOP, "the design has no top module"))?;
    let libs = design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            NO_LIBRARY,
            "the design holds no library set: run `lib.load` first",
        )
    })?;
    let ports: Vec<u32> = design.module_ports(top);
    let port_name = |p: PortId| -> Result<String, Diagnostic> {
        if ports.binary_search(&p.raw()).is_err() {
            return Err(Diagnostic::new(
                PORT_GONE,
                format!(
                    "port row {} of the record is not a port of the top module",
                    p.raw()
                ),
            ));
        }
        Ok(design.port_names(p.raw()).0)
    };
    let signals: Vec<Signal> = ports
        .iter()
        .map(|&p| Signal {
            name: design.port_names(p).0,
            dir: match *design.ports.dir.get(p) {
                PortDir::Input => Dir::In,
                PortDir::Output => Dir::Out,
                PortDir::Inout => Dir::InOut,
            },
        })
        .collect();

    let end_port = |e: ScanEnd| match e {
        ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. } => p,
    };
    let model = Model::new(design, libs, top)?;
    let scan_en = port_name(rec.ports.scan_enable)?;
    let mut clocks: BTreeSet<String> = BTreeSet::new();
    let mut chains = Vec::new();
    for c in &rec.chains {
        let clock = port_name(c.domain.clock)?;
        clocks.insert(clock.clone());
        let mut cells = Vec::with_capacity(c.cells.len());
        for (k, x) in c.cells.iter().enumerate() {
            let row = (!x.is_gone()
                && x.inst.raw() < design.insts.len()
                && design.insts.is_alive(x.inst))
            .then(|| model.row_of(*design.insts.parent.get(x.inst.raw())))
            .flatten()
            .ok_or_else(|| {
                Diagnostic::new(
                    CHAIN_CELL_GONE,
                    format!("chain `{}`, position {k}: the cell is gone", c.name),
                )
            })?;
            // The record has the inversion from the scan in to the scan out of the cell; the
            // scan out function says how much of it is behind the state.
            let behind = behind_state(design, &model, &c.name, k, x)?;
            cells.push(ScanCell {
                name: model.full_name(row, x.inst),
                inverted: behind,
                input_inverted: x.inverted != behind,
            });
        }
        chains.push(ScanChain {
            name: c.name.clone(),
            scan_in: port_name(end_port(c.scan_in))?,
            scan_out: port_name(end_port(c.scan_out))?,
            scan_enable: scan_en.clone(),
            master_clocks: vec![clock],
            cells,
        });
    }
    let clocks: Vec<String> = clocks.into_iter().collect();

    // The ports held in test: the test mode and the held ports, with their value in shift and in
    // capture.
    let mut held: Vec<(String, bool, bool)> = Vec::new();
    if let Some(t) = rec.ports.test_mode {
        held.push((port_name(t)?, true, true));
    }
    for (p, v) in &rec.ports.held {
        held.push((port_name(*p)?, v.shift, v.capture.unwrap_or(v.shift)));
    }
    held.sort();

    let zero_clocks = || -> Vec<Assign> { clocks.iter().map(|c| set(c, Value::Zero)).collect() };

    // `test_setup`: the design in test mode, the chains not shifting.
    let mut setup = vec![set(&scan_en, Value::Zero)];
    setup.extend(held.iter().map(|(n, s, _)| set(n, bit(*s))));
    let test_setup = Block {
        name: TEST_SETUP.to_owned(),
        condition: zero_clocks(),
        vectors: vec![Vector {
            shift: false,
            assigns: setup,
        }],
    };

    // `load_unload`: shift enable, held ports back at their shift value, all scan clocks pulse
    // in one vector.
    let mut enter = vec![set(&scan_en, Value::One)];
    enter.extend(
        held.iter()
            .filter(|(_, s, c)| s != c)
            .map(|(n, s, _)| set(n, bit(*s))),
    );
    let mut shift = vec![set("_si", Value::Scan), set("_so", Value::Scan)];
    shift.extend(clocks.iter().map(|c| set(c, Value::Pulse)));
    let load_unload = Block {
        name: LOAD_UNLOAD.to_owned(),
        condition: zero_clocks(),
        vectors: vec![
            Vector {
                shift: false,
                assigns: enter,
            },
            Vector {
                shift: true,
                assigns: shift,
            },
        ],
    };

    // `capture_<clock>`: force the inputs, compare the outputs, then shift enable 0, the held
    // ports at their capture value and one pulse of the clock.
    let capture = |name: String, clock: &str| -> Block {
        let mut v = vec![set(&scan_en, Value::Zero), set(clock, Value::Pulse)];
        v.extend(held.iter().map(|(n, _, c)| set(n, bit(*c))));
        Block {
            name,
            condition: zero_clocks(),
            vectors: vec![
                Vector {
                    shift: false,
                    assigns: vec![set("_pi", Value::Scan), set("_po", Value::Scan)],
                },
                Vector {
                    shift: false,
                    assigns: v,
                },
            ],
        }
    };
    let mut procedures = vec![load_unload];
    for c in &clocks {
        procedures.push(capture(format!("capture_{c}"), c));
    }
    if let [only] = clocks.as_slice() {
        procedures.push(capture("capture".to_owned(), only));
    }

    let top_name = design.names.get(design.modules.name.get(top.raw()).raw());
    let t = opts.period_ps;
    Ok(Protocol {
        title: format!("scan protocol of {top_name}"),
        signals,
        timing: Timing {
            table: TABLE.to_owned(),
            period_ps: t,
            strobe_ps: t / 4,
            rise_ps: t / 2,
            fall_ps: t.saturating_mul(3) / 4,
            clocks,
        },
        chains,
        macros: vec![test_setup],
        procedures,
    }
    .canonical())
}
