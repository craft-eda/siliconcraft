//! Annotate mode: DEF placement and floorplan on a design that has a netlist.
//!
//! The file must agree with the netlist: the same top module name, the same instances with
//! the same masters, the same ports and, when the file has `NETS`, the same connections. The
//! netlist changes only by the physical-only components, which the file may add. Every check
//! runs before the first database call.

use std::collections::{HashMap, HashSet};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::hier_name::{Form, respell};
use craft_core::id::{InstId, LibCellId, ModuleId, NameId, NetId, PinId, PortId};
use craft_core::names::bus_bit_readings;
use craft_db::library::{MasterClass, PinUse};
use craft_db::{Design, MasterRef, PlaceStatus, PortDir};

use crate::Span;
use crate::codes::{
    DEF0102, DEF0103, DEF0104, DEF0115, DEF0116, DEF0117, DEF0118, DEF0122, DEF0123, DEF0128,
    DEF0129, DEF0130, DEF0131, DEF0143, DEF0144, DEF0145, DEF0147, DEF0148, DEF0149,
};
use crate::def::load::{Bail, DefSummary, Loader, Mode, NetKey, Plan, Step, count, key};
use crate::def::model::{DefDir, NameBit, NetConn, NetUse, Placement};

/// What the checks found out about the netlist and the file.
pub(super) struct Annotation {
    top: ModuleId,
    /// The live instances of the top module by name.
    insts: HashMap<String, (InstId, LibCellId)>,
    /// Per component, its netlist instance, or `None` for a physical-only component to add.
    pub(super) comp_inst: Vec<Option<InstId>>,
    /// The live ports of the top module in port order.
    pub(super) ports: Vec<(PortId, NetKey)>,
    port_by_key: HashMap<NetKey, PortId>,
    /// The `PINS` entries that are ports, by name; supply and special entries that are no
    /// port are left out.
    pub(super) pin_ix: HashMap<NetKey, usize>,
    /// The `PINS` entries that are skipped.
    skipped_pins: HashSet<NetKey>,
    /// The instances that are not placed after the load, with the span to report.
    pub(super) unplaced: Vec<(String, Span)>,
}

/// One connection of a file net, resolved against the netlist.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Conn {
    Pin(PinId),
    Port(PortId),
    /// A connection the netlist has no counterpart for, as the file writes it.
    Other(String),
}

fn name(d: &Design, id: NameId) -> &str {
    d.names.get(id.raw())
}

fn is_supply(use_: Option<&NetUse>) -> bool {
    matches!(use_, Some(NetUse::Power | NetUse::Ground))
}

fn show(n: &NameBit) -> String {
    match n.bit {
        Some(b) => craft_core::names::bus_bit_name(&n.name, b),
        None => n.name.clone(),
    }
}

/// How the netlist describes a net, for the diagnostics.
fn net_key(nl: &Design, id: NetId) -> NetKey {
    (nl.net_name(id.raw()).into_owned(), nl.nets.bit_of(id))
}

impl Loader<'_> {
    /// The name of the file as the netlist spells it: the divider of the file becomes the
    /// divider of the database. The model holds unescaped names, so an escaped divider is
    /// mapped like a real one.
    fn nl_name(&self, s: &str) -> String {
        respell(Form::Sdc(self.def.divider), Form::Flat, s)
    }

    pub(super) fn nl_key(&self, k: &NetKey) -> NetKey {
        (self.nl_name(&k.0), k.1)
    }

    /// The netlist key and the port of the pin name `k` of the file. A name that ends in an
    /// unescaped bus bit (`a[3]`) is the bit 3 of the port `a`; when the netlist has no such bit
    /// but a scalar port whose name is the whole text (an escaped identifier `\a[3] `), it is
    /// that port (the third value is true; `annotate_pins` notes it with `DEF0147`). The bit of
    /// a bus port is tried first.
    fn port_key(&self, ann: &Annotation, k: &NetKey) -> Option<(NetKey, PortId, bool)> {
        let nk = self.nl_key(k);
        if let Some(&p) = ann.port_by_key.get(&nk) {
            return Some((nk, p, false));
        }
        let bit = nk.1?;
        let whole = bus_bit_readings(&nk.0, Some(bit), self.def.busbits).whole;
        let scalar = (whole.into_owned(), None);
        let &p = ann.port_by_key.get(&scalar)?;
        Some((scalar, p, true))
    }

    /// Checks the top module: the name of the design and that the netlist is flat.
    pub(super) fn annotate_top(&mut self, nl: &Design) -> Step<Annotation> {
        let def = self.def;
        let top = nl.top.ok_or(Bail)?;
        let top_name = name(nl, *nl.modules.name.get(top.raw()));
        let mut bad = false;
        if top_name != def.design.value {
            self.err(
                DEF0115,
                def.design.span,
                format!(
                    "DESIGN `{}` is not the top module `{top_name}`",
                    def.design.value
                ),
            );
            bad = true;
        }
        let mut insts = HashMap::new();
        let mut hier = None;
        for i in 0..nl.insts.len() {
            if !*nl.insts.alive.get(i) || *nl.insts.parent.get(i) != top {
                continue;
            }
            let n = nl.inst_name(i).into_owned();
            match *nl.insts.master.get(i) {
                MasterRef::LibCell(c) => {
                    insts.insert(n, (InstId::new(i), c));
                }
                MasterRef::Module(_) => {
                    hier.get_or_insert(n);
                }
            }
        }
        if let Some(n) = hier {
            self.err(
                DEF0116,
                def.design.span,
                format!("the netlist is not flat: instance `{n}` is an instance of a module"),
            );
            bad = true;
        }
        let ports: Vec<(PortId, NetKey)> = (0..nl.ports.len())
            .map(PortId::new)
            .filter(|&p| nl.ports.is_alive(p) && *nl.ports.module.get(p.raw()) == top)
            .map(|p| {
                let n = name(nl, *nl.ports.name.get(p.raw())).to_owned();
                (p, (n, nl.ports.bit_of(p)))
            })
            .collect();
        if bad {
            return Err(Bail);
        }
        let port_by_key = ports.iter().map(|(p, k)| (k.clone(), *p)).collect();
        Ok(Annotation {
            top,
            insts,
            comp_inst: Vec::new(),
            ports,
            port_by_key,
            pin_ix: HashMap::new(),
            skipped_pins: HashSet::new(),
            unplaced: Vec::new(),
        })
    }

    /// Why a master may be absent from the netlist, if it may.
    fn physical_only(&self, cell: LibCellId) -> Option<&'static str> {
        let m = self.libs.master(cell);
        match m.class {
            MasterClass::CoreSpacer => Some("CoreSpacer"),
            MasterClass::CoreWelltap => Some("CoreWelltap"),
            MasterClass::CoreAntenna => Some("CoreAntenna"),
            MasterClass::Endcap => Some("Endcap"),
            _ if m
                .pins
                .iter()
                .all(|p| matches!(p.use_, PinUse::Power | PinUse::Ground)) =>
            {
                Some("no signal pins")
            }
            _ => None,
        }
    }

    /// Matches the components with the instances of the netlist.
    pub(super) fn annotate_components(&mut self, nl: &Design, ann: &mut Annotation) -> Step<()> {
        let def = self.def;
        let mut bad = false;
        let mut inst_comp: HashMap<InstId, usize> = HashMap::new();
        let mut added = Vec::new();
        for (i, c) in def.components.iter().enumerate() {
            ann.comp_inst.push(None);
            let first = def.components.find(&c.name.value) == Some(i);
            let Some(cell) = self.libs.cell(c.master.value).filter(|_| first) else {
                continue;
            };
            match ann.insts.get(&self.nl_name(&c.name.value)) {
                Some(&(inst, have)) if have == cell => {
                    ann.comp_inst[i] = Some(inst);
                    inst_comp.insert(inst, i);
                }
                Some(&(_, have)) => {
                    self.err(
                        DEF0103,
                        c.master.span,
                        format!(
                            "component `{}` has master `{}`, the netlist instance has `{}`",
                            c.name.value,
                            c.master.value,
                            self.libs.master(have).name
                        ),
                    );
                    bad = true;
                }
                None => {
                    if let Some(kind) = self.physical_only(cell) {
                        self.note(
                            DEF0122,
                            "COMPONENTS",
                            kind,
                            c.name.span,
                            "a physical-only component is added to the netlist",
                        );
                        added.push(i);
                    } else {
                        self.err(
                            DEF0102,
                            c.name.span,
                            format!(
                                "component `{}` is not an instance of the netlist",
                                c.name.value
                            ),
                        );
                        bad = true;
                    }
                }
            }
        }
        // The instances that are not placed after the load, in instance order, then the
        // added components. A component without a status is unplaced and the file wins.
        let mut by_id: Vec<(InstId, &String)> =
            ann.insts.iter().map(|(n, &(i, _))| (i, n)).collect();
        by_id.sort_by_key(|(i, _)| *i);
        for (inst, n) in by_id {
            let status = *nl.insts.status.get(inst.raw());
            match inst_comp.get(&inst) {
                None => {
                    self.note(
                        DEF0117,
                        "COMPONENTS",
                        "instance",
                        def.design.span,
                        "a netlist instance is not in COMPONENTS and keeps its placement status",
                    );
                    if status == PlaceStatus::Unplaced {
                        ann.unplaced.push((n.clone(), def.design.span));
                    }
                }
                Some(&ci) => {
                    let Some(c) = def.components.get(ci) else {
                        continue;
                    };
                    if matches!(c.place, Placement::Unplaced) {
                        if status != PlaceStatus::Unplaced {
                            self.note(
                                DEF0130,
                                "COMPONENTS",
                                "UNPLACED",
                                c.name.span,
                                "the file has no placement for a placed netlist instance, so the instance is unplaced",
                            );
                        }
                        ann.unplaced.push((n.clone(), c.name.span));
                    }
                }
            }
        }
        for c in added.into_iter().filter_map(|i| def.components.get(i)) {
            if matches!(c.place, Placement::Unplaced) {
                ann.unplaced.push((c.name.value.to_string(), c.name.span));
            }
        }
        if bad { Err(Bail) } else { Ok(()) }
    }

    /// Checks that the `PINS` entries are ports of the top module and agree with them.
    /// A special or supply entry is skipped only when it names no port.
    pub(super) fn annotate_pins(&mut self, nl: &Design, ann: &mut Annotation) -> Step<()> {
        let def = self.def;
        let mut bad = false;
        for (i, p) in def.pins.iter().enumerate() {
            let k = key(&p.name.value);
            let Some((nk, port, whole)) = self.port_key(ann, &k) else {
                let why = if p.special {
                    Some("SPECIAL")
                } else if is_supply(p.use_.as_ref()) {
                    Some("USE")
                } else {
                    None
                };
                if let Some(why) = why {
                    self.note(
                        DEF0123,
                        "PINS",
                        why,
                        p.name.span,
                        "a special or supply pin is skipped, the netlist has no such port",
                    );
                    ann.skipped_pins.insert(k);
                } else {
                    self.err(
                        DEF0118,
                        p.name.span,
                        format!(
                            "pin `{}` is not a port of the top module",
                            show(&p.name.value)
                        ),
                    );
                    bad = true;
                }
                continue;
            };
            if whole {
                self.note(
                    DEF0147,
                    "PINS",
                    "bus bit",
                    p.name.span,
                    "a pin name that ends in a bus bit names a scalar port of the netlist with the whole text as its name",
                );
            }
            ann.pin_ix.insert(nk, i);
            let have = *nl.ports.dir.get(port.raw());
            let want = p.dir.map(|d| match d {
                DefDir::Input => PortDir::Input,
                DefDir::Output => PortDir::Output,
                DefDir::Inout | DefDir::Feedthru => PortDir::Inout,
            });
            if want.is_some_and(|w| w != have) {
                self.err(
                    DEF0128,
                    p.name.span,
                    format!(
                        "pin `{}` has another DIRECTION than the port of the netlist",
                        show(&p.name.value)
                    ),
                );
                bad = true;
            }
            // With NETS, the connections of the nets cover the net of the pin.
            if def.nets.is_none() {
                let net = nl.ports.net_of(port).map(|n| net_key(nl, n));
                if net.as_ref() != Some(&self.nl_key(&key(&p.net.value))) {
                    self.err(
                        DEF0128,
                        p.name.span,
                        format!(
                            "pin `{}` is on net `{}`, the port of the netlist is not",
                            show(&p.name.value),
                            show(&p.net.value)
                        ),
                    );
                    bad = true;
                }
            }
        }
        if bad { Err(Bail) } else { Ok(()) }
    }

    /// How the netlist spells a connection, for the diagnostics.
    fn conn_text(nl: &Design, c: &Conn) -> String {
        match c {
            Conn::Pin(p) => format!(
                "{} {}",
                nl.inst_name(*nl.pins.inst.get(p.raw())),
                name(nl, *nl.pins.port.get(p.raw()))
            ),
            Conn::Port(p) => format!(
                "PIN {}",
                show(&NameBit {
                    name: name(nl, *nl.ports.name.get(p.raw())).to_owned(),
                    bit: nl.ports.bit_of(*p),
                })
            ),
            Conn::Other(s) => s.clone(),
        }
    }

    /// Resolves a connection of the file; `None` for a skipped pin.
    fn resolve(&self, nl: &Design, ann: &Annotation, c: &NetConn) -> Option<Conn> {
        match c {
            NetConn::Comp { comp, pin } => {
                let found = super::load::comp_of(self.def, &comp.value)
                    .and_then(|ci| ann.comp_inst[ci])
                    .and_then(|inst| {
                        nl.pins_of(inst)
                            .into_iter()
                            .find(|p| name(nl, *nl.pins.port.get(p.raw())) == &*pin.value)
                    });
                Some(found.map_or_else(
                    || Conn::Other(format!("{} {}", self.def.comp_name(&comp.value), pin.value)),
                    Conn::Pin,
                ))
            }
            NetConn::Pin(p) => {
                let k = key(&p.value);
                if ann.skipped_pins.contains(&k) {
                    None
                } else {
                    Some(self.port_key(ann, &k).map_or_else(
                        || Conn::Other(format!("PIN {}", show(&p.value))),
                        |(_, port, _)| Conn::Port(port),
                    ))
                }
            }
        }
    }

    /// Compares the nets of the file with the nets of the netlist.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the nets of the file, then over the nets of the netlist"
    )]
    pub(super) fn annotate_nets(
        &mut self,
        nl: &Design,
        ann: &Annotation,
        all_conns: &[NetConn],
    ) -> Step<()> {
        let def = self.def;
        let Some(nets) = &def.nets else {
            return Ok(());
        };
        let conns_of =
            |n: &crate::def::model::Net| all_conns.get(n.conns.clone()).unwrap_or_default();
        let pins = nl.net_pins();
        let mut ports_of: HashMap<NetId, Vec<PortId>> = HashMap::new();
        for (p, _) in &ann.ports {
            if let Some(n) = nl.ports.net_of(*p) {
                ports_of.entry(n).or_default().push(*p);
            }
        }
        let live: Vec<NetId> = (0..nl.nets.len())
            .filter(|&i| *nl.nets.alive.get(i) && *nl.nets.parent.get(i) == ann.top)
            .map(NetId::new)
            .collect();
        let mut by_key: HashMap<NetKey, NetId> = HashMap::new();
        let mut bad = false;
        for &id in &live {
            let k = net_key(nl, id);
            let msg = format!(
                "the netlist has two nets named `{}`",
                show(&NameBit {
                    name: k.0.clone(),
                    bit: k.1
                })
            );
            if let std::collections::hash_map::Entry::Vacant(e) = by_key.entry(k) {
                e.insert(id);
            } else {
                self.err(DEF0131, def.design.span, msg);
                bad = true;
            }
        }
        let in_netlist = |id: NetId| -> Vec<Conn> {
            let mut v: Vec<Conn> = pins.row(id.index()).iter().map(|&p| Conn::Pin(p)).collect();
            v.extend(
                ports_of
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(|&p| Conn::Port(p)),
            );
            v
        };
        // File wins: the net of the file that lists each connection. A pin or port listed by
        // two nets is a fault of the file.
        let mut claimed: HashMap<Conn, usize> = HashMap::new();
        if self.file_nets_win {
            for (i, n) in nets.iter().enumerate() {
                let resolved: Vec<Conn> = conns_of(n)
                    .iter()
                    .filter_map(|c| self.resolve(nl, ann, c))
                    .collect();
                for c in resolved {
                    if matches!(c, Conn::Other(_)) {
                        continue;
                    }
                    match claimed.get(&c) {
                        Some(&j) if j != i => {
                            let text = Self::conn_text(nl, &c);
                            self.err(
                                DEF0145,
                                n.name.span,
                                format!(
                                    "`{text}` is on net `{}` and on net `{}` of the file",
                                    show(&nets[j].name.value),
                                    show(&n.name.value)
                                ),
                            );
                            bad = true;
                        }
                        Some(_) => {}
                        None => {
                            claimed.insert(c, i);
                        }
                    }
                }
            }
        }
        let mut changed: Vec<String> = Vec::new();
        let mut seen: HashSet<NetId> = HashSet::new();
        for n in nets {
            let conns: Vec<Option<Conn>> = conns_of(n)
                .iter()
                .map(|c| self.resolve(nl, ann, c))
                .collect();
            for c in conns_of(n) {
                if let NetConn::Pin(p) = c {
                    let k = key(&p.value);
                    if !ann.skipped_pins.contains(&k)
                        && self.port_key(ann, &k).is_some_and(|(_, _, whole)| whole)
                    {
                        self.note(
                            DEF0147,
                            "NETS",
                            "bus bit",
                            p.span,
                            "a pin name that ends in a bus bit names a scalar port of the netlist with the whole text as its name",
                        );
                    }
                }
            }
            let want: HashSet<Conn> = conns.iter().flatten().cloned().collect();
            let k = self.nl_key(&key(&n.name.value));
            let Some(&id) = by_key.get(&k) else {
                // The netlist lacks the net.
                let ties = Self::ties_to_constant(nl, &conns);
                if n.special {
                    self.note(
                        DEF0123,
                        "NETS",
                        "SPECIAL",
                        n.name.span,
                        "a net of SPECIALNETS is skipped, the netlist has no such net",
                    );
                } else if is_supply(n.use_.as_ref())
                    || (!conns.is_empty() && conns.iter().all(Option::is_none))
                {
                    self.note(
                        DEF0123,
                        "NETS",
                        "USE",
                        n.name.span,
                        "a supply net is skipped, the netlist has no such net",
                    );
                } else if ties == Some(false) {
                    self.note(
                        DEF0123,
                        "NETS",
                        "CONSTANT",
                        n.name.span,
                        "a net that only ties pins to a netlist constant is skipped",
                    );
                } else if let Some(id) = Self::net_of_conns(nl, &conns, &want, &in_netlist)
                    .filter(|id| !seen.contains(id))
                {
                    // The netlist names this net otherwise, for example by a Verilog `assign`
                    // that joins it to a port.
                    seen.insert(id);
                    self.net_uses
                        .extend(super::load::use_class(n.use_.as_ref()).map(|u| (id, u)));
                    self.net_alias.insert(k, net_key(nl, id));
                    self.note(
                        DEF0143,
                        "NETS",
                        "alias",
                        n.name.span,
                        "a net of the file is matched to the netlist net with the same connections",
                    );
                } else if ties == Some(true) {
                    // No one netlist net has these connections: each port has its own
                    // constant net, so the file net stands for several of them.
                    self.note(
                        DEF0149,
                        "NETS",
                        "CONSTANT",
                        n.name.span,
                        "a net that ties ports of the top module to a netlist constant is skipped",
                    );
                } else {
                    let mut only_def: Vec<String> =
                        want.iter().map(|c| Self::conn_text(nl, c)).collect();
                    only_def.sort();
                    self.net_diff(&n.name.value, n.name.span, "netlist_lacks", &only_def, &[]);
                    bad = true;
                }
                continue;
            };
            seen.insert(id);
            self.net_uses
                .extend(super::load::use_class(n.use_.as_ref()).map(|u| (id, u)));
            let have = in_netlist(id);
            if want.len() == have.len() && have.iter().all(|c| want.contains(c)) {
                continue;
            }
            let text = |set: &HashSet<Conn>| {
                let mut v: Vec<String> = set.iter().map(|c| Self::conn_text(nl, c)).collect();
                v.sort();
                v
            };
            let have_set: HashSet<Conn> = have.into_iter().collect();
            let conn_key = |c: &Conn| match c {
                Conn::Pin(p) => (0_u8, p.raw()),
                Conn::Port(p) => (1, p.raw()),
                Conn::Other(_) => (2, 0),
            };
            let mut moved: Vec<Conn> = want.difference(&have_set).cloned().collect();
            moved.sort_by_key(conn_key);
            let only_def = text(&moved.iter().cloned().collect());
            let only_nl = text(&have_set.difference(&want).cloned().collect());
            if self.file_nets_win && moved.iter().all(|c| !matches!(c, Conn::Other(_))) {
                // The file is the connectivity: each connection only the file has moves to
                // this net; one only the netlist has and no net of the file lists leaves it.
                let mut gone: Vec<Conn> = have_set
                    .difference(&want)
                    .filter(|c| !claimed.contains_key(*c))
                    .cloned()
                    .collect();
                gone.sort_by_key(conn_key);
                self.moves.extend(moved.into_iter().map(|c| (c, id)));
                self.disconnects.extend(gone);
                changed.push(show(&n.name.value));
                continue;
            }
            self.net_diff(&n.name.value, n.name.span, "differs", &only_def, &only_nl);
            bad = true;
        }
        if !changed.is_empty() {
            let shown: Vec<&str> = changed.iter().take(8).map(String::as_str).collect();
            let more = changed.len().saturating_sub(shown.len());
            self.diags.push(
                Diagnostic::new(
                    DEF0144,
                    format!(
                        "{} nets take the connections of the file: {}{}",
                        changed.len(),
                        shown.join(", "),
                        if more > 0 {
                            format!(" and {more} more")
                        } else {
                            String::new()
                        }
                    ),
                )
                .at(def.design.span.loc(self.file))
                .with_payload(serde_json::json!({ "count": changed.len(), "nets": changed })),
            );
        }
        let special: HashSet<NetKey> = def
            .special_nets
            .iter()
            .map(|n| self.nl_key(&key(n)))
            .collect();
        for &id in &live {
            if seen.contains(&id) || nl.nets.constant_of(id).is_some() {
                continue;
            }
            let k = net_key(nl, id);
            if special.contains(&k) {
                continue;
            }
            let have = in_netlist(id);
            if have.is_empty() {
                self.note(
                    DEF0129,
                    "NETS",
                    "net",
                    def.design.span,
                    "a netlist net without connections is not in NETS",
                );
                continue;
            }
            if have.len() == 1 {
                // One connection joins nothing, so the file has no connectivity to contradict.
                self.note(
                    DEF0148,
                    "NETS",
                    "net",
                    def.design.span,
                    "a netlist net with one connection is not in NETS",
                );
                continue;
            }
            let mut only_nl: Vec<String> = have.iter().map(|c| Self::conn_text(nl, c)).collect();
            only_nl.sort();
            let nb = NameBit {
                name: k.0,
                bit: k.1,
            };
            self.net_diff(&nb, def.design.span, "file_lacks", &[], &only_nl);
            bad = true;
        }
        if bad { Err(Bail) } else { Ok(()) }
    }

    /// The netlist net whose connections are exactly `want`, when every connection resolved
    /// and they all lie on one net.
    fn net_of_conns(
        nl: &Design,
        conns: &[Option<Conn>],
        want: &HashSet<Conn>,
        in_netlist: &dyn Fn(NetId) -> Vec<Conn>,
    ) -> Option<NetId> {
        let net_of = |c: &Option<Conn>| match c.as_ref()? {
            Conn::Pin(p) => *nl.pins.net.get(p.raw()),
            Conn::Port(p) => nl.ports.net_of(*p),
            Conn::Other(_) => None,
        };
        let id = net_of(conns.first()?)?;
        let have = in_netlist(id);
        (have.len() == want.len() && have.iter().all(|c| want.contains(c))).then_some(id)
    }

    /// Whether every connection is a pin or a port of the top module that the netlist ties to
    /// one constant value: `Some(true)` when a port is among them, `Some(false)` for pins only,
    /// `None` when a connection is on no constant, the values differ or there is no connection.
    /// A port is tied when its net is a constant net, as a Verilog `assign port = 1'b0;` makes
    /// it.
    fn ties_to_constant(nl: &Design, conns: &[Option<Conn>]) -> Option<bool> {
        let mut value = None;
        let mut ports = false;
        for c in conns {
            let net = match c.as_ref()? {
                Conn::Pin(p) => (*nl.pins.net.get(p.raw()))?,
                Conn::Port(p) => {
                    ports = true;
                    nl.ports.net_of(*p)?
                }
                Conn::Other(_) => return None,
            };
            let v = nl.nets.constant_of(net)?;
            if *value.get_or_insert(v) != v {
                return None;
            }
        }
        value.map(|_| ports)
    }

    /// Reports a net whose connections differ.
    fn net_diff(
        &mut self,
        net: &NameBit,
        span: Span,
        kind: &str,
        only_def: &[String],
        only_nl: &[String],
    ) {
        let n = show(net);
        let msg = match kind {
            "differs" => format!(
                "net `{n}` differs from the netlist: {} connections only in the file, {} only in the netlist",
                only_def.len(),
                only_nl.len()
            ),
            "netlist_lacks" => format!("net `{n}` is not in the netlist"),
            _ => format!("net `{n}` of the netlist is not in NETS"),
        };
        self.diags.push(
            Diagnostic::new(DEF0104, msg)
                .at(span.loc(self.file))
                .with_payload(serde_json::json!({
                    "net": n,
                    "kind": kind,
                    "only_in_def": only_def,
                    "only_in_netlist": only_nl,
                })),
        );
    }

    /// The database calls of annotate mode.
    pub(super) fn annotate(
        &mut self,
        plan: &Plan<'_>,
        txn: &mut craft_db::Txn<'_>,
    ) -> Step<DefSummary> {
        let def = self.def;
        let libs = self.libs.clone();
        let ann = plan.ann.as_ref().ok_or(Bail)?;
        self.floorplan(txn)?;
        for c in std::mem::take(&mut self.disconnects) {
            let r = match c {
                Conn::Pin(p) => txn.connect(p, None),
                Conn::Port(p) => txn.connect_port(p, None),
                Conn::Other(_) => continue,
            };
            self.db(r, def.design.span)?;
        }
        for (c, net) in std::mem::take(&mut self.moves) {
            let r = match c {
                Conn::Pin(p) => txn.connect(p, Some(net)),
                Conn::Port(p) => txn.connect_port(p, Some(net)),
                Conn::Other(_) => continue,
            };
            self.db(r, def.design.span)?;
        }
        let mut insts = Vec::with_capacity(def.components.len());
        for (i, c) in def.components.iter().enumerate() {
            let existing = ann.comp_inst[i];
            let inst = if let Some(inst) = existing {
                inst
            } else {
                let (cell, _) = plan.comps[i];
                let r = txn.add_inst(
                    craft_db::ROOT_SCOPE,
                    &self.nl_name(&c.name.value),
                    ann.top,
                    MasterRef::LibCell(cell),
                );
                let inst = self.db(r, c.name.span)?;
                for mp in &libs.master(cell).pins {
                    let r = txn.add_pin(inst, &mp.name);
                    self.db(r, c.name.span)?;
                }
                inst
            };
            let at = self.at(c.place, "COMPONENTS", c.name.span, true)?;
            if at.status != PlaceStatus::Unplaced {
                let r = txn.place(inst, at.point, at.orient, at.status);
                self.db(r, c.name.span)?;
            } else if existing
                .is_some_and(|x| *txn.design().insts.status.get(x.raw()) != PlaceStatus::Unplaced)
            {
                let r = txn.place(inst, Point::default(), Orient::N, PlaceStatus::Unplaced);
                self.db(r, c.name.span)?;
            }
            insts.push(inst);
        }
        self.io_pins(txn, &ann.ports, &ann.pin_ix)?;
        self.blockages(txn)?;
        let regions = self.regions(txn)?;
        self.groups(txn, plan, &insts, &regions)?;
        Ok(DefSummary {
            mode: Mode::Annotate,
            components: count(def.components.len()),
            nets: 0,
            unplaced: count(ann.unplaced.len()),
        })
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Code, Diagnostic, Severity};
    use craft_core::geom::Orient;
    use craft_core::id::{InstId, NetId, PortId};
    use craft_db::{Db, MasterRef, PlaceStatus, PortDir};

    use crate::codes::{
        DEF0102, DEF0103, DEF0104, DEF0111, DEF0112, DEF0115, DEF0116, DEF0117, DEF0118, DEF0122,
        DEF0123, DEF0126, DEF0128, DEF0129, DEF0130, DEF0143, DEF0144, DEF0147, DEF0148, DEF0149,
    };
    use crate::def::load::tests::{NETLIST, body, codes, db_with_libs, has, opts, parse};
    use crate::def::load::{DefSummary, LoadOptions, Mode, load};

    /// The netlist of `NETLIST` made with database calls: ports `a` and `y`, nets `n1` to `n3`,
    /// `u1 BUF` and `u2 INV`.
    fn netlist_db() -> Db {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let libs = txn.design().libs.clone().unwrap();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let nets: Vec<NetId> = ["n1", "n2", "n3"]
            .iter()
            .map(|x| txn.add_net(craft_db::ROOT_SCOPE, x, top).unwrap())
            .collect();
        let pa = txn.add_port(top, "a", None, PortDir::Input).unwrap();
        txn.connect_port(pa, Some(nets[0])).unwrap();
        let py = txn.add_port(top, "y", None, PortDir::Output).unwrap();
        txn.connect_port(py, Some(nets[1])).unwrap();
        let mut cell = |name: &str, master: &str, which: [usize; 2]| {
            let lib_cell = libs.cell(master).unwrap();
            let inst = txn
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    name,
                    top,
                    MasterRef::LibCell(lib_cell),
                )
                .unwrap();
            for (pin, net) in ["A", "Y"].iter().zip(which) {
                let p = txn.add_pin(inst, pin).unwrap();
                txn.connect(p, Some(nets[net])).unwrap();
            }
        };
        cell("u1", "BUF", [0, 1]);
        cell("u2", "INV", [1, 2]);
        let _ = txn.commit("netlist");
        db
    }

    /// The `PINS` section of `NETLIST`.
    const PINS: &str = "PINS 2 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\nEND PINS\n";

    type Loaded = Result<(DefSummary, Vec<Diagnostic>), Vec<Diagnostic>>;

    fn annotate_ok(src: &str) -> (Db, DefSummary, Vec<Diagnostic>) {
        let mut db = netlist_db();
        let mut txn = db.begin();
        let (s, d) = load(&mut parse(src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = txn.commit("def");
        (db, s, d)
    }

    fn annotate_with(db: &mut Db, src: &str, o: LoadOptions) -> Loaded {
        let before = db.snapshot().design;
        let mut txn = db.begin();
        let r = load(&mut parse(src), o, &mut txn);
        if r.is_err() {
            assert!(txn.design().content_eq(&before), "design changed: {r:#?}");
        } else {
            let _ = txn.commit("def");
        }
        r
    }

    fn annotate_err(src: &str) -> Vec<Diagnostic> {
        let mut db = netlist_db();
        annotate_with(&mut db, src, opts())
            .err()
            .unwrap_or_else(|| panic!("expected errors"))
    }

    fn notes<'a>(d: &'a [Diagnostic], code: &Code) -> Vec<&'a Diagnostic> {
        d.iter().filter(|x| x.code() == *code).collect()
    }

    #[test]
    fn annotate_matches_netlist() {
        let (db, s, diags) = annotate_ok(&body(NETLIST));
        assert_eq!(
            s,
            DefSummary {
                mode: Mode::Annotate,
                components: 2,
                nets: 0,
                unplaced: 1
            }
        );
        assert!(diags.iter().all(|d| d.severity() != Severity::Error));
        let d = db.snapshot().design;
        // The netlist is as built.
        assert_eq!(
            (d.insts.len(), d.nets.len(), d.pins.len(), d.ports.len()),
            (2, 3, 4, 2)
        );
        let nets_of: Vec<_> = (0..4).map(|i| d.pins.net.get(i).map(NetId::raw)).collect();
        assert_eq!(nets_of, [Some(0), Some(1), Some(1), Some(2)]);
        assert_eq!(d.ports.net_of(PortId::new(0)).map(NetId::raw), Some(0));
        // The floorplan and the placement come from the file.
        assert_eq!(d.die.unwrap().hi.x, 40000);
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.io_pins.len(), 2);
        assert_eq!(
            (
                *d.insts.x.get(0),
                *d.insts.y.get(0),
                *d.insts.orient.get(0),
                *d.insts.status.get(0)
            ),
            (2000, 4000, Orient::FS, PlaceStatus::Placed)
        );
        assert_eq!(*d.insts.status.get(1), PlaceStatus::Unplaced);
        assert_eq!(*d.io_pins.status.get(0), PlaceStatus::Placed);
    }

    #[test]
    fn annotate_gives_one_io_pin_per_pin_shape() {
        let src = body(&NETLIST.replace(
            "+ LAYER M2 ( -50 0 ) ( 50 100 ) + PLACED ( 500 0 ) N",
            "+ PORT + LAYER M2 ( -50 0 ) ( 50 100 ) + LAYER M1 ( 0 0 ) ( 5 5 ) + PLACED ( 500 0 ) N + PORT + LAYER M1 ( 0 0 ) ( 5 5 ) + FIXED ( 700 0 ) E",
        ));
        let (db, _, _) = annotate_ok(&src);
        let d = db.snapshot().design;
        let a = d.io_pins_of(PortId::new(0));
        let rows: Vec<_> = a
            .iter()
            .map(|&io| {
                (
                    d.io_pins.layer_of(io).map(craft_core::id::LayerId::raw),
                    d.io_pins.at.get(io.raw()).x,
                    *d.io_pins.status.get(io.raw()),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (Some(1), 1000, PlaceStatus::Placed),
                (Some(0), 1000, PlaceStatus::Placed),
                (Some(0), 1400, PlaceStatus::Fixed),
            ]
        );
        // `y` has no shape: one unplaced I/O pin.
        assert_eq!(d.io_pins_of(PortId::new(1)).len(), 1);
    }

    #[test]
    fn annotate_component_errors() {
        let rest = "COMPONENTS 3 ;\n - u1 INV ;\n - u2 INV ;\n - u9 BUF ;\nEND COMPONENTS\n";
        let e = annotate_err(&body(rest));
        assert_eq!(codes(&e), ["DEF0103", "DEF0102"]);
        assert!(e[0].message.contains("`u1`") && e[0].message.contains("BUF"));
        assert_eq!(has(&e, &DEF0102), 1);
        assert_eq!(has(&e, &DEF0103), 1);
    }

    /// The port `y` is on `n3` in the file and on `n2` in the netlist.
    const Y_ON_N3: &str = "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\nPINS 2 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n3 + DIRECTION OUTPUT ;\nEND PINS\nNETS 3 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ;\n - n3 ( u2 Y ) ( PIN y ) ;\nEND NETS\n";

    #[test]
    fn a_net_conflict_is_an_error_unless_the_file_wins() {
        let e = annotate_err(&body(Y_ON_N3));
        assert_eq!(codes(&e), ["DEF0104", "DEF0104"]);
        assert!(e.iter().any(|d| d.payload["net"] == "n2"
            && d.payload["only_in_netlist"] == serde_json::json!(["PIN y"])));
        assert!(e.iter().any(|d| d.payload["net"] == "n3"
            && d.payload["only_in_def"] == serde_json::json!(["PIN y"])));

        let mut db = netlist_db();
        let win = LoadOptions {
            file_nets_win: true,
            skip_unknown_site_rows: false,
            ..opts()
        };
        let (_, d) = annotate_with(&mut db, &body(Y_ON_N3), win).unwrap();
        let n = notes(&d, &DEF0144);
        assert_eq!(n.len(), 1, "{d:#?}");
        assert_eq!(n[0].payload["count"], 2);
        // The nets it changed, by name, in the order of the file.
        assert_eq!(n[0].payload["nets"], serde_json::json!(["n2", "n3"]));
        assert!(n[0].message.contains("n2, n3"), "{}", n[0].message);
        assert_eq!(n[0].severity(), craft_api::diag::Severity::Warning);
        // The port is on n3 now; the pins of n2 are as the file has them.
        let des = db.snapshot().design;
        let y = PortId::new(1);
        let net = des.ports.net_of(y).unwrap();
        assert_eq!(des.net_name(net), "n3");
        assert_eq!(has(&d, &DEF0104), 0);
    }

    /// The net of the pin `pin` of the instance `i` (creation order: u1, u2).
    fn pin_net(des: &craft_db::Design, i: u32, pin: &str) -> Option<String> {
        let inst = craft_core::id::InstId::new(i);
        let p = des
            .pins_of(inst)
            .into_iter()
            .find(|p| super::name(des, *des.pins.port.get(p.raw())) == pin)?;
        let net = (*des.pins.net.get(p.raw()))?;
        Some(des.net_name(net).into_owned())
    }

    fn win() -> LoadOptions {
        LoadOptions {
            file_nets_win: true,
            skip_unknown_site_rows: false,
            ..opts()
        }
    }

    #[test]
    fn the_file_wins_over_a_connection_no_net_of_the_file_lists() {
        // `u2 A` is on n2 in the netlist and on no net of the file: it leaves n2.
        let rest = "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\nPINS 2 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\nEND PINS\nNETS 3 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( PIN y ) ;\n - n3 ( u2 Y ) ;\nEND NETS\n";
        let mut db = netlist_db();
        let (_, d) = annotate_with(&mut db, &body(rest), win()).unwrap();
        let des = db.snapshot().design;
        assert_eq!(pin_net(&des, 1, "A"), None, "u2 A is disconnected");
        assert_eq!(pin_net(&des, 0, "Y").as_deref(), Some("n2"));
        let n = notes(&d, &DEF0144);
        assert_eq!(n[0].payload["nets"], serde_json::json!(["n2"]));
    }

    #[test]
    fn a_replaced_driver_leaves_one_driver_on_the_net() {
        // The file drives n2 from u2 Y (the netlist from u1 Y); n3 is empty in the file.
        let rest = "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\nPINS 2 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\nEND PINS\nNETS 3 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u2 Y ) ( PIN y ) ;\n - n3 ;\nEND NETS\n";
        let mut db = netlist_db();
        let _ = annotate_with(&mut db, &body(rest), win()).unwrap();
        let des = db.snapshot().design;
        assert_eq!(pin_net(&des, 1, "Y").as_deref(), Some("n2"));
        assert_eq!(pin_net(&des, 0, "Y"), None, "the old driver u1 Y is gone");
        // Nothing but u2 Y drives n2: u1 Y and u2 A left it.
        assert_eq!(pin_net(&des, 1, "A"), None);
    }

    #[test]
    fn a_pin_on_two_nets_of_the_file_is_an_error_when_the_file_wins() {
        let rest = Y_ON_N3.replace("( u1 Y ) ( u2 A ) ;", "( u1 Y ) ( u2 A ) ( PIN y ) ;");
        let mut db = netlist_db();
        let e = annotate_with(&mut db, &body(&rest), win()).err().unwrap();
        let hits: Vec<_> = e
            .iter()
            .filter(|d| d.code().as_str() == "DEF0145")
            .collect();
        assert_eq!(hits.len(), 1, "{e:#?}");
        assert!(
            hits[0].message.contains("PIN y")
                && hits[0].message.contains("`n2`")
                && hits[0].message.contains("`n3`"),
            "{}",
            hits[0].message
        );
    }

    #[test]
    fn a_file_connection_with_no_netlist_counterpart_stays_an_error() {
        // `u1` has no pin `Z`: that connection has no counterpart, so the net stays an error.
        let rest = Y_ON_N3.replace("( u2 Y ) ( PIN y )", "( u2 Y ) ( PIN y ) ( u1 Z )");
        let mut db = netlist_db();
        let win = LoadOptions {
            file_nets_win: true,
            skip_unknown_site_rows: false,
            ..opts()
        };
        let e = annotate_with(&mut db, &body(&rest), win).err().unwrap();
        assert_eq!(has(&e, &DEF0104), 1, "{e:#?}");
    }

    #[test]
    fn annotate_net_mismatch() {
        let rest = &format!(
            "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\n{PINS}NETS 2 ;\n - n1 ( PIN a ) ( u2 A ) ;\n - n9 ( u1 Y ) ;\nEND NETS\n"
        );
        let e = annotate_err(&body(rest));
        // n1 differs, n9 is not in the netlist, n2 is not in the file. n3 is not in the file
        // either, but has one connection (`DEF0148`).
        assert_eq!(codes(&e), ["DEF0104"; 3]);
        let n1 = e.iter().find(|d| d.payload["net"] == "n1").unwrap();
        assert_eq!(n1.payload["only_in_def"], serde_json::json!(["u2 A"]));
        assert_eq!(n1.payload["only_in_netlist"], serde_json::json!(["u1 A"]));
        assert_eq!(n1.payload["kind"], "differs");
        let n9 = e.iter().find(|d| d.payload["net"] == "n9").unwrap();
        assert_eq!(n9.payload["only_in_def"], serde_json::json!(["u1 Y"]));
        assert_eq!(n9.payload["only_in_netlist"], serde_json::json!([]));
        assert_eq!(n9.payload["kind"], "netlist_lacks");
        let n2 = e.iter().find(|d| d.payload["net"] == "n2").unwrap();
        assert_eq!(n2.payload["kind"], "file_lacks");
        assert_eq!(n2.payload["only_in_def"], serde_json::json!([]));
        assert_eq!(
            n2.payload["only_in_netlist"],
            serde_json::json!(["PIN y", "u1 Y", "u2 A"])
        );
        // A file without NETS compares no nets.
        let rest = "COMPONENTS 1 ;\n - u1 BUF ;\nEND COMPONENTS\n";
        assert_eq!(has(&annotate_ok(&body(rest)).2, &DEF0104), 0);
    }

    #[test]
    fn a_net_with_one_connection_may_be_missing_from_nets() {
        // n3 has one connection (`u2 Y`, an output with no load): the file may leave it out.
        let rest = format!(
            "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\n{PINS}NETS 2 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ( PIN y ) ;\nEND NETS\n"
        );
        let (db, _, diags) = annotate_ok(&body(&rest));
        assert_eq!(has(&diags, &DEF0104), 0, "{diags:#?}");
        let n = notes(&diags, &DEF0148);
        assert_eq!(n.len(), 1, "{diags:#?}");
        assert_eq!(n[0].severity(), Severity::Note);
        assert_eq!(n[0].payload["count"], 1);
        assert_eq!(
            n[0].message,
            "a netlist net with one connection is not in NETS (1 time)"
        );
        // The net keeps its connection.
        let d = db.snapshot().design;
        assert_eq!(d.pins.net.get(3).map(NetId::raw), Some(2));

        // n1 has two connections: leaving it out is still `DEF0104`, also when the file wins.
        let no_n1 = rest.replace(" - n1 ( PIN a ) ( u1 A ) ;\n", "");
        let e = annotate_err(&body(&no_n1));
        assert_eq!(codes(&e), ["DEF0104"], "{e:#?}");
        assert_eq!(e[0].message, "net `n1` of the netlist is not in NETS");
        assert_eq!(e[0].payload["kind"], "file_lacks");
        assert_eq!(
            e[0].payload["only_in_netlist"],
            serde_json::json!(["PIN a", "u1 A"])
        );
        let win = LoadOptions {
            file_nets_win: true,
            ..opts()
        };
        let e = annotate_with(&mut netlist_db(), &body(&no_n1), win)
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0104"], "{e:#?}");
    }

    #[test]
    fn annotate_missing_component_note() {
        let rest = "COMPONENTS 1 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n";
        let (db, s, diags) = annotate_ok(&body(rest));
        assert_eq!((s.components, s.unplaced), (1, 1));
        let n = notes(&diags, &DEF0117);
        assert_eq!((n.len(), n[0].severity()), (1, Severity::Note));
        assert_eq!(n[0].payload["count"], 1);
        assert_eq!(
            *db.snapshot().design.insts.status.get(1),
            PlaceStatus::Unplaced
        );
        // Both ports lack a PINS entry in this file.
        assert_eq!(notes(&diags, &DEF0112)[0].payload["count"], 2);
    }

    #[test]
    fn annotate_needs_flat() {
        let mut db = netlist_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        let sub = txn.add_module("sub");
        txn.add_inst(craft_db::ROOT_SCOPE, "h1", top, MasterRef::Module(sub))
            .unwrap();
        let _ = txn.commit("hier");
        let e = annotate_with(&mut db, &body(NETLIST), opts())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0116"]);
        assert!(e[0].message.contains("`h1`"));
        assert_eq!(has(&e, &DEF0116), 1);
    }

    #[test]
    fn annotate_design_name_must_match() {
        let src = body(NETLIST).replace("DESIGN top", "DESIGN other");
        assert_eq!(codes(&annotate_err(&src)), ["DEF0115"]);
        assert_eq!(has(&annotate_err(&src), &DEF0115), 1);
    }

    #[test]
    fn annotate_pin_must_be_a_port() {
        let rest = "PINS 1 ;\n - zz + NET n1 + DIRECTION INPUT ;\nEND PINS\n";
        let e = annotate_err(&body(rest));
        assert_eq!(codes(&e), ["DEF0118"]);
        assert_eq!(has(&e, &DEF0118), 1);
    }

    #[test]
    fn a_pin_with_a_bus_bit_names_a_scalar_port_of_the_whole_text() {
        // The netlist has a scalar port `q[3]` (an escaped identifier) and no bus `q`.
        let mut db = netlist_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        let n3 = (0..txn.design().nets.len())
            .map(NetId::new)
            .find(|&n| txn.design().net_name(n) == "n3")
            .unwrap();
        let q = txn.add_port(top, "q[3]", None, PortDir::Output).unwrap();
        txn.connect_port(q, Some(n3)).unwrap();
        let _ = txn.commit("q");
        let pins = "PINS 3 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\n - q[3] + NET n3 + DIRECTION OUTPUT + PLACED ( 700 0 ) N ;\nEND PINS\n";
        let (_, diags) = annotate_with(&mut db, &body(pins), opts()).unwrap();
        let n = notes(&diags, &DEF0147);
        assert_eq!(n.len(), 1, "{diags:#?}");
        assert!(n[0].message.contains("scalar port"), "{}", n[0].message);
        // The I/O pin of the port takes the place of the file.
        let d = db.snapshot().design;
        let placed: Vec<PlaceStatus> = (0..d.io_pins.len())
            .filter(|&i| *d.io_pins.port.get(i) == q)
            .map(|i| *d.io_pins.status.get(i))
            .collect();
        assert_eq!(placed, [PlaceStatus::Placed]);
    }

    /// A `( PIN q[3] )` connection of `NETS` that names the scalar port `q[3]` is noted too,
    /// apart from the `PINS` entry.
    #[test]
    fn a_net_connection_with_a_bus_bit_to_a_scalar_port_is_noted() {
        let mut db = netlist_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        let n3 = (0..txn.design().nets.len())
            .map(NetId::new)
            .find(|&n| txn.design().net_name(n) == "n3")
            .unwrap();
        let q = txn.add_port(top, "q[3]", None, PortDir::Output).unwrap();
        txn.connect_port(q, Some(n3)).unwrap();
        let _ = txn.commit("q");
        let src = NETLIST
            .replace(
                "PINS 2 ;",
                "PINS 3 ;\n - q[3] + NET n3 + DIRECTION OUTPUT ;",
            )
            .replace("- n3 ( u2 Y ) ;", "- n3 ( u2 Y ) ( PIN q[3] ) ;");
        let (_, diags) = annotate_with(&mut db, &body(&src), opts()).unwrap();
        let n = notes(&diags, &DEF0147);
        assert_eq!(n.len(), 2, "{diags:#?}");
        assert!(
            n.iter().all(|d| d.message.contains("scalar port")),
            "{n:#?}"
        );
    }

    #[test]
    fn annotate_adds_physical_only_components() {
        let rest = "COMPONENTS 5 ;\n - u1 BUF ;\n - u2 INV ;\n - tap1 TAPCELL + FIXED ( 100 0 ) N ;\n - f1 FILL + PLACED ( 200 0 ) N ;\n - f2 FILL + PLACED ( 300 0 ) N ;\nEND COMPONENTS\n";
        let (db, s, diags) = annotate_ok(&body(rest));
        assert_eq!(s.components, 5);
        let d = db.snapshot().design;
        assert_eq!((d.insts.len(), d.pins.len()), (5, 5));
        // One unconnected pin on the tap cell, none on the filler.
        assert_eq!(d.pins_of(InstId::new(2)).len(), 1);
        assert!(d.pins.net.get(4).is_none());
        assert_eq!(d.pins_of(InstId::new(3)).len(), 0);
        assert_eq!(
            (*d.insts.x.get(2), *d.insts.status.get(2)),
            (200, PlaceStatus::Fixed)
        );
        assert_eq!(*d.insts.status.get(4), PlaceStatus::Placed);
        // One note per kind, with a count.
        let n = notes(&diags, &DEF0122);
        assert_eq!(n.len(), 2);
        let counts: Vec<_> = n
            .iter()
            .map(|x| x.payload["count"].as_u64().unwrap())
            .collect();
        assert_eq!(counts, [1, 2]);
        // A master with no signal pins is physical-only too; a signal cell is DEF0102.
        let rest = "COMPONENTS 3 ;\n - u1 BUF ;\n - u2 INV ;\n - dc DECAP ;\nEND COMPONENTS\n";
        let (_, _, diags) = annotate_ok(&body(rest));
        assert_eq!(notes(&diags, &DEF0122).len(), 1);
        let rest = "COMPONENTS 2 ;\n - u1 BUF ;\n - u3 BUF ;\nEND COMPONENTS\n";
        assert_eq!(codes(&annotate_err(&body(rest))), ["DEF0102"]);
        // A signal cell with a supply pin is not physical-only.
        let rest = "COMPONENTS 2 ;\n - u1 BUF ;\n - u3 PWRBUF ;\nEND COMPONENTS\n";
        assert_eq!(codes(&annotate_err(&body(rest))), ["DEF0102"]);
    }

    /// A file net `x` with the connections of the netlist net `n3` is matched to it, with a
    /// note, and its wiring is loaded on it. A net without connections stays an error.
    #[test]
    fn annotate_matches_a_net_the_netlist_names_otherwise() {
        let nets = |n3: &str, wiring: &str| {
            NETLIST.replace(" - n3 ( u2 Y ) ;", &format!(" - {n3} ( u2 Y ) {wiring};"))
        };
        let src = body(&nets("x", "+ ROUTED M1 ( 0 0 ) ( 30 0 ) "));
        let (db, _, diags) = annotate_ok(&src);
        let n = notes(&diags, &DEF0143);
        assert_eq!(n.len(), 1, "{diags:#?}");
        assert_eq!(n[0].payload["count"], 1);
        assert_eq!(n[0].severity(), Severity::Note);
        assert!(!diags.iter().any(|d| d.code() == DEF0104), "{diags:#?}");
        let d = db.snapshot().design;
        assert_eq!(d.segs.len(), 1);
        assert_eq!(d.net_name(d.segs.net.get(0).raw()), "n3");
        // Connections that no netlist net has are not an alias.
        let src = body(
            &NETLIST
                .replace(" - n3 ( u2 Y ) ;", " - n3 ( u2 Y ) ;\n - x ;")
                .replace("NETS 3", "NETS 4"),
        );
        let e = annotate_err(&src);
        assert!(e.iter().all(|d| d.code() == DEF0104), "{e:#?}");
        assert_eq!(e[0].payload["net"], "x");
    }

    /// The `USE` of a net and of a pin of the file go to the netlist net and port they match,
    /// also a net matched by its connections under another name.
    #[test]
    fn annotate_keeps_the_use_of_nets_and_pins() {
        let src = body(
            &NETLIST
                .replace(" - n3 ( u2 Y ) ;", " - x ( u2 Y ) + USE SCAN ;")
                .replace("( u1 A ) ;", "( u1 A ) + USE CLOCK ;")
                .replace(
                    "- a + NET n1 + DIRECTION INPUT",
                    "- a + NET n1 + DIRECTION INPUT + USE RESET",
                ),
        );
        let (db, _, diags) = annotate_ok(&src);
        assert!(
            diags.iter().all(|d| d.severity() != Severity::Error),
            "{diags:#?}"
        );
        let d = db.snapshot().design;
        let rec = d
            .ext::<crate::def::DefUse>(&crate::def::DEF_USE)
            .expect("a record");
        let by_name = |n: &str| {
            NetId::new(
                (0..d.nets.len())
                    .find(|&i| d.net_name(i) == n)
                    .expect("net"),
            )
        };
        assert_eq!(rec.net(by_name("n1")), Some(crate::def::UseClass::Clock));
        assert_eq!(rec.net(by_name("n2")), None);
        assert_eq!(rec.net(by_name("n3")), Some(crate::def::UseClass::Scan));
        assert_eq!(rec.port(PortId::new(0)), Some(crate::def::UseClass::Reset));
        assert_eq!(rec.port(PortId::new(1)), None);
        assert_eq!(rec.counts(), (2, 1));
    }

    /// Two file nets with the connections of one netlist net, and no net of its name: the first
    /// is matched to it, the second is not (a netlist net takes one file net).
    #[test]
    fn annotate_alias_takes_a_netlist_net_once() {
        let src = body(
            &NETLIST
                .replace(" - n3 ( u2 Y ) ;", " - x ( u2 Y ) ;\n - x2 ( u2 Y ) ;")
                .replace("NETS 3", "NETS 4"),
        );
        let e = annotate_err(&src);
        // The pin on two file nets is its own error; the second net has no netlist net.
        assert_eq!(has(&e, &DEF0126), 1, "{e:#?}");
        let lacks: Vec<_> = e.iter().filter(|d| d.code() == DEF0104).collect();
        assert_eq!(lacks.len(), 1, "{e:#?}");
        assert_eq!(lacks[0].payload["net"], "x2");
    }

    #[test]
    fn annotate_skips_special_and_supply_pins() {
        // VDD, VSS and sp are not ports of the netlist. The connection ( PIN sp ) is skipped
        // with its pin, so n1 still matches.
        let top = "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\nPINS 5 ;\n - VDD + NET VDD + SPECIAL + USE POWER ;\n - VSS + NET VSS + USE GROUND + DIRECTION INOUT ;\n - sp + NET n1 + SPECIAL + DIRECTION INPUT ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\nEND PINS\n";
        let nets = |n2: &str, n3: &str| {
            format!(
                "NETS 4 ;\n - n1 ( PIN a ) ( u1 A ) ( PIN sp ) ;\n - n2 ( u1 Y ) ( u2 A ){n2} ;\n - VDD ( PIN VDD ) ;\n{n3}END NETS\nSPECIALNETS 2 ;\n - n2 ;\n - VDD ;\nEND SPECIALNETS\n"
            )
        };
        // n3 is missing from NETS; it has one connection, so that is a note.
        let (_, _, d) = annotate_ok(&body(&format!("{top}{}", nets(" ( PIN y )", ""))));
        assert_eq!(has(&d, &DEF0104), 0, "{d:#?}");
        assert_eq!(notes(&d, &DEF0148)[0].payload["count"], 1);
        // n2 is special and in the netlist, so it is compared.
        let e = annotate_err(&body(&format!("{top}{}", nets("", " - n3 ( u2 Y ) ;\n"))));
        assert_eq!(codes(&e), ["DEF0104"]);
        assert_eq!(e[0].payload["net"], "n2");
        // VDD is special and not in the netlist, so it is skipped.
        let src = body(&format!(
            "{top}{}",
            nets(" ( PIN y )", " - n3 ( u2 Y ) ;\n")
        ));
        let (_, _, diags) = annotate_ok(&src);
        assert_eq!(has(&diags, &DEF0118), 0);
        let n = notes(&diags, &DEF0123);
        assert!(n.iter().all(|x| x.severity() == Severity::Note));
        let total: u64 = n.iter().map(|x| x.payload["count"].as_u64().unwrap()).sum();
        // VDD, VSS and sp from PINS and the net VDD.
        assert_eq!(total, 4);
        // The wiring of the skipped net VDD, regular and special, is skipped with a note
        // each; the wiring of n2 is loaded.
        let wired = src
            .replacen(
                " - VDD ( PIN VDD ) ;",
                " - VDD ( PIN VDD ) + ROUTED M1 ( 0 0 ) ( 10 0 ) ;",
                1,
            )
            .replacen(" - VDD ;", " - VDD + ROUTED M1 100 ( 0 0 ) ( 20 0 ) ;", 1)
            .replacen(
                " - n2 ( u1 Y ) ( u2 A ) ( PIN y ) ;",
                " - n2 ( u1 Y ) ( u2 A ) ( PIN y ) + ROUTED M1 ( 0 0 ) ( 30 0 ) ;",
                1,
            );
        let (db, _, diags) = annotate_ok(&wired);
        let n = notes(&diags, &crate::codes::DEF0141);
        let ctx: Vec<_> = n
            .iter()
            .map(|x| x.payload["context"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(ctx, ["NETS", "SPECIALNETS"], "{diags:#?}");
        assert_eq!(db.snapshot().design.segs.len(), 1);
    }

    /// A netlist with the port `n1` on the net `n1` and nothing else.
    fn port_db() -> Db {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let net = txn.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
        let port = txn.add_port(top, "n1", None, PortDir::Input).unwrap();
        txn.connect_port(port, Some(net)).unwrap();
        let _ = txn.commit("netlist");
        db
    }

    #[test]
    fn annotate_special_pin_that_is_a_port_is_a_port() {
        // The reference's own example is a signal port.
        let rest = "PINS 1 ;\n - n1 + NET n1 + SPECIAL + DIRECTION INPUT + LAYER M1 ( 0 0 ) ( 10 10 ) + PLACED ( 100 0 ) N ;\nEND PINS\n";
        let mut db = port_db();
        let (_, diags) = annotate_with(&mut db, &body(rest), opts()).unwrap();
        assert_eq!(has(&diags, &DEF0123), 0);
        let d = db.snapshot().design;
        assert_eq!(d.io_pins.len(), 1);
        assert_eq!(*d.io_pins.status.get(0), PlaceStatus::Placed);
        // A supply entry that names a port is a port too.
        let rest = rest.replace("+ SPECIAL", "+ USE POWER");
        let mut db = port_db();
        let (_, diags) = annotate_with(&mut db, &body(&rest), opts()).unwrap();
        assert_eq!(has(&diags, &DEF0123), 0);
    }

    #[test]
    fn annotate_pin_disagreeing_with_the_port() {
        let mut db = port_db();
        let wrong_dir = "PINS 1 ;\n - n1 + NET n1 + DIRECTION OUTPUT ;\nEND PINS\n";
        let e = annotate_with(&mut db, &body(wrong_dir), opts())
            .err()
            .unwrap();
        assert_eq!(has(&e, &DEF0128), 1);
        assert_eq!(codes(&e), ["DEF0128"]);
        // Without NETS the net of the entry is checked.
        let wrong_net = "PINS 1 ;\n - n1 + NET other + DIRECTION INPUT ;\nEND PINS\n";
        let e = annotate_with(&mut db, &body(wrong_net), opts())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0128"]);
        // FEEDTHRU is the INOUT of the database.
        let ok = "PINS 1 ;\n - n1 + NET n1 + DIRECTION INPUT ;\nEND PINS\n";
        assert!(annotate_with(&mut db, &body(ok), opts()).is_ok());
    }

    /// The netlist of `netlist_db` as Verilog makes it: also a constant net, a net without
    /// connections and an instance `u3` with a pin on the constant net.
    fn verilog_db() -> Db {
        let mut db = netlist_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        let libs = txn.design().libs.clone().unwrap();
        let c0 = txn.add_const_net(top, false).unwrap();
        txn.add_net(craft_db::ROOT_SCOPE, "unused", top).unwrap();
        let buf = libs.cell("BUF").unwrap();
        let u3 = txn
            .add_inst(craft_db::ROOT_SCOPE, "u3", top, MasterRef::LibCell(buf))
            .unwrap();
        let pin = txn.add_pin(u3, "A").unwrap();
        txn.connect(pin, Some(c0)).unwrap();
        let _ = txn.commit("verilog");
        db
    }

    #[test]
    fn annotate_normal_flow_needs_no_constants_or_empty_nets() {
        let rest = format!(
            "COMPONENTS 3 ;\n - u1 BUF ;\n - u2 INV ;\n - u3 BUF ;\nEND COMPONENTS\n{PINS}NETS 4 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ( PIN y ) ;\n - n3 ( u2 Y ) ;\n - tie0 ( u3 A ) ;\nEND NETS\n"
        );
        let mut db = verilog_db();
        let (_, diags) =
            annotate_with(&mut db, &body(&rest), opts()).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(has(&diags, &DEF0104), 0);
        // The empty net is a note; the tie net is skipped with a note.
        assert_eq!(notes(&diags, &DEF0129)[0].payload["count"], 1);
        assert_eq!(notes(&diags, &DEF0123).len(), 1);
        // A DEF net with a real connection to a netlist net is still compared.
        let bad = rest.replace("( u3 A ) ;", "( u3 Y ) ;");
        let e = annotate_with(&mut verilog_db(), &body(&bad), opts())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0104"]);
    }

    /// `verilog_db` with two output ports that the netlist drives with the constant 0 (a
    /// Verilog `assign z0 = 1'b0;` makes the net of the port a constant net) and one with 1.
    fn tied_ports_db() -> Db {
        let mut db = verilog_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        for (port, value) in [("z0", false), ("z1", false), ("o1", true)] {
            let net = txn.add_net(craft_db::ROOT_SCOPE, port, top).unwrap();
            txn.set_net_constant(net, Some(value)).unwrap();
            let p = txn.add_port(top, port, None, PortDir::Output).unwrap();
            txn.connect_port(p, Some(net)).unwrap();
        }
        let _ = txn.commit("tied ports");
        db
    }

    /// A file that names the constants of `tied_ports_db` as nets with `USE TIEOFF`.
    fn tied_ports_def(logic0: &str, logic1: &str) -> String {
        body(&format!(
            "COMPONENTS 3 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV + PLACED ( 9 0 ) N ;\n - u3 BUF + PLACED ( 18 0 ) N ;\nEND COMPONENTS\n\
             PINS 5 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\n\
             \x20- z0 + NET *Logic0* + DIRECTION OUTPUT + USE TIEOFF ;\n - z1 + NET *Logic0* + DIRECTION OUTPUT + USE TIEOFF ;\n\
             \x20- o1 + NET *Logic1* + DIRECTION OUTPUT + USE TIEOFF ;\nEND PINS\n\
             NETS 5 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ( PIN y ) ;\n - n3 ( u2 Y ) ;\n\
             \x20- *Logic0* {logic0} + USE TIEOFF ;\n - *Logic1* {logic1} + USE TIEOFF ;\nEND NETS\n"
        ))
    }

    #[test]
    fn a_file_net_that_ties_ports_to_a_netlist_constant_is_skipped() {
        let placed = LoadOptions {
            require_placed: true,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        };
        let src = tied_ports_def("( PIN z0 ) ( PIN z1 ) ( u3 A )", "( PIN o1 )");
        let mut db = tied_ports_db();
        let before = db.snapshot().design;
        let (s, diags) =
            annotate_with(&mut db, &src, placed.clone()).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(s.unplaced, 0);
        assert_eq!(has(&diags, &DEF0104), 0, "{diags:#?}");
        // `*Logic0*` stands for three constant nets of the netlist and is skipped; the
        // pins-only reason of `DEF0123` is not used. `*Logic1*` has exactly the connections
        // of the constant net of `o1` and is matched to it, as any net with another name.
        let n = notes(&diags, &DEF0149);
        assert_eq!(n.len(), 1, "{diags:#?}");
        assert_eq!(n[0].payload["count"], 1);
        assert_eq!(n[0].severity(), Severity::Note);
        assert_eq!(notes(&diags, &DEF0143)[0].payload["count"], 1);
        assert_eq!(has(&diags, &DEF0123), 0, "{diags:#?}");
        // The netlist keeps its constants: no net is made and no connection moves.
        let d = db.snapshot().design;
        assert_eq!(d.nets.len(), before.nets.len());
        for i in 0..d.ports.len() {
            let p = PortId::new(i);
            assert_eq!(d.ports.net_of(p), before.ports.net_of(p));
        }
        for i in 0..d.pins.len() {
            assert_eq!(d.pins.net.get(i), before.pins.net.get(i));
        }
        // The same with the file winning a conflict.
        let file = LoadOptions {
            file_nets_win: true,
            ..placed.clone()
        };
        let mut db = tied_ports_db();
        let (_, diags) = annotate_with(&mut db, &src, file).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(notes(&diags, &DEF0149)[0].payload["count"], 1);
        assert_eq!(has(&diags, &DEF0144), 0, "{diags:#?}");
        let d = db.snapshot().design;
        for i in 0..d.ports.len() {
            let p = PortId::new(i);
            assert_eq!(d.ports.net_of(p), before.ports.net_of(p));
        }
        for i in 0..d.pins.len() {
            assert_eq!(d.pins.net.get(i), before.pins.net.get(i));
        }
    }

    #[test]
    fn a_file_net_over_two_constants_or_a_driven_port_is_still_compared() {
        // `o1` is 1 in the netlist and the file puts it on the net of the 0 ports.
        let src = tied_ports_def("( PIN z0 ) ( PIN z1 ) ( PIN o1 ) ( u3 A )", "")
            .replace("o1 + NET *Logic1*", "o1 + NET *Logic0*");
        let e = annotate_with(&mut tied_ports_db(), &src, opts())
            .err()
            .unwrap();
        // The net `*Logic1*`, now without a connection, is a net the netlist lacks too.
        assert_eq!(codes(&e), ["DEF0104", "DEF0104"], "{e:#?}");
        assert_eq!(e[0].payload["net"], "*Logic0*");
        assert_eq!(e[0].payload["kind"], "netlist_lacks");
        assert_eq!(e[1].payload["net"], "*Logic1*");
        // `y` is driven by `u1` in the netlist: no constant.
        let src = tied_ports_def("( PIN z0 ) ( PIN z1 ) ( PIN y ) ( u3 A )", "( PIN o1 )");
        let e = annotate_with(&mut tied_ports_db(), &src, opts())
            .err()
            .unwrap();
        let lacks: Vec<_> = e
            .iter()
            .filter(|d| d.code() == DEF0104 && d.payload["net"] == "*Logic0*")
            .collect();
        assert_eq!(lacks.len(), 1, "{e:#?}");
        assert_eq!(lacks[0].payload["kind"], "netlist_lacks");
    }

    /// When the netlist has tie cells in place of its constants and the file was written
    /// before they were added, the two disagree: the file has neither the cell nor its net.
    #[test]
    fn a_netlist_with_tie_cells_the_file_lacks_is_refused() {
        let mut db = netlist_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        let libs = txn.design().libs.clone().unwrap();
        let tie_net = txn
            .add_net(craft_db::ROOT_SCOPE, "tie_lo_0_net", top)
            .unwrap();
        let z0 = txn.add_port(top, "z0", None, PortDir::Output).unwrap();
        txn.connect_port(z0, Some(tie_net)).unwrap();
        // Any cell stands in for the tie cell: the loader does not look at its function.
        let cell = libs.cell("BUF").unwrap();
        for (name, pin) in [("u3", "A"), ("tie_lo_0", "Y")] {
            let inst = txn
                .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(cell))
                .unwrap();
            let p = txn.add_pin(inst, pin).unwrap();
            txn.connect(p, Some(tie_net)).unwrap();
        }
        let _ = txn.commit("tie cells");
        let src = body(
            "COMPONENTS 3 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV + PLACED ( 9 0 ) N ;\n - u3 BUF + PLACED ( 18 0 ) N ;\nEND COMPONENTS\n\
             PINS 3 ;\n - a + NET n1 + DIRECTION INPUT ;\n - y + NET n2 + DIRECTION OUTPUT ;\n - z0 + NET *Logic0* + DIRECTION OUTPUT + USE TIEOFF ;\nEND PINS\n\
             NETS 4 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ( PIN y ) ;\n - n3 ( u2 Y ) ;\n - *Logic0* ( PIN z0 ) ( u3 A ) + USE TIEOFF ;\nEND NETS\n",
        );
        let e = annotate_with(&mut db, &src, opts()).err().unwrap();
        assert_eq!(codes(&e), ["DEF0104", "DEF0104"], "{e:#?}");
        assert_eq!(
            (&e[0].payload["net"], &e[0].payload["kind"]),
            (&"*Logic0*".into(), &"netlist_lacks".into())
        );
        assert_eq!(
            (&e[1].payload["net"], &e[1].payload["kind"]),
            (&"tie_lo_0_net".into(), &"file_lacks".into())
        );
        // `io.read_placed_def` also reports the tie cell, which the file gives no place.
        let placed = LoadOptions {
            require_placed: true,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        };
        let e = annotate_with(&mut db, &src, placed).err().unwrap();
        let mut got = codes(&e);
        got.sort_unstable();
        assert_eq!(got, ["DEF0104", "DEF0104", "DEF0111"], "{e:#?}");
        let unplaced = e.iter().find(|d| d.code() == DEF0111).unwrap();
        assert!(
            unplaced.message.contains("`tie_lo_0`"),
            "{}",
            unplaced.message
        );
    }

    #[test]
    fn annotate_maps_special_nets_and_ports_through_the_divider() {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let m = txn.add_net(craft_db::ROOT_SCOPE, "m", top).unwrap();
        txn.add_net(craft_db::ROOT_SCOPE, "a/b", top).unwrap();
        let port = txn.add_port(top, "p/q", None, PortDir::Input).unwrap();
        txn.connect_port(port, Some(m)).unwrap();
        let _ = txn.commit("netlist");
        let src = body(
            "PINS 1 ;\n - p|q + NET m + DIRECTION INPUT ;\nEND PINS\nNETS 1 ;\n - m ( PIN p|q ) ;\nEND NETS\nSPECIALNETS 1 ;\n - a|b ;\nEND SPECIALNETS\n",
        )
        .replace("DIVIDERCHAR \"/\"", "DIVIDERCHAR \"|\"");
        let (_, diags) = annotate_with(&mut db, &src, opts()).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(has(&diags, &DEF0129), 0);
        assert_eq!(db.snapshot().design.io_pins.len(), 1);
    }

    /// The wiring of a net follows the net that annotate matched through the divider.
    #[test]
    fn annotate_wiring_follows_the_divider() {
        let netlist = |extra: Option<&str>| {
            let mut db = db_with_libs();
            let mut txn = db.begin();
            let top = txn.add_module("top");
            txn.set_top(Some(top)).unwrap();
            txn.add_net(craft_db::ROOT_SCOPE, "a/b", top).unwrap();
            if let Some(n) = extra {
                txn.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
            }
            let _ = txn.commit("netlist");
            db
        };
        let src = body("NETS 1 ;\n - a|b + ROUTED M1 ( 0 0 ) ( 0 20 ) ;\nEND NETS\n")
            .replace("DIVIDERCHAR \"/\"", "DIVIDERCHAR \"|\"");
        let net_names = |db: &Db| {
            let d = db.snapshot().design;
            (0..d.segs.len())
                .map(|i| d.net_name(d.segs.net.get(i).raw()).into_owned())
                .collect::<Vec<_>>()
        };
        // The file's `a|b` is the netlist's `a/b`: the wiring is loaded on it, not skipped.
        let mut db = netlist(None);
        let (_, diags) = annotate_with(&mut db, &src, opts()).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(has(&diags, &crate::codes::DEF0141), 0, "{diags:#?}");
        assert_eq!(net_names(&db), ["a/b"]);
        // A netlist net named `a|b` is not the one annotate matched, so the wiring stays on
        // `a/b`.
        let mut db = netlist(Some("a|b"));
        annotate_with(&mut db, &src, opts()).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(net_names(&db), ["a/b"]);
    }

    #[test]
    fn annotate_reports_a_duplicate_netlist_net() {
        let mut db = netlist_db();
        let mut txn = db.begin();
        let top = txn.design().top.unwrap();
        txn.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
        let _ = txn.commit("dup");
        let e = annotate_with(&mut db, &body(NETLIST), opts())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0131"]);
        assert!(e[0].message.contains("`n1`"));
    }

    #[test]
    fn annotate_unplaces_a_placed_instance() {
        let mut db = netlist_db();
        let mut txn = db.begin();
        txn.place(
            InstId::new(0),
            craft_core::geom::Point { x: 5, y: 5 },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = txn.commit("placed");
        let rest = "COMPONENTS 1 ;\n - u1 BUF + UNPLACED ;\nEND COMPONENTS\n";
        let (s, diags) = annotate_with(&mut db, &body(rest), opts()).unwrap();
        // u1 is unplaced by the file; u2 was unplaced already.
        assert_eq!(s.unplaced, 2);
        assert_eq!(notes(&diags, &DEF0130)[0].payload["count"], 1);
        assert_eq!(
            *db.snapshot().design.insts.status.get(0),
            PlaceStatus::Unplaced
        );
    }

    #[test]
    fn annotate_maps_the_divider_to_the_netlist() {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let buf = txn.design().libs.clone().unwrap().cell("BUF").unwrap();
        txn.add_inst(craft_db::ROOT_SCOPE, "h/u1", top, MasterRef::LibCell(buf))
            .unwrap();
        let _ = txn.commit("netlist");
        let src = body("COMPONENTS 1 ;\n - h|u1 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n")
            .replace("DIVIDERCHAR \"/\"", "DIVIDERCHAR \"|\"");
        let (s, _) = annotate_with(&mut db, &src, opts()).unwrap();
        assert_eq!(s.unplaced, 0);
        assert_eq!(
            *db.snapshot().design.insts.status.get(0),
            PlaceStatus::Placed
        );
    }

    /// A top module with the scope `h` and the cell `h/u1` in it, the way a flat design that a
    /// flatten made has them.
    fn scoped_netlist() -> Db {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let buf = txn.design().libs.clone().unwrap().cell("BUF").unwrap();
        let h = txn
            .add_scope(
                craft_db::ROOT_SCOPE,
                top,
                "h",
                &craft_db::ScopeInfo::default(),
            )
            .unwrap();
        txn.add_inst(h, "u1", top, MasterRef::LibCell(buf)).unwrap();
        let _ = txn.commit("netlist");
        db
    }

    /// An existing component is found by its flat name, whatever scope it is in, and placed there.
    #[test]
    fn annotate_finds_a_cell_in_a_scope_by_its_flat_name() {
        let mut db = scoped_netlist();
        let src = body("COMPONENTS 1 ;\n - h/u1 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n");
        let (s, _) = annotate_with(&mut db, &src, opts()).unwrap();
        assert_eq!((s.components, s.unplaced), (1, 0));
        let d = db.snapshot().design;
        assert_eq!(d.insts.len(), 1);
        assert_eq!(*d.insts.status.get(0), PlaceStatus::Placed);
        assert_eq!(d.inst_name(0), "h/u1");
        assert_eq!(d.inst_local(0), "u1");
    }

    /// A new component is made at the level of its module with the whole text as its name, and the
    /// reader never makes a scope from text: a name that reads through the scope `h` is `DB0228`.
    #[test]
    fn annotate_refuses_a_new_cell_that_reads_through_a_scope() {
        let mut db = scoped_netlist();
        let src = body(
            "COMPONENTS 2 ;\n - h/u1 BUF + PLACED ( 0 0 ) N ;\n - h/tap1 TAPCELL + FIXED ( 0 0 ) N ;\nEND COMPONENTS\n",
        );
        // The database refuses in the middle of the changes, so the caller drops the transaction.
        let mut txn = db.begin();
        let e = load(&mut parse(&src), opts(), &mut txn).err().unwrap();
        drop(txn);
        assert_eq!(codes(&e), ["DB0228"]);
        assert!(e[0].message.contains("`h/tap1`") && e[0].message.contains("scope `h`"));
        // A name that reads through no scope is added at the level of the module.
        let mut db = scoped_netlist();
        let src = body(
            "COMPONENTS 2 ;\n - h/u1 BUF + PLACED ( 0 0 ) N ;\n - g/tap1 TAPCELL + FIXED ( 0 0 ) N ;\nEND COMPONENTS\n",
        );
        annotate_with(&mut db, &src, opts()).unwrap();
        let d = db.snapshot().design;
        let new = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "g/tap1")
            .unwrap();
        assert!(d.insts.scope.get(new).is_root());
        assert_eq!(d.inst_local(new), "g/tap1");
    }

    #[test]
    fn annotate_ignores_use_power_ground() {
        let rest = &format!(
            "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\n{PINS}NETS 3 ;\n - n1 ( PIN a ) ( u1 A ) + USE GROUND ;\n - n2 ( u1 Y ) ( u2 A ) ( PIN y ) + USE POWER ;\n - n3 ( u2 Y ) ;\nEND NETS\n"
        );
        let (db, _, diags) = annotate_ok(&body(rest));
        assert_eq!(has(&diags, &DEF0104), 0);
        let d = db.snapshot().design;
        assert!((0..3).all(|i| d.nets.constant_of(NetId::new(i)).is_none()));
    }

    #[test]
    fn annotate_require_placed_checks_every_instance() {
        let placed = LoadOptions {
            require_placed: true,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        };
        let mut db = netlist_db();
        // u2 is missing from COMPONENTS: the annotate half of DEF0111.
        let rest = "COMPONENTS 1 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n";
        let e = annotate_with(&mut db, &body(rest), placed.clone())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0111"]);
        assert!(e[0].message.contains("1 instance is") && e[0].message.contains("`u2`"));
        // An unplaced component is the other half.
        let rest = "COMPONENTS 2 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV ;\nEND COMPONENTS\n";
        let e = annotate_with(&mut db, &body(rest), placed.clone())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0111"]);
        let rest = "COMPONENTS 2 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV + FIXED ( 9 0 ) N ;\nEND COMPONENTS\n";
        let (s, _) = annotate_with(&mut db, &body(rest), placed).unwrap();
        assert_eq!(s.unplaced, 0);
    }

    #[test]
    fn annotate_failures_leave_the_design_untouched() {
        // Every error kind above runs through `annotate_with`, which compares the design
        // with `content_eq`. This file is valid up to its last check, the nets.
        let rest = format!(
            "COMPONENTS 2 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV + PLACED ( 9 0 ) N ;\nEND COMPONENTS\n{PINS}BLOCKAGES 1 ;\n - PLACEMENT RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nREGIONS 1 ;\n - r ( 0 0 ) ( 5 5 ) ;\nEND REGIONS\nGROUPS 1 ;\n - g u* + REGION r ;\nEND GROUPS\nNETS 1 ;\n - n1 ( PIN a ) ;\nEND NETS\n"
        );
        let e = annotate_err(&body(&rest));
        // n1 differs and n2 is missing; n3, with one connection, may be missing.
        assert_eq!(codes(&e), ["DEF0104", "DEF0104"]);
    }
}
