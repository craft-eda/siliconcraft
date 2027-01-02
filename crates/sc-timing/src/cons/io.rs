//! Input and output delays, port loads, driving cells and input transitions.
//!
//! Without `-add_delay` a new I/O delay replaces the earlier ones of the same port, direction,
//! minimum or maximum, and rise or fall; with it, delays of other clocks or clock edges stay
//! next to it (`-add_delay` is in SDC 2.2 p21 and p23).
//! `-clock_fall` refers the delay to the falling edge of the clock.

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic};
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::constraints::{Constraint, IoDir, LoadKind, MinMax, ObjSpec, RiseFall, SrcSpan};
use craft_db::library::PinDirection;

use super::query::{Obj, Want};
use super::units::span;
use super::{Cx, IoDelay, PortDrive, PortSlew, Resolved, els, rfs};
use crate::codes::{
    DRIVE_NO_SLEW, DRIVING_CELL_UNKNOWN, DRIVING_PIN_UNCLEAR, INVARIANT, LIB_PIN_UNKNOWN,
    LOAD_NOT_PIN, PORT_DIRECTION, PORT_NO_LOAD, PORT_NO_SLEW, REF_PIN_COUNT, REF_PIN_VIRTUAL,
};
use crate::delay::PackedLib;
use crate::source::{ObjRef, ObjectIndex, PinKind, QueryKind};
use crate::types::{ClockId, El, Rf, VertexId};

/// How many names a summary note lists.
const LISTED: usize = 5;

/// The I/O state while commands are resolved.
#[derive(Default)]
pub(super) struct IoState {
    /// `(is output, port, early/late, rise/fall, clock, falling clock edge)` to the delay.
    delays: BTreeMap<(bool, VertexId, El, Rf, ClockId, bool), Delay>,
    slew: BTreeMap<(VertexId, Rf, El), f64>,
    drive: BTreeMap<(VertexId, Rf, El), (DriveArc, [f64; 2])>,
    /// The `[min, max]` load of a port, and whether each was set.
    load: BTreeMap<VertexId, ([f64; 2], [bool; 2])>,
}

/// What one I/O delay command gives a port, besides the key.
#[derive(Clone, Copy)]
struct Delay {
    value: f64,
    source_included: bool,
    network_included: bool,
    ref_pin: Option<VertexId>,
}

/// The options of `set_input_delay` and `set_output_delay` that decide which latency of the
/// clock the delay is relative to.
pub(super) struct IoLatencyOpts<'a> {
    /// `-source_latency_included`.
    pub(super) source_included: bool,
    /// `-network_latency_included`.
    pub(super) network_included: bool,
    /// `-reference_pin`.
    pub(super) reference_pin: Option<&'a ObjSpec>,
}

/// The cell and pins a `set_driving_cell` names.
pub(super) struct DrivingCell<'a> {
    pub(super) lib_cell: &'a str,
    pub(super) library: Option<&'a str>,
    pub(super) pin: Option<&'a str>,
    pub(super) from_pin: Option<&'a str>,
}

/// The capacitance in fF of the pin `library/cell/pin`. The error is what is wrong.
pub(super) fn lib_pin_cap(
    libs: Option<&LibSet>,
    lib: &PackedLib,
    text: &str,
    mm: MinMax,
) -> Result<f64, String> {
    let Ok(parts) = craft_core::hier_name::parse(craft_core::hier_name::Form::Flat, text) else {
        return Err("write the library pin as `library/cell/pin`".to_owned());
    };
    let [library, cell, pin] = parts[..] else {
        return Err("write the library pin as `library/cell/pin`".to_owned());
    };
    let libs = libs.ok_or_else(|| "the design has no libraries".to_owned())?;
    // The cell of the library the command names: another library may have a cell of the same
    // name.
    let Some(id) = libs.cell_in(library, cell) else {
        return Err(match libs.cell(cell) {
            Some(other) => {
                let have = &libs.libs[libs.lib_of(other).0].library.name;
                format!("cell `{cell}` is in library `{have}`, not in `{library}`")
            }
            None => format!("no library cell `{cell}`"),
        });
    };
    let m = libs.master(id);
    let i = m
        .pins
        .iter()
        .position(|p| p.name == pin)
        .ok_or_else(|| format!("cell `{cell}` has no pin `{pin}`"))?;
    let i = u16::try_from(i).map_err(|_| format!("cell `{cell}` has too many pins"))?;
    let (r, f) = (
        lib.pin_cap_ff(id, i, Rf::Rise),
        lib.pin_cap_ff(id, i, Rf::Fall),
    );
    Ok(if mm == MinMax::Min {
        r.min(f)
    } else {
        r.max(f)
    })
}

/// A library cell with the pin indices of an arc from `from_pin` to `to_pin`.
type DriveArc = (LibCellId, u16, u16);

/// The arc a driving cell names: the library cell, the pin of the arc's input and the pin of
/// its output. The pins default to the only output of the cell and the only input with an arc
/// to it. The error is the code and the message of what is wrong.
fn drive_arc(
    libs: Option<&LibSet>,
    lib: &PackedLib,
    cell: &DrivingCell<'_>,
) -> Result<DriveArc, (Code, String)> {
    let name = cell.lib_cell;
    let unknown = |why: String| (DRIVING_CELL_UNKNOWN, why);
    let libs =
        libs.ok_or_else(|| unknown(format!("cell `{name}`: the design has no libraries")))?;
    let id = match cell.library {
        Some(l) => match libs.cell_in(l, name) {
            Some(id) => id,
            None => {
                return Err(unknown(match libs.cell(name) {
                    Some(other) => {
                        let have = &libs.libs[libs.lib_of(other).0].library.name;
                        format!("cell `{name}` is in library `{have}`, not in `{l}`")
                    }
                    None => format!("no library cell `{name}`"),
                }));
            }
        },
        None => libs
            .cell(name)
            .ok_or_else(|| unknown(format!("no library cell `{name}`")))?,
    };
    let m = libs.master(id);
    let index_of = |pin: &str| {
        m.pins
            .iter()
            .position(|p| p.name == pin)
            .ok_or_else(|| unknown(format!("cell `{name}` has no pin `{pin}`")))
    };
    let to = if let Some(n) = cell.pin {
        index_of(n)?
    } else {
        let outs: Vec<usize> = (0..m.pins.len())
            .filter(|&i| m.pins[i].direction == PinDirection::Output)
            .collect();
        if outs.len() != 1 {
            let names: Vec<&str> = outs.iter().map(|&i| m.pins[i].name.as_str()).collect();
            return Err((
                DRIVING_PIN_UNCLEAR,
                format!(
                    "cell `{name}` has {} outputs ({}); add `-pin`",
                    outs.len(),
                    names.join(", ")
                ),
            ));
        }
        outs[0]
    };
    let to_pin =
        u16::try_from(to).map_err(|_| unknown(format!("cell `{name}` has too many pins")))?;
    let mut from: Vec<u16> = lib
        .arcs_of(id)
        .iter()
        .filter(|a| a.to_pin == to_pin && (a.has_delay(Rf::Rise) || a.has_delay(Rf::Fall)))
        .map(|a| a.from_pin)
        .collect();
    from.sort_unstable();
    from.dedup();
    let out = &m.pins[to].name;
    let from_pin = if let Some(n) = cell.from_pin {
        let i = index_of(n)?;
        if !from.iter().any(|&a| usize::from(a) == i) {
            return Err(unknown(format!(
                "cell `{name}` has no arc from `{n}` to `{out}`"
            )));
        }
        u16::try_from(i).map_err(|_| unknown(format!("cell `{name}` has too many pins")))?
    } else {
        match from.as_slice() {
            [one] => *one,
            [] => return Err(unknown(format!("cell `{name}` has no arc to `{out}`"))),
            many => {
                let names: Vec<&str> = many
                    .iter()
                    .map(|&i| m.pins[usize::from(i)].name.as_str())
                    .collect();
                return Err((
                    DRIVING_PIN_UNCLEAR,
                    format!(
                        "cell `{name}` has arcs to `{out}` from {}; add `-from_pin`",
                        names.join(", ")
                    ),
                ));
            }
        }
    };
    Ok((id, from_pin, to_pin))
}

/// What a command needs of the direction of a port.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Input,
    Output,
}

impl Cx<'_> {
    /// The vertex of a port object, after the direction check.
    fn port_vertex(
        &mut self,
        o: Obj,
        need: Need,
        cmd: &str,
        file: u32,
        at: SrcSpan,
    ) -> Option<VertexId> {
        let Obj::Src(ObjRef::Port(p)) = o else {
            return None;
        };
        let name = self.src.name(ObjRef::Port(p));
        let kind = self.src.port_kind(p);
        let fits = matches!(
            (need, kind),
            (Need::Input, Some(PinKind::InPort | PinKind::InOutPort))
                | (Need::Output, Some(PinKind::OutPort | PinKind::InOutPort))
        );
        let loc = span(self.cons, file, at);
        if !fits {
            let (is, wants) = match need {
                Need::Input => ("an output port", "an input"),
                Need::Output => ("an input port", "an output"),
            };
            let is = if kind == Some(PinKind::OutPort) || kind == Some(PinKind::InPort) {
                is
            } else {
                "not a port with a direction"
            };
            self.diags.push(
                Diagnostic::new(
                    PORT_DIRECTION,
                    format!("{cmd}: port `{name}` is {is}; the command needs {wants} port"),
                )
                .at(loc),
            );
            return None;
        }
        // The paths that drive a split bidirectional port end at a vertex of their own.
        let found = match (need, kind) {
            (Need::Output, Some(PinKind::InOutPort)) => {
                self.g().end_vertex(p).or_else(|| self.g().vertex(p))
            }
            _ => self.g().vertex(p),
        };
        let Some(v) = found else {
            self.diags.push(
                Diagnostic::new(
                    INVARIANT,
                    format!("port `{name}` has no vertex in the graph"),
                )
                .at(loc),
            );
            return None;
        };
        Some(VertexId(v))
    }

    /// The vertices of the ports in `specs`, or `None` after a diagnostic.
    fn ports(
        &mut self,
        specs: &[ObjSpec],
        need: Need,
        cmd: &str,
        k: &Constraint,
        tiers: &[&[Want]],
    ) -> Option<Vec<(Obj, Option<VertexId>)>> {
        let objs = self.object_list(specs, k.file, &format!("{cmd} port list"), tiers)?;
        let mut out = Vec::new();
        let mut ok = true;
        for o in objs {
            if o.want() == Want::Port {
                match self.port_vertex(o, need, cmd, k.file, k.at) {
                    Some(v) => out.push((o, Some(v))),
                    None => ok = false,
                }
            } else {
                out.push((o, None));
            }
        }
        ok.then_some(out)
    }

    /// `set_input_delay` and `set_output_delay`.
    #[allow(clippy::too_many_arguments, reason = "the fields of one command")]
    pub(super) fn io_delay(
        &mut self,
        k: &Constraint,
        dir: IoDir,
        value: f64,
        clock: Option<&ObjSpec>,
        clock_fall: bool,
        add_delay: bool,
        lat: &IoLatencyOpts<'_>,
        rf: RiseFall,
        mm: MinMax,
        port_specs: &[ObjSpec],
    ) {
        let (cmd, need) = match dir {
            IoDir::Input => ("set_input_delay", Need::Input),
            IoDir::Output => ("set_output_delay", Need::Output),
        };
        let Some(clock) = clock else {
            self.diags.push(
                Diagnostic::new(
                    INVARIANT,
                    format!("{cmd} has no clock; the SDC reader refuses that (SDC0010)"),
                )
                .at(span(self.cons, k.file, k.at)),
            );
            return;
        };
        let ps = self.ps(value, k.file, k.at);
        let clocks = self.object_list(
            std::slice::from_ref(clock),
            k.file,
            &format!("{cmd} -clock"),
            &[&[Want::Clock]],
        );
        let ports = self.ports(port_specs, need, cmd, k, &[&[Want::Port]]);
        let (Some(ps), Some(clocks), Some(ports)) = (ps, clocks, ports) else {
            return;
        };
        let mut ref_pin = None;
        if let Some(spec) = lat.reference_pin {
            let objs = self.object_list(
                std::slice::from_ref(spec),
                k.file,
                &format!("{cmd} -reference_pin"),
                &[&[Want::Port, Want::Pin]],
            );
            let Some(objs) = objs else { return };
            let [o] = objs.as_slice() else {
                self.diags.push(
                    Diagnostic::new(
                        REF_PIN_COUNT,
                        format!("{cmd}: `-reference_pin` names {} objects", objs.len()),
                    )
                    .at(span(self.cons, k.file, k.at)),
                );
                return;
            };
            let Some(v) = self.vertex_of(*o, k) else {
                return;
            };
            // A virtual clock has no network, so it has no arrival at a pin.
            let virtual_clock = clocks.iter().any(|c| {
                matches!(c, Obj::Clock(c) if self.clocks.get(c.0 as usize)
                    .is_some_and(|c| c.sources.is_empty() && c.generated.is_none()))
            });
            if virtual_clock {
                self.diags.push(
                    Diagnostic::new(
                        REF_PIN_VIRTUAL,
                        format!("{cmd}: `-reference_pin` with a clock that has no source"),
                    )
                    .at(span(self.cons, k.file, k.at)),
                );
                return;
            }
            ref_pin = Some(v);
        }
        let delay = Delay {
            value: ps,
            source_included: lat.source_included,
            network_included: lat.network_included,
            ref_pin,
        };
        let is_out = dir == IoDir::Output;
        for (_, v) in ports {
            let Some(v) = v else { continue };
            for &r in rfs(rf) {
                for &e in els(mm) {
                    if !add_delay {
                        let lo = (is_out, v, e, r, ClockId(0), false);
                        let hi = (is_out, v, e, r, ClockId(u32::MAX), true);
                        let old: Vec<_> = self.io.delays.range(lo..=hi).map(|(k, _)| *k).collect();
                        for key in old {
                            self.io.delays.remove(&key);
                        }
                    }
                    for c in &clocks {
                        let Obj::Clock(c) = *c else { continue };
                        self.io
                            .delays
                            .insert((is_out, v, e, r, c, clock_fall), delay);
                    }
                }
            }
        }
    }

    /// `set_load`.
    pub(super) fn set_load(
        &mut self,
        k: &Constraint,
        value: f64,
        mm: MinMax,
        kind: LoadKind,
        specs: &[ObjSpec],
    ) {
        let ff = self.ff(value, k.file, k.at);
        self.set_load_ff(k, ff, mm, kind, specs);
    }

    /// `set_load` with the capacitance of a library pin (`load_of library/cell/pin`): the larger
    /// of the rise and the fall capacitance of the pin for a maximum load, the smaller for a
    /// minimum load.
    pub(super) fn set_load_of(
        &mut self,
        k: &Constraint,
        lib_pin: &str,
        mm: MinMax,
        kind: LoadKind,
        specs: &[ObjSpec],
    ) {
        let ff = match lib_pin_cap(self.libs, self.lib, lib_pin, mm) {
            Ok(ff) => Some(ff),
            Err(why) => {
                self.diags.push(
                    Diagnostic::new(LIB_PIN_UNKNOWN, format!("load_of {lib_pin}: {why}"))
                        .at(span(self.cons, k.file, k.at)),
                );
                None
            }
        };
        self.set_load_ff(k, ff, mm, kind, specs);
    }

    fn set_load_ff(
        &mut self,
        k: &Constraint,
        ff: Option<f64>,
        mm: MinMax,
        kind: LoadKind,
        specs: &[ObjSpec],
    ) {
        let objs = self.object_list(
            specs,
            k.file,
            "set_load object list",
            &[&[Want::Port], &[Want::Net]],
        );
        let (Some(ff), Some(objs)) = (ff, objs) else {
            return;
        };
        for o in objs {
            match o {
                Obj::Src(net @ ObjRef::Net(_)) => {
                    let name = self.src.name(net);
                    self.diags.push(
                        Diagnostic::new(
                            LOAD_NOT_PIN,
                            format!(
                                "set_load on net `{name}`: the wire model owns the capacitance \
                                 of wires; set the load on a port"
                            ),
                        )
                        .at(span(self.cons, k.file, k.at)),
                    );
                }
                Obj::Src(port @ ObjRef::Port(_)) => {
                    let Some(v) = self.port_vertex(o, Need::Output, "set_load", k.file, k.at)
                    else {
                        continue;
                    };
                    if kind == LoadKind::Wire {
                        let name = self.src.name(port);
                        self.diags.push(
                            Diagnostic::new(
                                LOAD_NOT_PIN,
                                format!(
                                    "set_load of the wire on port `{name}`: the wire model owns \
                                     the capacitance of wires"
                                ),
                            )
                            .at(span(self.cons, k.file, k.at)),
                        );
                        continue;
                    }
                    let e = self.io.load.entry(v).or_insert(([0.0; 2], [false; 2]));
                    for &el in els(mm) {
                        e.0[el.idx()] = ff;
                        e.1[el.idx()] = true;
                    }
                }
                _ => {}
            }
        }
    }

    /// `set_input_transition`.
    pub(super) fn input_transition(
        &mut self,
        k: &Constraint,
        value: f64,
        rf: RiseFall,
        mm: MinMax,
        specs: &[ObjSpec],
    ) {
        let ps = self.ps(value, k.file, k.at);
        let ports = self.ports(
            specs,
            Need::Input,
            "set_input_transition",
            k,
            &[&[Want::Port]],
        );
        let (Some(ps), Some(ports)) = (ps, ports) else {
            return;
        };
        for (_, v) in ports {
            let Some(v) = v else { continue };
            for &r in rfs(rf) {
                for &e in els(mm) {
                    self.io.slew.insert((v, r, e), ps);
                }
            }
        }
    }

    /// `set_driving_cell`.
    #[allow(clippy::too_many_arguments, reason = "the fields of one command")]
    pub(super) fn driving_cell(
        &mut self,
        k: &Constraint,
        cell: &DrivingCell<'_>,
        rf: RiseFall,
        mm: MinMax,
        itr: Option<f64>,
        itf: Option<f64>,
        specs: &[ObjSpec],
    ) {
        let arc = drive_arc(self.libs, self.lib, cell);
        let (id, from_pin, to_pin) = match arc {
            Ok(a) => a,
            Err((code, why)) => {
                self.diags.push(
                    Diagnostic::new(code, format!("set_driving_cell: {why}"))
                        .at(span(self.cons, k.file, k.at)),
                );
                return;
            }
        };
        let mut in_slew = [0.0; 2];
        let mut missing = Vec::new();
        for (r, v) in [(Rf::Rise, itr), (Rf::Fall, itf)] {
            match v {
                Some(v) => match self.ps(v, k.file, k.at) {
                    Some(ps) => in_slew[r.idx()] = ps,
                    None => return,
                },
                None => missing.push(if r == Rf::Rise { "rise" } else { "fall" }),
            }
        }
        if !missing.is_empty() {
            self.diags.push(
                Diagnostic::new(
                    DRIVE_NO_SLEW,
                    format!(
                        "set_driving_cell {} has no input transition for {}; the slew at its \
                         input is 0",
                        cell.lib_cell,
                        missing.join(" and ")
                    ),
                )
                .at(span(self.cons, k.file, k.at)),
            );
        }
        let Some(ports) = self.ports(specs, Need::Input, "set_driving_cell", k, &[&[Want::Port]])
        else {
            return;
        };
        for (_, v) in ports {
            let Some(v) = v else { continue };
            for &r in rfs(rf) {
                for &e in els(mm) {
                    self.io
                        .drive
                        .insert((v, r, e), ((id, from_pin, to_pin), in_slew));
                }
            }
        }
    }

    /// Fills the slew of input ports and the load of output ports that no command set, with a
    /// summary note each (`TIM0209`, `TIM0210`).
    pub(super) fn port_defaults(&mut self) {
        if !self.src.kinds().contains(QueryKind::Port) {
            return;
        }
        let mut budget = u64::MAX;
        let ports = self
            .src
            .find(
                QueryKind::Port,
                &craft_text::glob::Pattern::parse("*"),
                &mut budget,
            )
            .unwrap_or_default();
        let mut no_slew = Vec::new();
        let mut no_load = Vec::new();
        for o in ports {
            let ObjRef::Port(p) = o else { continue };
            let (Some(kind), Some(v)) = (self.src.port_kind(p), self.g().vertex(p)) else {
                continue;
            };
            let v = VertexId(v);
            if matches!(kind, PinKind::InPort | PinKind::InOutPort) {
                let mut any = false;
                for r in Rf::ALL {
                    for e in El::ALL {
                        let key = (v, r, e);
                        if !self.io.drive.contains_key(&key) && !self.io.slew.contains_key(&key) {
                            self.io.slew.insert(key, 0.0);
                            any = true;
                        }
                    }
                }
                if any {
                    no_slew.push(self.src.name(o));
                }
            }
            if matches!(kind, PinKind::OutPort | PinKind::InOutPort) {
                let at = self.g().end_vertex(p).map_or(v, VertexId);
                let e = self.io.load.entry(at).or_insert(([0.0; 2], [false; 2]));
                if !(e.1[0] && e.1[1]) {
                    no_load.push(self.src.name(o));
                }
            }
        }
        for (names, code, what) in [
            (
                no_slew,
                PORT_NO_SLEW,
                "input ports have neither a driving cell nor an input transition for every \
                 edge and analysis kind; their slew is 0",
            ),
            (
                no_load,
                PORT_NO_LOAD,
                "output ports have no `set_load` for the minimum or the maximum; that load is 0",
            ),
        ] {
            if names.is_empty() {
                continue;
            }
            let shown: Vec<&str> = names.iter().take(LISTED).map(String::as_str).collect();
            let more = if names.len() > LISTED { ", ..." } else { "" };
            self.diags.push(Diagnostic::new(
                code,
                format!("{} {what} (first: {}{more})", names.len(), shown.join(", ")),
            ));
        }
    }

    /// The resolved I/O data in key order.
    pub(super) fn take_io(&mut self, r: &mut Resolved) {
        let io = std::mem::take(&mut self.io);
        let delays = io
            .delays
            .into_iter()
            .map(|((out, port, el, rf, clock, clock_fall), d)| IoDelay {
                dir: if out { IoDir::Output } else { IoDir::Input },
                port,
                clock,
                clock_fall,
                el,
                rf,
                value: d.value,
                source_included: d.source_included,
                network_included: d.network_included,
                ref_pin: d.ref_pin,
            })
            .collect();
        // A driving cell wins over an input transition on the same port, edge and analysis
        // kind: the slew of the port then comes from the cell.
        let slew = io
            .slew
            .into_iter()
            .filter(|(key, _)| !io.drive.contains_key(key))
            .map(|((port, rf, el), value)| PortSlew {
                port,
                rf,
                el,
                value,
            })
            .collect();
        let drive = io
            .drive
            .into_iter()
            .map(
                |((port, rf, el), ((cell, from_pin, to_pin), in_slew))| PortDrive {
                    port,
                    rf,
                    el,
                    cell,
                    from_pin,
                    to_pin,
                    in_slew,
                },
            )
            .collect();
        let load = io.load.into_iter().map(|(v, (l, _))| (v, l)).collect();
        r.io_delays = delays;
        r.port_slew = slew;
        r.port_drive = drive;
        r.out_load = load;
    }
}
